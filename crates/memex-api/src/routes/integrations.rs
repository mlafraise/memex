//! API keys and one-time login links (see `docs/integrations.md`).

use crate::error::{rate_limited, ApiError, ApiResult};
use crate::extract::{same_origin, session_cookie, Caller};
use crate::routes::ui::frame_ancestors_directive;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, LOCATION, REFERRER_POLICY, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use memex_auth::crypto::{hash_token, new_token};
use memex_auth::{accounts, apikeys};
use memex_core::{new_id, now, Error, ErrorKind, Level, NotePath, Restriction, Role, User};
use memex_store::{LoginLink, Webhook};
use serde::Deserialize;
use serde_json::{json, Value};

/// How long a login link lasts when the request does not say.
pub const LOGIN_LINK_TTL: i64 = 60;
/// The longest a login link may last.
pub const LOGIN_LINK_MAX_TTL: i64 = 600;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api-keys", get(list_keys).post(create_key))
        .route("/api-keys/{id}", delete(revoke_key))
        .route("/login-links", post(create_login_link))
        .route("/webhooks", get(list_webhooks).post(create_webhook))
        .route("/webhooks/{id}", delete(delete_webhook))
}

/// The pages a login link opens. They are not part of the single-page
/// app: they must work before it is loaded, and without a session.
pub fn pages() -> Router<AppState> {
    Router::new()
        .route("/login-link.js", get(login_link_script))
        .route("/login-link/{token}", get(login_link_page).post(use_login_link))
}

fn refused(kind: ErrorKind, code: &str, message: &str) -> ApiError {
    ApiError(Error::new(kind, code, message))
}

fn keys_enabled(state: &AppState) -> ApiResult<()> {
    if state.integrations.api_keys {
        Ok(())
    } else {
        Err(refused(
            ErrorKind::Forbidden,
            "error-api-keys-disabled",
            "API keys are not enabled on this instance",
        ))
    }
}

// ----- API keys ----------------------------------------------------------

#[derive(Deserialize)]
struct KeyBody {
    name: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    grants: Vec<Restriction>,
}

/// Creates a key for the caller. The key itself is in the answer and
/// nowhere else afterwards.
async fn create_key(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<KeyBody>,
) -> ApiResult<Json<Value>> {
    keys_enabled(&state)?;
    // A person, signed in: a key (or an AI client) never makes keys.
    let caller = caller.first_party()?;
    let (key, secret) = state
        .run(move |svc| {
            apikeys::validate(&b.name, &b.scopes, &b.grants)?;
            // Each grant names a folder its creator can read today. What
            // the key may do there is decided again at each request: the
            // lesser of this grant and of what the account then holds.
            let mut grants = Vec::new();
            for g in b.grants {
                let path = NotePath::parse(&g.path)?;
                let (brain, access) = svc.open_brain(&caller.principal, &g.brain_id)?;
                if svc.is_encrypted(&brain) {
                    // A key carries no brain key and could never open it.
                    return Err(Error::invalid(
                        "error-api-key-encrypted",
                        "an API key cannot be given access to an encrypted brain",
                    ));
                }
                if access.level(path.as_str()) < Level::Read {
                    return Err(Error::not_found("folder"));
                }
                grants.push(Restriction {
                    brain_id: brain.id,
                    path: path.as_str().to_string(),
                    level: g.level,
                });
            }
            apikeys::create(&svc.store, &caller.user, &b.name, &b.scopes, grants)
        })
        .await?;
    let mut body = json!(key);
    body["key"] = json!(secret);
    Ok(Json(body))
}

#[derive(Deserialize)]
struct ListQuery {
    /// Administrators: the keys of every account.
    #[serde(default)]
    all: Option<String>,
}

/// The caller's keys, without any secret. An administrator may list
/// everyone's (`?all=1`), without the folders of other people's keys.
async fn list_keys(
    State(state): State<AppState>,
    caller: Caller,
    axum::extract::Query(q): axum::extract::Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let all = q.all.is_some_and(|v| v == "1" || v == "true") && caller.user.role == Role::Admin;
    let enabled = state.integrations.api_keys;
    let keys = state
        .run(move |svc| {
            let me = caller.user.id.clone();
            let mut keys = svc.store.list_api_keys(if all { None } else { Some(&me) })?;
            let mut out = Vec::new();
            for key in &mut keys {
                if key.created_by != me {
                    key.grants.clear();
                }
                let owner = svc.store.get_user(&key.created_by)?.map(|u| u.name).unwrap_or_default();
                let mut v = json!(key);
                v["owner_name"] = json!(owner);
                out.push(v);
            }
            Ok(out)
        })
        .await?;
    Ok(Json(json!({ "api_keys": keys, "enabled": enabled, "scopes": apikeys::SCOPES })))
}

async fn revoke_key(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state.run(move |svc| apikeys::revoke(&svc.store, &caller.user, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- outgoing webhooks -------------------------------------------------

fn webhooks_enabled(state: &AppState) -> ApiResult<()> {
    if state.integrations.webhooks {
        Ok(())
    } else {
        Err(refused(
            ErrorKind::Forbidden,
            "error-webhooks-disabled",
            "webhooks are not enabled on this instance",
        ))
    }
}

#[derive(Deserialize)]
struct WebhookBody {
    url: String,
    brain_id: String,
    #[serde(default)]
    path: String,
    /// Signs the deliveries; one is made when the request brings none.
    secret: Option<String>,
}

/// What is listed of a webhook: everything but its secret.
fn webhook_json(hook: &Webhook) -> Value {
    json!({
        "id": hook.id,
        "brain_id": hook.brain_id,
        "path": hook.path,
        "url": hook.url,
        "created_at": hook.created_at,
        "failures": hook.failures,
        "disabled_at": hook.disabled_at,
        "last_status": hook.last_status,
        "last_at": hook.last_at,
        "api_key_id": hook.key_id,
    })
}

/// Creates a webhook for the caller on a folder the caller can read. The
/// secret is in the answer and nowhere else afterwards.
async fn create_webhook(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<WebhookBody>,
) -> ApiResult<Json<Value>> {
    webhooks_enabled(&state)?;
    let caller = caller.first_party_or_key(apikeys::SCOPE_WEBHOOKS_MANAGE)?;
    let policy = crate::webhooks::policy(&state);
    let (hook, secret) = state
        .run(move |svc| {
            let invalid = |code: &str, message: String| Error::invalid(code, message);
            let url = memex_notify::outgoing::check_url(b.url.trim(), policy)
                .map_err(|reason| invalid("error-webhook-url", reason))?;
            let secret = match b.secret {
                Some(s) if (16..=200).contains(&s.len()) && !s.chars().any(char::is_control) => s,
                Some(_) => {
                    return Err(invalid(
                        "error-webhook-secret",
                        "the secret must be 16 to 200 characters".into(),
                    ))
                }
                None => new_token(),
            };
            let path = if b.path.trim_matches('/').is_empty() {
                String::new()
            } else {
                NotePath::parse(&b.path)?.as_str().to_string()
            };
            // With a key, within the folders of the key: the principal is
            // the key's.
            let (brain, access) = svc.open_brain(&caller.principal, &b.brain_id)?;
            if svc.is_encrypted(&brain) {
                // Even a path says something about an encrypted brain.
                return Err(invalid("error-webhook-encrypted", "an encrypted brain has no webhooks".into()));
            }
            if access.level(&path) < Level::Read {
                return Err(Error::not_found("folder"));
            }
            if svc.store.list_webhooks(&caller.user.id)?.len() >= crate::webhooks::MAX_PER_ACCOUNT {
                return Err(Error::conflict("error-webhook-limit", "too many webhooks"));
            }
            let hook = Webhook {
                id: new_id(),
                user_id: caller.user.id.clone(),
                key_id: caller.key.as_ref().map(|k| k.id.clone()),
                brain_id: brain.id,
                path,
                url: url.to_string(),
                secret: secret.clone(),
                created_at: now(),
                failures: 0,
                disabled_at: None,
                last_status: None,
                last_at: None,
            };
            svc.store.create_webhook(&hook)?;
            apikeys::audit(
                &svc.store,
                &caller.user,
                caller.key_name(),
                "webhook.created",
                &hook.id,
                &hook.path,
            );
            Ok((hook, secret))
        })
        .await?;
    let mut body = webhook_json(&hook);
    body["secret"] = json!(secret);
    Ok(Json(body))
}

/// The webhooks a caller manages: a person, those of their account; a
/// key, those it created.
fn manages(caller: &Caller, hook: &Webhook) -> bool {
    hook.user_id == caller.user.id
        && match &caller.key {
            Some(key) => hook.key_id.as_deref() == Some(key.id.as_str()),
            None => true,
        }
}

async fn list_webhooks(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party_or_key(apikeys::SCOPE_WEBHOOKS_MANAGE)?;
    let enabled = state.integrations.webhooks;
    let hooks = state
        .run(move |svc| {
            let hooks = svc.store.list_webhooks(&caller.user.id)?;
            Ok(hooks.iter().filter(|h| manages(&caller, h)).map(webhook_json).collect::<Vec<_>>())
        })
        .await?;
    Ok(Json(json!({ "webhooks": hooks, "enabled": enabled })))
}

async fn delete_webhook(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party_or_key(apikeys::SCOPE_WEBHOOKS_MANAGE)?;
    state
        .run(move |svc| {
            let hook = svc.store.get_webhook(&id)?.filter(|h| manages(&caller, h));
            let Some(hook) = hook else { return Err(Error::not_found("webhook")) };
            svc.store.delete_webhook(&hook.id)?;
            apikeys::audit(
                &svc.store,
                &caller.user,
                caller.key_name(),
                "webhook.deleted",
                &hook.id,
                &hook.path,
            );
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- login links -------------------------------------------------------

#[derive(Deserialize)]
struct LinkBody {
    /// Id or e-mail address of the account to sign in.
    user: String,
    redirect: Option<String>,
    ttl_seconds: Option<i64>,
}

fn link_private() -> Error {
    Error::new(
        ErrorKind::Forbidden,
        "error-login-link-private",
        "a login link cannot be made for this account",
    )
}

/// Whether `caller` may sign `target` in with a link. A login link opens
/// the account, so the rule is the narrowest that still serves:
///
/// - only an administrator, in person or through a key with the scope;
/// - in person, on an instance whose accounts come from invitations: any
///   account (the administrator could already reset its password);
/// - in person, where anyone can sign up: their own account only, as for
///   reset links, because the role opens nobody's brains there;
/// - through an API key, on any instance: only accounts created from an
///   invitation that this same key made, and never an administrator. Not
///   the key's own account either: a link for it would turn a key limited
///   to a few scopes into a full session of an administrator.
fn may_sign_in(open: bool, caller: &Caller, target: &User, origin: Option<&str>) -> Result<(), Error> {
    if caller.user.role != Role::Admin {
        return Err(Error::forbidden());
    }
    let allowed = match &caller.key {
        Some(key) => target.role != Role::Admin && origin == Some(key.id.as_str()),
        None => !open || target.id == caller.user.id,
    };
    if allowed {
        Ok(())
    } else {
        Err(link_private())
    }
}

async fn create_login_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<LinkBody>,
) -> ApiResult<Json<Value>> {
    if !state.integrations.login_links {
        return Err(refused(
            ErrorKind::Forbidden,
            "error-login-links-disabled",
            "login links are not enabled on this instance",
        ));
    }
    let caller = caller.first_party_or_key(apikeys::SCOPE_LOGIN_LINKS_CREATE)?;
    if caller.user.role != Role::Admin {
        return Err(ApiError(Error::forbidden()));
    }
    if !state.link_limiter.check(&caller.user.id) {
        return Err(rate_limited());
    }
    let redirect = b.redirect.as_deref().unwrap_or("/");
    let redirect = crate::integrations::local_redirect(redirect)
        .map_err(|why| ApiError(Error::invalid("error-redirect-invalid", why)))?
        .to_string();
    let ttl = b.ttl_seconds.unwrap_or(LOGIN_LINK_TTL);
    if !(1..=LOGIN_LINK_MAX_TTL).contains(&ttl) {
        return Err(crate::error::invalid("ttl_seconds must be between 1 and 600"));
    }
    let expires_at = now() + ttl;
    let token = state
        .run(move |svc| {
            let wanted = b.user.trim();
            let target = match svc.store.get_user(wanted)? {
                Some(user) => Some(user),
                None => svc.store.get_user_by_email(wanted)?.map(|(user, _)| user),
            }
            .ok_or_else(|| Error::not_found("user"))?;
            let origin = svc.store.user_origin(&target.id)?;
            may_sign_in(svc.account_is_private(&target.id)?, &caller, &target, origin.as_deref())?;
            // Nobody signs in to an account that is disabled, or whose
            // address was never confirmed.
            if target.disabled || !svc.store.is_verified(&target.id)? {
                return Err(Error::conflict(
                    "error-login-link-account",
                    "this account cannot sign in: it is disabled or not confirmed",
                ));
            }
            let token = new_token();
            let link = LoginLink {
                id: new_id(),
                user_id: target.id.clone(),
                redirect,
                created_by: caller.user.id.clone(),
            };
            svc.store.create_login_link(&link, &hash_token(&token), expires_at)?;
            apikeys::audit(
                &svc.store,
                &caller.user,
                caller.key_name(),
                "login_link.created",
                &target.email,
                &format!("{} ttl={ttl}s", link.id),
            );
            Ok(token)
        })
        .await?;
    let url = format!("{}/login-link/{token}", state.base_url(&headers));
    Ok(Json(json!({ "url": url, "expires_at": expires_at })))
}

/// Submits the form of the page when the page is shown in a frame.
///
/// A link that is fetched must not be spent by the fetch: the previews of
/// chat applications, mail scanners and browser prefetch all issue plain
/// `GET` requests, so signing in takes a `POST`. In a frame the page was
/// put there by the embedding application, a moment ago, for the person
/// looking at it: the form is submitted at once. Opened as a page of its
/// own (a link someone was sent), it waits for the button, so that a
/// scanner that runs scripts does not spend it either.
const LOGIN_LINK_SCRIPT: &str =
    "if (window.self !== window.top) { document.getElementById('go').submit(); }\n";

async fn login_link_script() -> Response {
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8")),
            (CACHE_CONTROL, HeaderValue::from_static("public, max-age=300")),
        ],
        LOGIN_LINK_SCRIPT,
    )
        .into_response()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A page of plain HTML, served with a policy of its own: one script of
/// ours, a form that posts to us, and the frames the instance allows.
fn page(
    state: &AppState,
    headers: &HeaderMap,
    status: StatusCode,
    message_key: &str,
    form: bool,
) -> Response {
    let lang =
        memex_i18n::negotiate(headers.get("accept-language").and_then(|v| v.to_str().ok()).unwrap_or(""));
    let message = escape(&memex_i18n::t(lang, message_key));
    let name = escape(&state.instance_name());
    let body = if form {
        format!(
            "<form method=\"post\" id=\"go\"><p>{message}</p><button type=\"submit\">{}</button></form>\
             <script src=\"/login-link.js\"></script>",
            escape(&memex_i18n::t(lang, "ui-login-link-continue"))
        )
    } else {
        format!("<p>{message}</p>")
    };
    let html = format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\"><title>{name}</title>\
         <style>body{{font:16px system-ui,sans-serif;margin:15vh auto;max-width:26rem;padding:0 1rem;\
         text-align:center;color-scheme:light dark}}button{{font:inherit;padding:.5rem 1.2rem}}</style>\
         </head><body><h1>{name}</h1>{body}</body></html>"
    );
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; form-action 'self'; \
         base-uri 'none'; {}",
        frame_ancestors_directive(&state.integrations)
    );
    let mut res = (status, html).into_response();
    let h = res.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Everywhere else Memex sends `no-referrer`, under which a browser
    // posts a form with `Origin: null` and the check of `use_login_link`
    // could not tell our own form from a forged one. The address, token
    // included, is still never sent to another origin.
    h.insert(REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    if let Ok(csp) = HeaderValue::from_str(&csp) {
        h.insert(CONTENT_SECURITY_POLICY, csp);
    }
    crate::routes::ui::mark_framable(&state.integrations, &mut res);
    res
}

fn gone(state: &AppState, headers: &HeaderMap) -> Response {
    page(state, headers, StatusCode::NOT_FOUND, "error-token-invalid", false)
}

/// Shows the page of a link. Nothing is spent and nobody is signed in.
async fn login_link_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<Response> {
    if !state.integrations.login_links {
        return Ok(gone(&state, &headers));
    }
    let live = state.run(move |svc| svc.store.login_link_is_live(&hash_token(token.trim()))).await?;
    Ok(if live {
        page(&state, &headers, StatusCode::OK, "ui-login-link-ready", true)
    } else {
        gone(&state, &headers)
    })
}

/// Spends the link: opens a session for its account and goes to its
/// `redirect`. The session carries no key derived from a password, so
/// encrypted brains stay locked in it (`error-brain-locked`) until the
/// person signs in with their password.
async fn use_login_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<Response> {
    // The form of our own page; another site has no business posting here.
    if !state.integrations.login_links || !same_origin(&state, &headers) {
        return Ok(gone(&state, &headers));
    }
    let ua = headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let opened = state
        .run(move |svc| {
            let Some(link) = svc.store.take_login_link(&hash_token(token.trim()))? else { return Ok(None) };
            // Looked at again now: the account may have been disabled, or
            // the instance opened, since the link was made.
            let Some(user) = svc.store.get_user(&link.user_id)?.filter(|u| !u.disabled) else {
                return Ok(None);
            };
            if !svc.store.is_verified(&user.id)? {
                return Ok(None);
            }
            let session = accounts::open_session(&svc.store, &user, &ua)?;
            apikeys::audit(&svc.store, &user, None, "login_link.used", &user.email, &link.id);
            Ok(Some((session, link.redirect)))
        })
        .await?;
    let Some((session, redirect)) = opened else { return Ok(gone(&state, &headers)) };
    // Checked when the link was made; checked again where it is used.
    let redirect = crate::integrations::local_redirect(&redirect).unwrap_or("/").to_string();
    let mut res = StatusCode::SEE_OTHER.into_response();
    let h = res.headers_mut();
    h.insert(LOCATION, HeaderValue::from_str(&redirect).unwrap_or(HeaderValue::from_static("/")));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(cookie) = HeaderValue::from_str(&session_cookie(&state, &headers, &session)) {
        h.insert(SET_COOKIE, cookie);
    }
    Ok(res)
}
