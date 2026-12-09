//! Request authentication.

use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use memex_auth::{accounts, apikeys, keys, oauth};
use memex_core::{Error, Principal, Role, User, Via};

pub const SESSION_COOKIE: &str = "memex_session";
/// Prefix of session tokens handed to non-browser first-party clients.
pub const APP_TOKEN_PREFIX: &str = "mxs_";

/// The authenticated caller of a request.
#[derive(Debug, Clone)]
pub struct Caller {
    pub user: User,
    pub principal: Principal,
    /// Session token, when authenticated by a first-party session.
    pub session: Option<String>,
    /// The API key the request was made with, if any.
    pub key: Option<memex_store::ApiKey>,
}

impl Caller {
    /// Refuses OAuth-delegated callers (account and admin endpoints).
    pub fn first_party(self) -> Result<Caller, ApiError> {
        if self.principal.is_first_party() {
            Ok(self)
        } else {
            Err(ApiError(Error::forbidden()))
        }
    }

    /// Accepts a first-party session, or an API key that holds `scope`.
    /// What the account itself may do is checked by the caller, as for a
    /// session.
    pub fn first_party_or_key(self, scope: &str) -> Result<Caller, ApiError> {
        match &self.key {
            Some(key) if key.scopes.iter().any(|s| s == scope) => Ok(self),
            Some(_) => Err(ApiError(Error::forbidden())),
            None => self.first_party(),
        }
    }

    /// Name of the API key acting, for the audit log.
    pub fn key_name(&self) -> Option<&str> {
        self.key.as_ref().map(|k| k.name.as_str())
    }

    pub fn admin(self) -> Result<Caller, ApiError> {
        let caller = self.first_party()?;
        if caller.user.role == Role::Admin {
            Ok(caller)
        } else {
            Err(ApiError(Error::forbidden()))
        }
    }
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("authorization")?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim().to_string()).filter(|t| !t.is_empty())
}

/// `(scheme, host[:port])` of a URL.
fn origin_of(url: &str) -> Option<(String, String)> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    let authority = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    Some((u.scheme().to_string(), authority.to_ascii_lowercase()))
}

/// Cross-site request forgery guard for cookie-authenticated requests:
/// a state-changing request carrying an `Origin` must come from our own
/// origin. (Cookies are also `SameSite=Lax`.)
///
/// "Our own origin" is the configured public URL, scheme included. A request
/// addressed to another name for the same server (LAN address, localhost) is
/// accepted when its `Origin` matches the `Host` it was sent to — unless that
/// host is the public one reached with the wrong scheme.
pub fn same_origin(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else { return true };
    let Some((scheme, authority)) = origin_of(origin) else { return false };
    let public = origin_of(&state.public_url());
    if let Some((public_scheme, public_authority)) = &public {
        if *public_authority == authority {
            return *public_scheme == scheme;
        }
    }
    headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .map(|host| host.eq_ignore_ascii_case(&authority))
        .unwrap_or(false)
}

/// The guard of [`same_origin`], as strict as the cookie needs it.
///
/// While the instance may be framed by other sites its session cookie is
/// `SameSite=None`: the browser attaches it to requests made from any
/// site, so the cookie attribute no longer stops a forged request and
/// this check is the whole defence. A request must then *show* that it
/// comes from our own pages: `Sec-Fetch-Site`, when the browser sends it,
/// must say `same-origin`, and a request carrying neither that header nor
/// an `Origin` is refused instead of being given the benefit of the doubt.
pub fn csrf_safe(state: &AppState, headers: &HeaderMap) -> bool {
    if !state.integrations.framed() {
        return same_origin(state, headers);
    }
    let site = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    if site.is_some_and(|site| site != "same-origin") {
        return false;
    }
    if site.is_none() && !headers.contains_key("origin") {
        return false;
    }
    same_origin(state, headers)
}

/// Resolves the caller from request headers (blocking: hits the database).
pub fn authenticate(state: &AppState, method: &Method, headers: &HeaderMap) -> Result<Caller, ApiError> {
    let store = &state.svc.store;
    let via = match headers.get("x-memex-client").and_then(|v| v.to_str().ok()) {
        Some("sync") => Via::Sync,
        _ => Via::Web,
    };
    if let Some(token) = bearer(headers) {
        if let Some(session) = token.strip_prefix(APP_TOKEN_PREFIX) {
            if let Some(user) = accounts::session_user(store, session)? {
                let mut principal = accounts::first_party(&user, via);
                principal.keys = keys::session_keys(store, session)?;
                return Ok(Caller { user, principal, session: Some(session.to_string()), key: None });
            }
        } else if token.starts_with(apikeys::KEY_PREFIX) {
            // Off unless the instance turned API keys on: a key made while
            // they were on stops working when they are turned off.
            if state.integrations.api_keys {
                if let Some(k) = apikeys::authenticate(store, &token)? {
                    return Ok(Caller {
                        user: k.user,
                        principal: k.principal,
                        session: None,
                        key: Some(k.key),
                    });
                }
            }
        } else if let Some(d) = oauth::bearer(store, &token)? {
            return Ok(Caller { user: d.user, principal: d.principal, session: None, key: None });
        }
        return Err(ApiError(Error::unauthorized()));
    }
    if let Some(session) = cookie(headers, SESSION_COOKIE) {
        if let Some(user) = accounts::session_user(store, &session)? {
            let safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
            if !safe && !csrf_safe(state, headers) {
                return Err(ApiError(Error::forbidden()));
            }
            let mut principal = accounts::first_party(&user, via);
            principal.keys = keys::session_keys(store, &session)?;
            return Ok(Caller { user, principal, session: Some(session), key: None });
        }
    }
    Err(ApiError(Error::unauthorized()))
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let (state, method, headers) = (state.clone(), parts.method.clone(), parts.headers.clone());
        tokio::task::spawn_blocking(move || authenticate(&state, &method, &headers))
            .await
            .map_err(|e| ApiError(Error::internal(e)))?
    }
}

/// Like [`Caller`], but absent instead of failing when nobody is signed in.
pub struct MaybeCaller(pub Option<Caller>);

impl FromRequestParts<AppState> for MaybeCaller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        match Caller::from_request_parts(parts, state).await {
            Ok(c) => Ok(MaybeCaller(Some(c))),
            Err(ApiError(e)) if e.kind == memex_core::ErrorKind::Unauthorized => Ok(MaybeCaller(None)),
            Err(e) => Err(e),
        }
    }
}

/// `Set-Cookie` value opening (or, with an empty token, closing) a session.
///
/// `SameSite=Lax`, as always, unless the instance lists sites that may
/// frame it (`frame_ancestors`): a frame on another site only receives a
/// `SameSite=None; Secure` cookie. It is then also `Partitioned`: browsers
/// that implement it keep the cookie set inside a frame apart from the
/// one set when the instance is visited directly, so a framing site never
/// rides the session someone opened in their own tab. Over plain HTTP
/// (except on a loopback address, where browsers accept `Secure`) the
/// cookie stays `Lax`, and framed sign-in does not work.
pub fn session_cookie(state: &AppState, headers: &HeaderMap, token: &str) -> String {
    let max_age = if token.is_empty() { 0 } else { accounts::SESSION_TTL };
    let secure = state.is_https(headers);
    let (same_site, tail) = if state.integrations.framed() && (secure || addressed_to_loopback(headers)) {
        ("None", "; Secure; Partitioned")
    } else {
        ("Lax", if secure { "; Secure" } else { "" })
    };
    format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={max_age}{tail}")
}

/// Whether the request was addressed to a loopback name.
fn addressed_to_loopback(headers: &HeaderMap) -> bool {
    let host = headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map(|(name, _)| name).unwrap_or(host),
    };
    name == "localhost" || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Address of the TCP peer, when the server was started with connection info.
pub struct Peer(pub Option<std::net::IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Peer(parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip())))
    }
}
