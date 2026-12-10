//! Brains, files, grants, search and graph.

use crate::error::{invalid, rate_limited, ApiError, ApiResult};
use crate::extract::{Caller, Peer};
use crate::notifier::params;
use crate::state::AppState;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use memex_core::{Error, FileMeta, Level};
use memex_service::{PassageSelector, Shared, WriteMode, WriteOutcome};
use serde::Deserialize;
use serde_json::{json, Value};

/// Uploads may be a little larger than the 50 MB file limit (the service
/// enforces the exact limit and reports a proper error).
const BODY_LIMIT: usize = 52 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/brains", get(list).post(create))
        .route("/brains/{brain}", get(show).patch(rename).delete(remove))
        .route("/brains/{brain}/tree", get(tree))
        .route(
            "/brains/{brain}/files/{*path}",
            get(read).put(write).delete(delete_path).layer(DefaultBodyLimit::max(BODY_LIMIT)),
        )
        .route("/brains/{brain}/move", post(move_path))
        .route("/brains/{brain}/folders", post(mkdir))
        .route("/brains/{brain}/history/{*path}", get(history))
        .route("/brains/{brain}/links/{*path}", get(links))
        .route("/brains/{brain}/search", get(super::semantic::search))
        .route("/brains/{brain}/graph", get(graph))
        .route("/brains/{brain}/changes", get(changes))
        .route("/brains/{brain}/archive", post(archive))
        .route("/brains/{brain}/archive/passage", post(archive_passage))
        .route("/brains/{brain}/supersede", post(supersede))
        .route("/brains/{brain}/pin", post(pin))
        .route("/brains/{brain}/to-sort", get(to_sort))
        .route("/brains/{brain}/grants", get(list_grants).put(set_grant).delete(remove_grant))
        .route("/brains/{brain}/shares", get(list_shares))
        .route("/brains/{brain}/shares/{id}", delete(cancel_share))
        .route("/brains/{brain}/export", get(export))
        .route("/brains/{brain}/encrypt", post(encrypt))
}

async fn list(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let brains = state.run(move |svc| svc.list_brains(&caller.principal)).await?;
    Ok(Json(json!({ "brains": brains })))
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    /// Store everything the brain holds encrypted.
    #[serde(default)]
    encrypted: bool,
}

async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<CreateBody>,
) -> ApiResult<Json<Value>> {
    let brain = state.run(move |svc| svc.create_brain_with(&caller.principal, &b.name, b.encrypted)).await?;
    Ok(Json(json!({ "brain": brain })))
}

/// Encrypts a clear brain, for good. Answers once it is done.
async fn encrypt(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let brain = state.run(move |svc| svc.encrypt_brain(&caller.principal, &brain)).await?;
    Ok(Json(json!({ "brain": brain })))
}

async fn show(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let info = state
        .run(move |svc| {
            let (b, _) = svc.open_brain(&caller.principal, &brain)?;
            svc.list_brains(&caller.principal)?
                .into_iter()
                .find(|i| i.brain.id == b.id)
                .ok_or_else(|| Error::not_found("brain"))
        })
        .await?;
    Ok(Json(json!({ "brain": info })))
}

async fn rename(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<NameBody>,
) -> ApiResult<Json<Value>> {
    let brain = state.run(move |svc| svc.rename_brain(&caller.principal, &brain, &b.name)).await?;
    Ok(Json(json!({ "brain": brain })))
}

async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.delete_brain(&caller.principal, &brain)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn tree(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let (entries, seq) = state
        .run(move |svc| {
            let (b, _) = svc.open_brain(&caller.principal, &brain)?;
            Ok((svc.tree(&caller.principal, &b.id)?, b.seq))
        })
        .await?;
    Ok(Json(json!({ "entries": entries, "seq": seq })))
}

#[derive(Deserialize)]
struct ReadQuery {
    /// Read the version recorded at this change number instead of the current one.
    seq: Option<i64>,
    /// Force a download (`Content-Disposition: attachment`).
    download: Option<String>,
}

/// Content types that are safe to display inline from our own origin.
/// Everything else is sent as a download. HTML and SVG are never rendered
/// as documents: a note attachment must not be able to run script here.
fn inline_type(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "md" | "markdown" | "txt" | "canvas" | "json" | "csv" | "yml" | "yaml" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn header_value(s: &str) -> HeaderValue {
    HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<ReadQuery>,
) -> ApiResult<Response> {
    let p = path.clone();
    let (bytes, meta) = state
        .run(move |svc| match q.seq {
            Some(seq) => Ok((svc.read_version(&caller.principal, &brain, &p, seq)?, None)),
            None => {
                let f = svc.read(&caller.principal, &brain, &p)?;
                Ok((f.bytes, Some(f.meta)))
            }
        })
        .await?;
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    let inline = inline_type(&path).filter(|_| q.download.is_none());
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(inline.unwrap_or("application/octet-stream")));
    if inline.is_none() {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Even if a browser decided to render it, it would be inert.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; style-src 'unsafe-inline'"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    if let Some(meta) = meta {
        h.insert(header::ETAG, header_value(&format!("\"{}\"", meta.hash)));
        h.insert("x-memex-hash", header_value(&meta.hash));
        h.insert("x-memex-seq", header_value(&meta.seq.to_string()));
        h.insert("x-memex-updated-at", header_value(&meta.updated_at.to_string()));
    }
    Ok(res)
}

#[derive(Deserialize)]
struct WriteQuery {
    /// `overwrite` (default), `create` or `merge`.
    mode: Option<String>,
    /// Hash of the version the edit started from (`merge`).
    base: Option<String>,
    /// Only write if the current hash is this one.
    if_match: Option<String>,
    /// `1` for a save of the editor: successive ones make one entry of
    /// the history.
    autosave: Option<String>,
}

fn outcome_json(outcome: WriteOutcome) -> Value {
    let meta_json = |m: &FileMeta| json!(m);
    match outcome {
        WriteOutcome::Written { meta } => json!({ "outcome": "written", "meta": meta_json(&meta) }),
        WriteOutcome::Unchanged { meta } => json!({ "outcome": "unchanged", "meta": meta_json(&meta) }),
        WriteOutcome::Merged { meta, content } => json!({
            "outcome": "merged",
            "meta": meta_json(&meta),
            "content": String::from_utf8_lossy(&content),
        }),
        WriteOutcome::Conflict { meta, conflict_path, conflict_meta } => json!({
            "outcome": "conflict",
            "meta": meta_json(&meta),
            "conflict_path": conflict_path,
            "conflict_meta": meta_json(&conflict_meta),
        }),
    }
}

async fn write(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<WriteQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let if_match = q.if_match.or_else(|| {
        headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()).map(|v| v.trim_matches('"').to_string())
    });
    let mode = match (q.mode.as_deref(), if_match) {
        (Some("merge"), _) => WriteMode::Merge { base: q.base.filter(|b| !b.is_empty()) },
        (Some("create"), _) => WriteMode::Create,
        (None | Some("overwrite"), Some(hash)) => WriteMode::IfMatch(hash),
        (None | Some("overwrite"), None) => WriteMode::Overwrite,
        _ => return Err(invalid("unknown write mode")),
    };
    let autosave = q.autosave.as_deref().is_some_and(|v| v == "1" || v == "true");
    let outcome = state
        .run(move |svc| {
            if autosave {
                svc.autosave(&caller.principal, &brain, &path, body.to_vec(), mode)
            } else {
                svc.write(&caller.principal, &brain, &path, body.to_vec(), mode)
            }
        })
        .await?;
    Ok(Json(outcome_json(outcome)))
}

#[derive(Deserialize)]
struct DeleteQuery {
    if_match: Option<String>,
}

async fn delete_path(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<Json<Value>> {
    let n = state.run(move |svc| svc.delete(&caller.principal, &brain, &path, q.if_match.as_deref())).await?;
    Ok(Json(json!({ "deleted": n })))
}

#[derive(Deserialize)]
struct MoveBody {
    from: String,
    to: String,
}

async fn move_path(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<MoveBody>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.rename(&caller.principal, &brain, &b.from, &b.to)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FolderBody {
    path: String,
}

async fn mkdir(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<FolderBody>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.mkdir(&caller.principal, &brain, &b.path)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

async fn history(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<LimitQuery>,
) -> ApiResult<Json<Value>> {
    let list = state
        .run(move |svc| svc.history(&caller.principal, &brain, &path, q.limit.unwrap_or(50) as i64))
        .await?;
    Ok(Json(json!({ "changes": list })))
}

async fn links(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let info = state.run(move |svc| svc.links(&caller.principal, &brain, &path)).await?;
    Ok(Json(json!(info)))
}

/// `1` or `true`: how a query string says yes.
pub(crate) fn flag(value: Option<&str>) -> bool {
    value.is_some_and(|v| v == "1" || v == "true")
}

#[derive(Deserialize)]
struct GraphQuery {
    /// Also show archived notes (marked `archived`).
    include_archived: Option<String>,
}

async fn graph(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<GraphQuery>,
) -> ApiResult<Json<Value>> {
    let include = flag(q.include_archived.as_deref());
    let g = state.run(move |svc| svc.graph_with(&caller.principal, &brain, include)).await?;
    Ok(Json(json!(g)))
}

#[derive(Deserialize)]
struct ArchiveBody {
    paths: Vec<String>,
    /// `false` restores.
    archived: bool,
}

/// Archives notes, or restores them, as one entry of the history.
async fn archive(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<ArchiveBody>,
) -> ApiResult<Json<Value>> {
    if b.paths.is_empty() || b.paths.len() > memex_service::TO_SORT_MAX {
        return Err(invalid("paths must name between 1 and 1000 notes"));
    }
    let files =
        state.run(move |svc| svc.set_archived(&caller.principal, &brain, &b.paths, b.archived)).await?;
    Ok(Json(json!({ "files": files })))
}

#[derive(Deserialize)]
struct PinBody {
    paths: Vec<String>,
    /// `false` unpins.
    pinned: bool,
}

/// Pins notes, or unpins them, as one entry of the history.
async fn pin(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<PinBody>,
) -> ApiResult<Json<Value>> {
    if b.paths.is_empty() || b.paths.len() > memex_service::TO_SORT_MAX {
        return Err(invalid("paths must name between 1 and 1000 notes"));
    }
    let files = state.run(move |svc| svc.set_pinned(&caller.principal, &brain, &b.paths, b.pinned)).await?;
    Ok(Json(json!({ "files": files })))
}

#[derive(Deserialize)]
struct PassageBody {
    path: String,
    /// `false` restores.
    archived: bool,
    /// First and last line, counted from 1.
    lines: Option<(usize, usize)>,
    /// A heading: the section under it.
    section: Option<String>,
    /// Exact text, occurring once: the lines holding it.
    text: Option<String>,
    /// Every archived passage of the note (to restore them).
    #[serde(default)]
    all: bool,
    /// Do nothing unless the note still has this hash.
    if_match: Option<String>,
}

/// Archives lines of a note, or restores an archived passage.
async fn archive_passage(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<PassageBody>,
) -> ApiResult<Json<Value>> {
    let selector = match (b.lines, b.section, b.text, b.all) {
        (Some((first, last)), None, None, false) => PassageSelector::Lines { first, last },
        (None, Some(section), None, false) => PassageSelector::Section(section),
        (None, None, Some(text), false) => PassageSelector::Text(text),
        (None, None, None, true) => PassageSelector::All,
        _ => return Err(invalid("give one of lines, section, text or all")),
    };
    let meta = state
        .run(move |svc| {
            let (p, if_match) = (&caller.principal, b.if_match.as_deref());
            if b.archived {
                svc.archive_passage(p, &brain, &b.path, &selector, if_match)
            } else {
                svc.restore_passage(p, &brain, &b.path, &selector, if_match)
            }
        })
        .await?;
    Ok(Json(json!({ "meta": meta })))
}

#[derive(Deserialize)]
struct SupersedeBody {
    path: String,
    /// The note that replaces `path`; `null` removes the mark.
    by: Option<String>,
}

async fn supersede(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<SupersedeBody>,
) -> ApiResult<Json<Value>> {
    let meta = state
        .run(move |svc| svc.set_superseded_by(&caller.principal, &brain, &b.path, b.by.as_deref()))
        .await?;
    Ok(Json(json!({ "meta": meta })))
}

#[derive(Deserialize)]
struct ToSortQuery {
    /// Days without a modification or a read (default 180).
    days: Option<i64>,
    limit: Option<usize>,
}

/// Notes left alone for long: candidates for archiving.
async fn to_sort(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<ToSortQuery>,
) -> ApiResult<Json<Value>> {
    let found = state
        .run(move |svc| {
            svc.to_sort(&caller.principal, &brain, q.days, q.limit.unwrap_or(200), memex_core::now())
        })
        .await?;
    Ok(Json(json!(found)))
}

/// Requests that may wait on the change feed at once, instance-wide. One
/// more is answered at once, as if it had not asked to wait.
pub const FEED_WAITERS: usize = 256;
/// The longest a request may wait on the change feed, in seconds.
pub const FEED_MAX_WAIT: u64 = 30;

#[derive(Deserialize)]
struct ChangesQuery {
    limit: Option<usize>,
    /// The cursor of a previous answer: asks for what came after it,
    /// oldest first.
    since: Option<i64>,
    /// With `since`: seconds to wait for a change when there is none.
    wait: Option<u64>,
}

/// The recent changes of a brain, newest first; or, with `since`, the
/// changes after that cursor, oldest first, with the cursor to ask from
/// next time. `wait` holds the request until something changes (long
/// polling). Rights are looked at again every time the list is read.
async fn changes(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<ChangesQuery>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Json<Value>> {
    let Some(since) = q.since else {
        let list = state
            .run(move |svc| svc.recent_changes(&caller.principal, &brain, q.limit.unwrap_or(50)))
            .await?;
        return Ok(Json(json!({ "changes": list, "now": memex_core::now() })));
    };
    let limit = q.limit.unwrap_or(500).clamp(1, 1000) as i64;
    // Each read after the first starts from who the caller is *then*: a
    // key revoked, a session closed or a folder taken back while the
    // request waited must not be answered from what was true before.
    let read = |state: &AppState, principal: Option<memex_core::Principal>| {
        let (brain, headers, state) = (brain.clone(), headers.clone(), state.clone());
        async move {
            let app = state.clone();
            state
                .run(move |svc| {
                    let principal = match principal {
                        Some(known) => known,
                        None => {
                            crate::extract::authenticate(&app, &axum::http::Method::GET, &headers)
                                .map_err(|e| e.0)?
                                .principal
                        }
                    };
                    svc.changes_since(&principal, &brain, since, limit)
                })
                .await
        }
    };
    let answer = |(list, cursor): (Vec<memex_core::Change>, i64)| {
        Json(json!({ "changes": list, "cursor": cursor, "now": memex_core::now() }))
    };
    let wait = q.wait.unwrap_or(0).min(FEED_MAX_WAIT);
    // Listening starts before the first read, so that a change made
    // between the read and the wait is not missed.
    let mut events = state.svc.subscribe();
    let first = read(&state, Some(caller.principal.clone())).await?;
    if wait == 0 || !first.0.is_empty() {
        return Ok(answer(first));
    }
    let Ok(_waiter) = state.feed_waiters.clone().try_acquire_owned() else { return Ok(answer(first)) };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait);
    let mut latest = first;
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            // Any change, or a change of rights, is a reason to look
            // again; what the caller may see of it is decided by the read.
            Ok(Ok(memex_service::Event::Changed { .. } | memex_service::Event::ScopeChanged { .. }))
            | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                // The same answers as a new request would get: a caller
                // who lost the brain while waiting is told so.
                latest = read(&state, None).await?;
                if !latest.0.is_empty() {
                    break;
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => break,
        }
    }
    Ok(answer(latest))
}

async fn list_grants(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let grants = state.run(move |svc| svc.list_grants(&caller.principal, &brain)).await?;
    Ok(Json(json!({ "grants": grants })))
}

#[derive(Deserialize)]
struct GrantBody {
    #[serde(default)]
    path: String,
    /// The person, by account…
    user_id: Option<String>,
    /// …or by the exact address they read. One of the two.
    email: Option<String>,
    level: Level,
}

async fn set_grant(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<GrantBody>,
) -> ApiResult<StatusCode> {
    let actor = caller.user.name.clone();
    let (path, level) = (b.path.clone(), b.level);
    let Some(user_id) = b.user_id else {
        let email = b.email.ok_or_else(|| invalid("user_id or email is required"))?;
        let from = state.client_ip(&headers, peer.0);
        return share_by_email(state, headers, from, caller, brain, path, email, level).await;
    };
    let (encrypted, brain_name, target) = state
        .run(move |svc| {
            svc.set_grant(&caller.principal, &brain, &b.path, &user_id, b.level)?;
            let (brain, _) = svc.open_brain(&caller.principal, &brain)?;
            Ok((svc.is_encrypted(&brain), brain.name, svc.store.get_user(&user_id)?))
        })
        .await?;
    // A message leaves the instance: it names no folder of an encrypted brain.
    let path = if encrypted { String::new() } else { path };
    if let (Some(target), true) = (target, level >= Level::Read) {
        let url = state.base_url(&headers);
        let state = state.clone();
        tokio::spawn(async move {
            let p = params(&[
                ("actor", &actor),
                ("brain", &brain_name),
                ("path", &path),
                ("level", level.as_str()),
                ("url", &url),
            ]);
            state.notify_user(&target, memex_notify::Event::AccessGranted, p).await;
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Shares a folder with whoever reads an address.
///
/// The answer is the same whether or not the address has an account: with
/// one, the folder appears for that person; without, the share waits and
/// the address is invited to sign up. Either way they are told by e-mail,
/// in the background so that timing says nothing either.
///
/// A message to an address without an account goes to someone who asked
/// nothing of this instance: besides the limit of the account that
/// shares, such messages are counted per client address (`from`) and for
/// the whole instance. Over either count the share is still recorded and
/// the answer is the same; only the message is not sent.
#[allow(clippy::too_many_arguments)]
async fn share_by_email(
    state: AppState,
    headers: HeaderMap,
    from: String,
    caller: Caller,
    brain: String,
    path: String,
    email: String,
    level: Level,
) -> ApiResult<StatusCode> {
    // Each call may send a message to an address chosen by the caller.
    if !state.share_limiter.check(&caller.user.id) {
        return Err(rate_limited());
    }
    let actor = caller.user.clone();
    let shared_path = path.clone();
    let (encrypted, brain_name, shared) = state
        .run(move |svc| {
            let shared = svc.share_by_email(&caller.principal, &brain, &shared_path, &email, level)?;
            let (brain, _) = svc.open_brain(&caller.principal, &brain)?;
            Ok((svc.is_encrypted(&brain), brain.name, shared))
        })
        .await?;
    let path = if encrypted { String::new() } else { path };
    let base = state.base_url(&headers);
    let state = state.clone();
    tokio::spawn(async move {
        let mut p = vec![
            ("actor", actor.name.as_str()),
            ("brain", brain_name.as_str()),
            ("path", path.as_str()),
            ("level", level.as_str()),
        ];
        match shared {
            Shared::Granted(target) => {
                p.push(("url", &base));
                state.notify_user(&target, memex_notify::Event::AccessGranted, params(&p)).await;
            }
            Shared::Pending { email } => {
                if !state.may_mail_stranger(&from) {
                    tracing::warn!("share invitation not sent: too many messages to unknown addresses");
                    return;
                }
                let url = format!("{base}/signup?email={}", query_value(&email));
                p.push(("url", &url));
                state
                    .notify_email(&email, memex_notify::Event::ShareInvitation, &actor.locale, params(&p))
                    .await;
            }
            Shared::Nothing => {}
        }
    });
    Ok(StatusCode::NO_CONTENT)
}

/// Percent-encodes a query-string value.
fn query_value(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// Shares that wait for their address to get an account.
async fn list_shares(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let shares = state.run(move |svc| svc.list_pending_shares(&caller.principal, &brain)).await?;
    let shares: Vec<Value> = shares
        .iter()
        .map(|s| {
            json!({
                "id": s.id, "path": s.path, "email": s.email, "level": s.level,
                "created_at": s.created_at, "expires_at": s.expires_at,
            })
        })
        .collect();
    Ok(Json(json!({ "shares": shares })))
}

async fn cancel_share(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.cancel_pending_share(&caller.principal, &brain, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends archive bytes to the response as they are produced, so a large
/// brain is never held in memory.
struct ChannelWriter(tokio::sync::mpsc::Sender<std::io::Result<Bytes>>);

impl std::io::Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Fails once the client has gone away, which stops the export.
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(buf)))
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The files of a brain that the caller can read, as a `.tar.gz` archive.
async fn export(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Response> {
    let principal = caller.principal.clone();
    let wanted = brain.clone();
    // Refusals are answered with a proper status, before any byte is sent.
    let slug = state.run(move |svc| Ok(svc.open_brain(&principal, &wanted)?.0.slug)).await?;
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(8);
    let svc = state.svc.clone();
    tokio::task::spawn_blocking(move || {
        let out = std::io::BufWriter::with_capacity(64 * 1024, ChannelWriter(tx.clone()));
        if let Err(e) = svc.export(&caller.principal, &brain, out) {
            // Cuts the download short instead of ending it as if complete.
            let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
        }
    });
    let stream =
        futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|chunk| (chunk, rx)) });
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{slug}.tar.gz\""))
        .map_err(|_| ApiError(Error::internal("invalid archive name")))?;
    let mut response = Body::from_stream(stream).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/gzip"));
    response.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
struct GrantQuery {
    #[serde(default)]
    path: String,
    user_id: String,
}

async fn remove_grant(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<GrantQuery>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.remove_grant(&caller.principal, &brain, &q.path, &q.user_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}
