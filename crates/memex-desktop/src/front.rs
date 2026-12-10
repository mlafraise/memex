//! The front of the local API: the only thing listening on the network.
//!
//! Every request goes through, in order:
//!
//! 1. the `Host` check — the address must be literally this server's, which
//!    stops DNS-rebinding (a web page whose domain is re-pointed at
//!    127.0.0.1 still sends its own host name);
//! 2. the secret check — a per-launch random value that only the app's own
//!    window receives, as an `HttpOnly`, `SameSite=Strict` cookie. Other
//!    programs and browsers on the machine can reach the port but not pass
//!    this;
//! 3. the origin check for anything that changes state or opens a stream;
//! 4. routing: `desktop` endpoints here; everything else belongs to one
//!    space, the one the request names (`X-Memex-Space`) or else the one
//!    the window shows. Account and administration requests go to the
//!    server of that space, with its token; the rest to its local
//!    instance, as its single local user. The Local space has no server:
//!    brains and the profile are handled here, and what only a server can
//!    do is refused.
//!
//! AI clients never come through here: in Local mode they have a listener
//! of their own (`ai.rs`), and this one answers them 404. What the app
//! window decides about them goes through `desktop/ai`.

use crate::remote::Failure;
use crate::space::Space;
use crate::{ConnectRequest, Core, SyncStatus};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::{
    ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, COOKIE, HOST,
    IF_MATCH, LOCATION, ORIGIN, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use memex_api::extract::{cookie, APP_TOKEN_PREFIX, SESSION_COOKIE};
use memex_auth::accounts;
use memex_core::{Principal, Via};
use memex_service::Event;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tower::ServiceExt;

/// Cookie carrying the per-launch secret.
const SECRET_COOKIE: &str = "memex_desktop";
/// Names the space a request is for. The page sends it with everything it
/// asks, so that a request made before the window changed space still
/// reaches the space it was written for.
const SPACE_HEADER: &str = "x-memex-space";
/// Largest body relayed to the remote server (JSON forms and settings).
const RELAY_LIMIT: usize = 8 * 1024 * 1024;

pub(crate) fn router(core: Arc<Core>) -> Router {
    Router::new().fallback(handle).with_state(core)
}

/// Compares without stopping at the first difference, so that timing does
/// not reveal how much of a guess was right.
fn same_secret(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// True for a path of this origin: the entry redirect must never send the
/// window anywhere else. `//host` and `/\host` are other origins to a
/// browser; control characters could split the header.
fn is_local_path(next: &str) -> bool {
    next.starts_with('/')
        && !next.starts_with("//")
        && !next.starts_with("/\\")
        && !next.contains(|c: char| c.is_control())
}

fn host_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(HOST).and_then(|v| v.to_str().ok())
}

fn is_safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn refused(status: StatusCode, code: &str, message: &str) -> Response {
    Failure::new(status, code, message).into_response()
}

async fn handle(State(core): State<Arc<Core>>, req: Request) -> Response {
    let port = core.addr.port();
    let host = host_of(req.headers()).unwrap_or_default().to_ascii_lowercase();
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return refused(StatusCode::FORBIDDEN, "error-forbidden", "this address is not served");
    }

    if req.uri().path() == "/desktop/enter" && req.method() == Method::GET {
        let given = req
            .uri()
            .query()
            .and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "secret"))
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        if !same_secret(&given, &core.secret) {
            return refused(StatusCode::UNAUTHORIZED, "error-unauthorized", "authentication required");
        }
        let cookie = format!("{SECRET_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict", core.secret);
        // A deep link to open right away, if it is a path of this origin.
        let next = req
            .uri()
            .query()
            .and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "next"))
            .map(|(_, v)| v.into_owned())
            .filter(|next| is_local_path(next) && HeaderValue::from_str(next).is_ok())
            .unwrap_or_else(|| "/".to_string());
        // The secret leaves the address bar with this redirect.
        return (StatusCode::SEE_OTHER, [(SET_COOKIE, cookie), (LOCATION, next)]).into_response();
    }

    let presented = cookie(req.headers(), SECRET_COOKIE).unwrap_or_default();
    if !same_secret(&presented, &core.secret) {
        return refused(StatusCode::UNAUTHORIZED, "error-unauthorized", "authentication required");
    }

    // `SameSite=Strict` already keeps the cookie out of cross-site requests;
    // this also covers browsers that do not honor it. A WebSocket handshake
    // is a GET, so it is checked like a write.
    let upgrading = req.headers().contains_key("upgrade");
    if !is_safe(req.method()) || upgrading {
        if let Some(origin) = req.headers().get(ORIGIN) {
            if origin.to_str().ok().map(str::to_ascii_lowercase) != Some(format!("http://{host}")) {
                return refused(
                    StatusCode::FORBIDDEN,
                    "error-forbidden",
                    "cross-origin requests are refused",
                );
            }
        }
    }
    route(core, req).await
}

/// Where a request under `/api/v1` is answered.
#[derive(Debug, PartialEq)]
enum Target {
    Desktop,
    Events,
    /// The local instance.
    Local,
    /// The remote server, with the user's app token.
    Remote,
    /// Local mode: the identity of this device (`PATCH /me`).
    LocalProfile,
    /// Local mode: deleting a brain that exists nowhere else.
    LocalDelete,
    /// Local mode: something only a server does (sharing, accounts,
    /// administration, notifications).
    NeedsServer,
    /// Meaningless in the desktop app.
    Absent,
}

/// Where a request goes in Local mode, when that differs from the usual.
fn local_target(method: &Method, segments: &[&str]) -> Option<Target> {
    match segments {
        ["me"] if *method == Method::PATCH => Some(Target::LocalProfile),
        ["brains", _] if *method == Method::DELETE => Some(Target::LocalDelete),
        // Creating, renaming, measuring and exporting brains needs nobody
        // else; nor does listing and revoking the AI clients of this
        // device.
        ["brains"]
        | ["brains", _]
        | ["me", "usage"]
        | ["brains", _, "export"]
        | ["me", "authorizations", ..] => Some(Target::Local),
        _ => None,
    }
}

fn target(method: &Method, segments: &[&str], local_mode: bool) -> Target {
    if local_mode {
        if let Some(target) = local_target(method, segments) {
            return target;
        }
        return match target(method, segments, false) {
            Target::Remote => Target::NeedsServer,
            other => other,
        };
    }
    match segments {
        ["desktop", ..] => Target::Desktop,
        ["events"] => Target::Events,
        // Signing in and out is `desktop/connect` and `desktop/disconnect`;
        // the local instance's own sync endpoints serve nobody.
        ["auth", ..] | ["sync", ..] => Target::Absent,
        // An import is started through `desktop/import`, which creates a
        // new brain where the space keeps its brains and holds the lock
        // of the brain it fills; only its progress is read here.
        ["imports", ..] if *method != Method::GET => Target::Absent,
        ["users", ..]
        | ["invitations", ..]
        | ["invite", ..]
        | ["admin", ..]
        | ["oauth", ..]
        | ["password-reset", ..]
        | ["me", "password"]
        | ["me", "authorizations", ..]
        | ["me", "notifications"]
        | ["me", "usage"]
        | ["brains", _, "grants", ..]
        | ["brains", _, "shares", ..]
        | ["brains", _, "export"] => Target::Remote,
        ["me"] if *method != Method::GET => Target::Remote,
        ["brains"] if *method == Method::POST => Target::Remote,
        ["brains", _] if matches!(*method, Method::PATCH | Method::DELETE) => Target::Remote,
        _ => Target::Local,
    }
}

async fn route(core: Arc<Core>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let Some(rest) = path.strip_prefix("/api/v1/") else {
        // Endpoints for third-party clients (MCP, OAuth protocol): never
        // on the app's private API.
        let protocol = path == "/mcp"
            || path.starts_with("/mcp/")
            || path.starts_with("/.well-known/")
            || matches!(path.as_str(), "/oauth/token" | "/oauth/register" | "/oauth/revoke");
        if protocol {
            return refused(StatusCode::NOT_FOUND, "error-not-found", "endpoint not found");
        }
        return local(core.clone(), core.current(), req, None).await;
    };
    let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if segments.first() == Some(&"desktop") {
        if segments.get(1) == Some(&"ai") {
            return crate::ai::private(core, req, &segments[2..])
                .await
                .unwrap_or_else(IntoResponse::into_response);
        }
        return desktop(core, req, &segments[1..]).await;
    }
    let space = match req.headers().get(SPACE_HEADER).and_then(|v| v.to_str().ok()) {
        // A space that left since the page was loaded: nothing may land
        // in another one instead.
        Some(id) => match core.space(id) {
            Some(space) => Some(space),
            None => return refused(StatusCode::CONFLICT, "error-space-gone", "this space no longer exists"),
        },
        None => core.current(),
    };
    let local_mode = space.as_ref().is_some_and(|s| s.is_running_local());
    match target(req.method(), &segments, local_mode) {
        Target::Desktop => refused(StatusCode::NOT_FOUND, "error-not-found", "endpoint not found"),
        Target::Events => events(core, space, req).await,
        Target::Remote => relay(core, space, req, &segments).await,
        Target::LocalProfile => local_profile(core, space, req).await,
        Target::LocalDelete => {
            let brain = segments.get(1).copied().unwrap_or_default();
            let Some(space) = space else { return no_space() };
            match core.delete_local_brain(&space, brain).await {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(e) => e.into_response(),
            }
        }
        Target::NeedsServer => refused(
            StatusCode::CONFLICT,
            "error-local-mode",
            "this needs a server: in the Local space the notes exist on this device only",
        ),
        Target::Absent => refused(StatusCode::NOT_FOUND, "error-not-found", "endpoint not found"),
        Target::Local => {
            let written = match segments.as_slice() {
                ["brains", brain, _, ..] if !is_safe(req.method()) => Some(brain.to_string()),
                _ => None,
            };
            local(core, space, req, written).await
        }
    }
}

fn no_space() -> Response {
    refused(StatusCode::CONFLICT, "error-not-connected", "the app is not connected to a server")
}

/// Hands a request to the local instance of a space as its local user;
/// without a space, to the instance that holds nothing. `written` names
/// the brain (id or slug) the request changes, if any.
async fn local(
    core: Arc<Core>,
    space: Option<Arc<Space>>,
    mut req: Request,
    written: Option<String>,
) -> Response {
    let _shared = core.layout.read().await;
    let headers = req.headers_mut();
    // Whatever the page sent, the caller is the local user and nobody else.
    for name in [AUTHORIZATION, COOKIE, ORIGIN] {
        headers.remove(name);
    }
    headers.remove("x-memex-client");
    headers.remove(SPACE_HEADER);
    let Some(space) = space else {
        return match core.idle.clone().oneshot(req).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
    };
    let active = space.active();
    let session = space.session();
    if let Some(session) = &session {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {APP_TOKEN_PREFIX}{session}")) {
            headers.insert(AUTHORIZATION, value);
        }
    }
    let brain = match written {
        Some(name) => {
            let svc = space.svc.clone();
            tokio::task::spawn_blocking(move || svc.store.get_brain(&name).ok().flatten())
                .await
                .ok()
                .flatten()
        }
        None => None,
    };
    // A write and a sync pass never touch the same file at the same time.
    let guard = match &brain {
        Some(brain) => Some(space.host.lock_of(&brain.id).lock_owned().await),
        None => None,
    };
    let response = match space.inner.clone().oneshot(req).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    drop(guard);
    if session.is_some() && response.status() == StatusCode::UNAUTHORIZED {
        // The local session ran out; the page's next request goes through.
        core.renew_local_session(&space).await;
    }
    if let (Some(brain), Some(active), true) = (&brain, &active, response.status().is_success()) {
        // Push the edit now rather than when the watcher notices it.
        active.manager.nudge(Some(&brain.id));
    }
    response
}

pub(crate) async fn read_json<T: DeserializeOwned>(req: Request) -> Result<T, Failure> {
    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024).await.map_err(|_| {
        Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "error-too-large", "request body too large")
    })?;
    let bytes: &[u8] = if bytes.is_empty() { b"{}" } else { &bytes };
    serde_json::from_slice(bytes).map_err(|e| Failure::invalid(format!("invalid request body: {e}")))
}

#[derive(Deserialize)]
struct ProfileBody {
    name: Option<String>,
    locale: Option<String>,
}

/// `PATCH /me` in the Local space: the name and the language are all
/// there is.
async fn local_profile(core: Arc<Core>, space: Option<Arc<Space>>, req: Request) -> Response {
    let Some(space) = space else { return no_space() };
    let changed = async {
        let body: ProfileBody = read_json(req).await?;
        core.update_local_profile(&space, body.name.as_deref(), body.locale.as_deref()).await
    };
    match changed.await {
        Ok(user) => Json(json!({ "user": user })).into_response(),
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct DisconnectBody {
    /// The space to sign out; the current one when absent.
    space: Option<String>,
    /// Also take the space off this device. Never assumed.
    #[serde(default)]
    remove_local_data: bool,
}

#[derive(Deserialize)]
struct OpenFolderBody {
    /// Id or slug of a brain of the current space; the folder of the
    /// space when absent.
    brain: Option<String>,
}

#[derive(Deserialize)]
struct SettingsBody {
    local_folder: Option<String>,
}

#[derive(Deserialize)]
struct SpaceBody {
    space: String,
}

async fn desktop(core: Arc<Core>, req: Request, rest: &[&str]) -> Response {
    let result: Result<Response, Failure> = async {
        match (req.method().clone(), rest) {
            (Method::GET, ["state"]) => Ok(Json(core.compute_state()).into_response()),
            (Method::POST, ["connect"]) => {
                let body: ConnectRequest = read_json(req).await?;
                Ok(Json(core.connect(body).await?).into_response())
            }
            (Method::POST, ["disconnect"]) => {
                let body: DisconnectBody = read_json(req).await?;
                let state = core.disconnect(body.space.as_deref(), body.remove_local_data).await?;
                Ok(Json(state).into_response())
            }
            (Method::POST, ["spaces", "current"]) => {
                let body: SpaceBody = read_json(req).await?;
                Ok(Json(core.set_current(&body.space).await?).into_response())
            }
            (Method::POST, ["spaces", "remove"]) => {
                let body: SpaceBody = read_json(req).await?;
                Ok(Json(core.remove_space(&body.space).await?).into_response())
            }
            (Method::POST, ["moves"]) => {
                let body: crate::transfer::MoveRequest = read_json(req).await?;
                Ok(Json(core.start_transfer(body).await?).into_response())
            }
            (Method::POST, ["import"]) => {
                let body: crate::import::ImportRequest = read_json(req).await?;
                Ok(Json(json!({ "import": core.start_import(body).await? })).into_response())
            }
            (Method::POST, ["moves", id, "dismiss"]) => {
                Ok(Json(core.dismiss_transfer(id).await?).into_response())
            }
            (Method::POST, ["sync"]) => {
                // A long first sync keeps going; the answer does not wait for it.
                let _ = tokio::time::timeout(Duration::from_secs(60), core.sync_all()).await;
                Ok(Json(core.compute_state()).into_response())
            }
            (Method::POST, ["open-folder"]) => {
                let body: OpenFolderBody = read_json(req).await?;
                let space = core.current();
                let folder = match (body.brain, space) {
                    (Some(name), Some(space)) => {
                        let svc = space.svc.clone();
                        let brain = tokio::task::spawn_blocking(move || svc.store.get_brain(&name))
                            .await
                            .map_err(Failure::internal)??
                            .ok_or_else(|| Failure::from(memex_core::Error::not_found("brain")))?;
                        space.svc.brains_dir().join(&brain.slug)
                    }
                    (Some(_), None) => return Err(Failure::from(memex_core::Error::not_found("brain"))),
                    (None, Some(space)) => space.svc.brains_dir(),
                    (None, None) => core.notes_dir(),
                };
                // Revealing the folder is the shell's job: it has the window.
                Ok(Json(json!({ "path": folder.display().to_string() })).into_response())
            }
            (Method::POST, ["settings"]) => {
                let body: SettingsBody = read_json(req).await?;
                match body.local_folder {
                    Some(folder) => Ok(Json(core.move_local_folder(&folder).await?).into_response()),
                    None => Ok(Json(core.compute_state()).into_response()),
                }
            }
            _ => Err(Failure::new(StatusCode::NOT_FOUND, "error-not-found", "endpoint not found")),
        }
    }
    .await;
    result.unwrap_or_else(IntoResponse::into_response)
}

/// Relays a request to the server of a space, with the token of that
/// space: the address and the token come from the same session.
async fn relay(core: Arc<Core>, space: Option<Arc<Space>>, req: Request, segments: &[&str]) -> Response {
    let Some((space, active)) = space.and_then(|s| s.active().map(|active| (s, active))) else {
        return no_space();
    };
    let method = req.method().clone();
    let path_and_query = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let (parts, body) = req.into_parts();
    let Ok(body) = axum::body::to_bytes(body, RELAY_LIMIT).await else {
        return refused(StatusCode::PAYLOAD_TOO_LARGE, "error-too-large", "request body too large");
    };
    let mut out = core
        .http
        .request(method.clone(), format!("{}{path_and_query}", active.server_url))
        .bearer_auth(&active.token)
        .body(body);
    if active.manager.state().status == SyncStatus::Offline {
        // Known to be offline: one quick attempt, so the page gets its
        // answer at once instead of waiting for a connection to time out.
        out = out.timeout(Duration::from_secs(2));
    }
    for name in [CONTENT_TYPE, ACCEPT, ACCEPT_LANGUAGE, IF_MATCH] {
        if let Some(value) = parts.headers.get(&name) {
            out = out.header(name, value);
        }
    }
    let answer = match out.send().await {
        Ok(answer) => answer,
        // Offline is a state of the app, not a failure of the request.
        Err(_) => return Failure::offline().into_response(),
    };
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut headers = HeaderMap::new();
    for name in [CONTENT_TYPE, CONTENT_DISPOSITION, CACHE_CONTROL] {
        if let Some(value) = answer.headers().get(&name) {
            headers.insert(name, value.clone());
        }
    }
    // After a password change the server closes every session and answers
    // with a new one for this device: it becomes the app token. The cookie
    // itself never reaches the page.
    let renewed = answer
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| {
            v.split(';').next()?.trim().strip_prefix(&format!("{SESSION_COOKIE}=")).map(str::to_string)
        })
        .find(|token| !token.is_empty());
    let Ok(bytes) = answer.bytes().await else { return Failure::offline().into_response() };

    if status.is_success() && !is_safe(&method) {
        if let Some(session) = renewed {
            if let Err(e) = core.adopt_token(&space, format!("{APP_TOKEN_PREFIX}{session}")).await {
                tracing::error!("cannot store the renewed session: {e}");
            }
        }
        // What was just changed on the server (a new brain, a grant, the
        // profile) should be true locally when the page asks again.
        if method == Method::DELETE && segments == ["me"] {
            // The account no longer exists: the space is signed out. The
            // replicas stay; removing them is a separate, explicit choice.
            if let Err(e) = core.disconnect(Some(&space.id), false).await {
                tracing::error!("cannot disconnect after the account was deleted: {}", e.message);
            }
        } else if matches!(segments.first(), Some(&"brains") | Some(&"me")) {
            if let Some(active) = space.active() {
                let _ = tokio::time::timeout(Duration::from_secs(10), active.manager.sync_now()).await;
            }
        }
    }
    (status, headers, Body::from(bytes)).into_response()
}

async fn events(core: Arc<Core>, space: Option<Arc<Space>>, req: Request) -> Response {
    let (mut parts, _) = req.into_parts();
    match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(upgrade) => upgrade.on_upgrade(move |socket| stream(core, space, socket)),
        Err(rejection) => rejection.into_response(),
    }
}

/// The local user of a space, as its local instance sees it.
fn local_principal(core: &Core, space: &Space) -> Option<Principal> {
    space.session()?;
    core.space_settings(&space.id)?.user.map(|user| accounts::first_party(&user, Via::Web))
}

/// The event as the interface may see it, if at all. Same rules as the
/// server's event stream.
fn visible(core: &Core, space: &Space, event: Event) -> Option<Event> {
    let p = local_principal(core, space)?;
    match event {
        Event::Changed { brain_id, change } => {
            let brain = space.svc.store.get_brain(&brain_id).ok().flatten()?;
            let access = space.svc.access(&p, &brain).ok()?;
            access
                .can_read(&change.path)
                .then(|| Event::Changed { brain_id, change: memex_service::redact_change(&access, change) })
        }
        Event::ScopeChanged { ref brain_id, ref user_id } => {
            let concerned = match user_id {
                Some(u) => *u == p.user_id,
                None => space.svc.open_brain(&p, brain_id).is_ok(),
            };
            concerned.then_some(event)
        }
        Event::BrainsChanged { .. } => Some(event),
        // The local instance has no public address.
        Event::PublicUrl { .. } => None,
    }
}

fn ai_message(core: &Core) -> String {
    json!({ "type": "ai", "ai": core.ai_state() }).to_string()
}

/// The sync state of the space of a stream.
fn sync_message(space: Option<&Arc<Space>>) -> String {
    let sync = space.and_then(|s| s.active()).map(|a| a.manager.state()).unwrap_or_default();
    json!({ "type": "sync_state", "sync": sync }).to_string()
}

/// What the switcher shows, and the brains being copied between spaces.
fn spaces_message(core: &Core) -> String {
    let state = core.compute_state();
    json!({ "type": "spaces", "space": state.space, "spaces": state.spaces, "moves": state.moves })
        .to_string()
}

/// The event stream of a space: what its local instance emits, plus its
/// sync state and the state of the spaces whenever they change.
async fn stream(core: Arc<Core>, space: Option<Arc<Space>>, mut socket: WebSocket) {
    // Without a space there is still the state to follow.
    let (_keep, mut events) = match &space {
        Some(space) => (None, space.svc.subscribe()),
        None => {
            let (sender, receiver) = tokio::sync::broadcast::channel::<Event>(1);
            (Some(sender), receiver)
        }
    };
    let mut state = core.state.subscribe();
    let mut ai = core.ai.subscribe();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    let mut last = sync_message(space.as_ref());
    let mut last_spaces = spaces_message(&core);
    if socket.send(Message::Text(last.clone().into())).await.is_err() {
        return;
    }
    let mut queued: Option<String> = None;
    loop {
        let payload = match queued.take() {
            Some(message) => message,
            None => tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => {
                        let (c, s) = (core.clone(), space.clone());
                        let shown = tokio::task::spawn_blocking(move || visible(&c, s.as_deref()?, event));
                        match shown.await {
                            Ok(Some(event)) => serde_json::to_string(&event).unwrap_or_default(),
                            _ => continue,
                        }
                    }
                    // Too slow to keep up: tell the page to refetch everything.
                    Err(RecvError::Lagged(_)) => r#"{"type":"resync"}"#.to_string(),
                    Err(RecvError::Closed) => break,
                },
                changed = state.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let spaces = spaces_message(&core);
                    if spaces != last_spaces {
                        last_spaces = spaces.clone();
                        queued = Some(spaces);
                    }
                    let message = sync_message(space.as_ref());
                    if message == last {
                        continue;
                    }
                    last = message.clone();
                    message
                }
                // A request of an AI client waits, was answered, or AI access
                // changed.
                changed = ai.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    ai_message(&core)
                }
                _ = ping.tick() => {
                    if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                    continue;
                }
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => continue,
                },
            },
        };
        if socket.send(Message::Text(payload.into())).await.is_err() {
            break;
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(method: Method, path: &str) -> Target {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        target(&method, &segments, false)
    }

    fn local(method: Method, path: &str) -> Target {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        target(&method, &segments, true)
    }

    #[test]
    fn local_mode_never_reaches_for_a_server() {
        // Content, as with a server.
        for (method, path) in [
            (Method::GET, "me"),
            (Method::GET, "brains"),
            (Method::PUT, "brains/b1/files/a.md"),
            (Method::GET, "brains/b1/history/a.md"),
            (Method::GET, "brains/b1/search"),
            // Archiving is a change of content like any other.
            (Method::POST, "brains/b1/archive"),
            (Method::POST, "brains/b1/archive/passage"),
            (Method::POST, "brains/b1/supersede"),
            (Method::POST, "brains/b1/pin"),
            (Method::GET, "brains/b1/to-sort"),
            // Brains are created, renamed, measured and exported here.
            (Method::POST, "brains"),
            (Method::PATCH, "brains/b1"),
            (Method::GET, "me/usage"),
            (Method::GET, "brains/b1/export"),
            // The AI clients of this device are listed and revoked here.
            (Method::GET, "me/authorizations"),
            (Method::DELETE, "me/authorizations/a1"),
        ] {
            assert_eq!(local(method.clone(), path), Target::Local, "{method} {path}");
        }
        assert_eq!(local(Method::PATCH, "me"), Target::LocalProfile);
        assert_eq!(local(Method::DELETE, "brains/b1"), Target::LocalDelete);
        // Everything a server would do is refused, not relayed.
        for (method, path) in [
            (Method::GET, "users"),
            (Method::POST, "invitations"),
            (Method::GET, "invite/token"),
            (Method::GET, "admin/settings"),
            (Method::DELETE, "me"),
            (Method::POST, "me/password"),
            (Method::PUT, "me/notifications"),
            (Method::GET, "brains/b1/grants"),
            (Method::PUT, "brains/b1/grants"),
            (Method::GET, "brains/b1/shares"),
            // The consent of an AI client goes through `desktop/ai`.
            (Method::GET, "oauth/consent"),
            (Method::POST, "oauth/consent"),
            (Method::POST, "password-reset"),
        ] {
            assert_eq!(local(method.clone(), path), Target::NeedsServer, "{method} {path}");
        }
        assert_eq!(local(Method::GET, "desktop/state"), Target::Desktop);
        assert_eq!(local(Method::POST, "desktop/ai/requests/r1"), Target::Desktop);
        assert_eq!(local(Method::GET, "events"), Target::Events);
        assert_eq!(local(Method::POST, "auth/login"), Target::Absent);
        assert_eq!(local(Method::GET, "sync/b1/snapshot"), Target::Absent);
    }

    #[test]
    fn content_is_local_and_administration_is_remote() {
        for (method, path) in [
            (Method::GET, "status"),
            (Method::GET, "me"),
            (Method::GET, "brains"),
            (Method::GET, "brains/b1"),
            (Method::GET, "brains/b1/tree"),
            (Method::PUT, "brains/b1/files/a/b.md"),
            (Method::DELETE, "brains/b1/files/a/b.md"),
            (Method::POST, "brains/b1/move"),
            (Method::POST, "brains/b1/folders"),
            (Method::GET, "brains/b1/history/a.md"),
            (Method::GET, "brains/b1/links/a.md"),
            (Method::GET, "brains/b1/search"),
            (Method::GET, "brains/b1/graph"),
            (Method::GET, "brains/b1/changes"),
            (Method::POST, "brains/b1/archive"),
            (Method::POST, "brains/b1/archive/passage"),
            (Method::POST, "brains/b1/supersede"),
            (Method::POST, "brains/b1/pin"),
            (Method::GET, "brains/b1/to-sort"),
        ] {
            assert_eq!(to(method.clone(), path), Target::Local, "{method} {path}");
        }
        for (method, path) in [
            (Method::GET, "users"),
            (Method::PATCH, "users/u1"),
            (Method::POST, "users/u1/reset-link"),
            (Method::POST, "invitations"),
            (Method::DELETE, "invitations/i1"),
            (Method::GET, "invite/token"),
            (Method::GET, "admin/settings"),
            (Method::POST, "admin/update/check"),
            (Method::PATCH, "me"),
            (Method::POST, "me/password"),
            (Method::GET, "me/authorizations"),
            (Method::DELETE, "me/authorizations/a1"),
            (Method::PUT, "me/notifications"),
            (Method::POST, "brains"),
            (Method::PATCH, "brains/b1"),
            (Method::DELETE, "brains/b1"),
            (Method::GET, "brains/b1/grants"),
            (Method::PUT, "brains/b1/grants"),
            (Method::GET, "brains/b1/shares"),
            (Method::DELETE, "brains/b1/shares/s1"),
            (Method::GET, "brains/b1/export"),
            (Method::GET, "me/usage"),
            (Method::GET, "oauth/consent"),
            (Method::POST, "password-reset"),
        ] {
            assert_eq!(to(method.clone(), path), Target::Remote, "{method} {path}");
        }
        assert_eq!(to(Method::GET, "desktop/state"), Target::Desktop);
        assert_eq!(to(Method::GET, "events"), Target::Events);
        assert_eq!(to(Method::POST, "auth/login"), Target::Absent);
        assert_eq!(to(Method::GET, "sync/b1/snapshot"), Target::Absent);
    }

    #[test]
    fn the_entry_redirect_stays_on_this_origin() {
        for good in ["/", "/b/agency/Notes/plan.md", "/search?q=a%20b", "/settings#sync"] {
            assert!(is_local_path(good), "{good}");
        }
        let bad = [
            "",
            "b/agency",
            "//evil.example",
            "/\\evil.example",
            "https://evil.example/",
            "/a\r\nSet-Cookie: x=1",
        ];
        for next in bad {
            assert!(!is_local_path(next), "{next:?}");
        }
    }

    #[test]
    fn secrets_are_compared_whole() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abd", "abc"));
        assert!(!same_secret("ab", "abc"));
        assert!(!same_secret("", "abc"));
    }
}
