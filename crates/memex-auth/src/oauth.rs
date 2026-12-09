//! OAuth 2.1 authorization server for MCP clients.
//!
//! Supported, and nothing else:
//! - authorization code grant with PKCE `S256` (public clients only);
//! - refresh tokens with rotation and replay detection;
//! - client registration through Client ID Metadata Documents (preferred)
//!   or Dynamic Client Registration (RFC 7591) as a fallback;
//! - discovery (RFC 8414, RFC 9728), resource indicators (RFC 8707),
//!   revocation (RFC 7009).
//!
//! A consent ("authorization") carries per-folder restrictions chosen by the
//! user; every token issued from it is capped by them.

use crate::crypto::{hash_token, new_token, pkce_challenge};
use memex_core::{new_id, now, KeyHandle, Level, Principal, Restriction, User, Via};
use memex_store::{AuditEntry, OAuthAuthorization, OAuthClient, OAuthCode, Store};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

pub const ACCESS_TTL: i64 = 3600;
pub const REFRESH_TTL: i64 = 30 * 24 * 3600;
pub const CODE_TTL: i64 = 120;
pub const SCOPE_READ: &str = "brain:read";
pub const SCOPE_WRITE: &str = "brain:write";
const MAX_DCR_CLIENTS: i64 = 2000;
const CIMD_CACHE_TTL: i64 = 3600;
const CIMD_MAX_BYTES: usize = 64 * 1024;

/// An error in the shape mandated by RFC 6749 §5.2.
#[derive(Debug, Clone)]
pub struct OAuthError {
    pub error: &'static str,
    pub description: String,
    pub status: u16,
}

impl OAuthError {
    pub fn new(error: &'static str, description: impl Into<String>) -> Self {
        OAuthError { error, description: description.into(), status: 400 }
    }
    fn server(e: impl std::fmt::Display) -> Self {
        // Details (SQL, I/O) go to the log, never to the client.
        tracing::error!("oauth server error: {e}");
        OAuthError { error: "server_error", description: "internal server error".into(), status: 500 }
    }
    pub fn to_json(&self) -> Value {
        json!({ "error": self.error, "error_description": self.description })
    }
}

impl From<memex_core::Error> for OAuthError {
    fn from(e: memex_core::Error) -> Self {
        OAuthError::server(e)
    }
}

fn trim_url(u: &str) -> &str {
    u.trim_end_matches('/')
}

/// RFC 8414 metadata. `issuer` is the public base URL of the instance.
pub fn authorization_server_metadata(issuer: &str) -> Value {
    let i = trim_url(issuer);
    json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/oauth/authorize"),
        "token_endpoint": format!("{i}/oauth/token"),
        "registration_endpoint": format!("{i}/oauth/register"),
        "revocation_endpoint": format!("{i}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [SCOPE_READ, SCOPE_WRITE],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
        "service_documentation": memex_core::REPOSITORY_URL,
    })
}

/// RFC 9728 metadata for the MCP endpoint.
pub fn protected_resource_metadata(issuer: &str) -> Value {
    let i = trim_url(issuer);
    json!({
        "resource": format!("{i}/mcp"),
        "authorization_servers": [i],
        "scopes_supported": [SCOPE_READ, SCOPE_WRITE],
        "bearer_methods_supported": ["header"],
        "resource_name": "Memex",
    })
}

/// Keeps known scopes only; an empty request means "everything".
pub fn normalize_scope(requested: Option<&str>) -> String {
    let mut read = false;
    let mut write = false;
    for s in requested.unwrap_or("").split_whitespace() {
        match s {
            SCOPE_READ => read = true,
            SCOPE_WRITE => write = true,
            _ => {}
        }
    }
    if !read && !write {
        return format!("{SCOPE_READ} {SCOPE_WRITE}");
    }
    if write {
        format!("{SCOPE_READ} {SCOPE_WRITE}")
    } else {
        SCOPE_READ.to_string()
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Is this an acceptable redirect URI to *register*?
///
/// `https` anywhere, `http` on loopback only, or a private-use scheme of a
/// native app (`cursor://…`). Never a fragment, never a script-ish scheme.
pub fn redirect_uri_is_acceptable(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else { return false };
    if url.fragment().is_some() || uri.len() > 2000 {
        return false;
    }
    match url.scheme() {
        "https" => url.host().is_some(),
        "http" => is_loopback_host(&url),
        "javascript" | "data" | "file" | "vbscript" | "about" | "blob" | "ws" | "wss" | "ftp" => false,
        _ => true,
    }
}

/// Does `uri` match one of the client's registered redirect URIs?
/// Exact match, except that the port of a loopback `http` URI is free (RFC 8252 §7.3).
pub fn redirect_uri_matches(client: &OAuthClient, uri: &str) -> bool {
    if client.redirect_uris.iter().any(|r| r == uri) {
        return true;
    }
    let Ok(got) = Url::parse(uri) else { return false };
    if got.scheme() != "http" || !is_loopback_host(&got) {
        return false;
    }
    client.redirect_uris.iter().any(|r| match Url::parse(r) {
        Ok(reg) => {
            reg.scheme() == "http"
                && is_loopback_host(&reg)
                && reg.host_str() == got.host_str()
                && reg.path() == got.path()
                && reg.query() == got.query()
        }
        Err(_) => false,
    })
}

fn client_name(meta: &Value, fallback: &str) -> String {
    let name: String = meta
        .get("client_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        fallback.to_string()
    } else {
        name.to_string()
    }
}

fn redirect_uris_of(meta: &Value) -> Result<Vec<String>, OAuthError> {
    let uris: Vec<String> = meta
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if uris.is_empty() || uris.len() > 20 {
        return Err(OAuthError::new("invalid_redirect_uri", "redirect_uris must contain 1 to 20 entries"));
    }
    if let Some(bad) = uris.iter().find(|u| !redirect_uri_is_acceptable(u)) {
        return Err(OAuthError::new("invalid_redirect_uri", format!("redirect URI not allowed: {bad}")));
    }
    Ok(uris)
}

/// Dynamic Client Registration (RFC 7591). Returns the registration response.
pub fn register_client(store: &Store, body: &Value) -> Result<Value, OAuthError> {
    let redirect_uris = redirect_uris_of(body)?;
    if let Some(types) = body.get("grant_types").and_then(Value::as_array) {
        if !types.iter().any(|t| t == "authorization_code") {
            return Err(OAuthError::new("invalid_client_metadata", "authorization_code grant is required"));
        }
    }
    store.purge_unused_oauth_clients(now() - 24 * 3600)?;
    if store.count_oauth_clients("dcr")? >= MAX_DCR_CLIENTS {
        // Registration is unauthenticated: when the table fills up, evict
        // clients nobody ever authorized rather than locking new ones out.
        store.purge_unused_oauth_clients(now() - 600)?;
    }
    if store.count_oauth_clients("dcr")? >= MAX_DCR_CLIENTS {
        return Err(OAuthError {
            error: "temporarily_unavailable",
            description: "too many registered clients".into(),
            status: 429,
        });
    }
    let client = OAuthClient {
        client_id: format!("mcp_{}", new_id()),
        kind: "dcr".into(),
        name: client_name(body, "MCP client"),
        redirect_uris,
        created_at: now(),
        fetched_at: 0,
    };
    store.upsert_oauth_client(&client)?;
    Ok(json!({
        "client_id": client.client_id,
        "client_id_issued_at": client.created_at,
        "client_name": client.name,
        "redirect_uris": client.redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    }))
}

/// A client id is a metadata document URL when it is an `https` URL with a path.
pub fn is_metadata_document_id(client_id: &str) -> bool {
    match Url::parse(client_id) {
        Ok(u) => {
            u.scheme() == "https"
                && u.host().is_some()
                && u.path() != "/"
                && !u.path().is_empty()
                && u.fragment().is_none()
                && u.username().is_empty()
                && u.password().is_none()
        }
        Err(_) => false,
    }
}

/// Whether an address is on the public Internet: not loopback, private,
/// link-local (cloud metadata services live there), carrier-grade NAT,
/// multicast, or an IPv6 form that embeds an IPv4 address.
pub fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT 100.64/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking 198.18/15
                || o[0] >= 224)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ip_is_public(IpAddr::V4(v4));
            }
            let s = v6.segments();
            // Addresses that embed or tunnel an IPv4 address are refused
            // outright rather than decoded: NAT64, 6to4, Teredo, v4-compatible.
            let embeds_v4 = (s[0] == 0x64 && s[1] == 0xff9b)
                || s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] == 0)
                || s[..6].iter().all(|x| *x == 0);
            !(embeds_v4
                || (s[0] & 0xffc0) == 0xfec0 // site local (deprecated)
                || v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] & 0xff00) == 0xff00) // multicast
        }
    }
}

/// Options for fetching client metadata documents.
#[derive(Debug, Clone, Copy, Default)]
pub struct FetchPolicy {
    /// Allow private/loopback addresses and plain `http`. **Tests only.**
    pub allow_private: bool,
}

/// Fetches and validates a Client ID Metadata Document.
///
/// Guards against SSRF: `https` only, the host must resolve to public
/// addresses only, the connection is pinned to the address that was checked,
/// redirects are refused, and the body is size- and time-limited.
pub async fn fetch_client_metadata(client_id: &str, policy: FetchPolicy) -> Result<OAuthClient, OAuthError> {
    let bad = |d: &str| OAuthError::new("invalid_client", d.to_string());
    let url = Url::parse(client_id).map_err(|_| bad("client_id is not a URL"))?;
    if !policy.allow_private && !is_metadata_document_id(client_id) {
        return Err(bad("client_id is not a valid metadata document URL"));
    }
    let host = url.host_str().ok_or_else(|| bad("client_id has no host"))?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| bad("client metadata document cannot be fetched"))?
        .collect();
    if addrs.is_empty() || (!policy.allow_private && addrs.iter().any(|a| !ip_is_public(a.ip()))) {
        return Err(bad("client metadata document cannot be fetched"));
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .resolve(&host, addrs[0])
        // Never route this through an ambient proxy: the address was pinned on purpose.
        .no_proxy()
        .user_agent("memex-oauth")
        .build()
        .map_err(OAuthError::server)?;
    let mut res = http
        .get(url.clone())
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| bad("client metadata document cannot be fetched"))?;
    if !res.status().is_success() {
        return Err(bad("client metadata document cannot be fetched"));
    }
    let mut body = Vec::new();
    while let Some(chunk) =
        res.chunk().await.map_err(|_| bad("client metadata document cannot be fetched"))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > CIMD_MAX_BYTES {
            return Err(bad("client metadata document cannot be fetched"));
        }
    }
    let meta: Value =
        serde_json::from_slice(&body).map_err(|_| bad("client metadata document cannot be fetched"))?;
    if meta.get("client_id").and_then(Value::as_str) != Some(client_id) {
        return Err(bad("client metadata document does not match the client_id"));
    }
    let redirect_uris = redirect_uris_of(&meta).map_err(|e| bad(&e.description))?;
    Ok(OAuthClient {
        client_id: client_id.to_string(),
        kind: "cimd".into(),
        name: client_name(&meta, &host),
        redirect_uris,
        created_at: now(),
        fetched_at: now(),
    })
}

/// Finds a client by id: a registered one, or a metadata document (cached).
pub async fn resolve_client(
    store: &Store,
    client_id: &str,
    policy: FetchPolicy,
) -> Result<OAuthClient, OAuthError> {
    let known = store.get_oauth_client(client_id)?;
    match known {
        Some(c) if c.kind == "dcr" => Ok(c),
        Some(c) if now() - c.fetched_at < CIMD_CACHE_TTL => Ok(c),
        stale => {
            let looks_like_document = is_metadata_document_id(client_id)
                || (policy.allow_private && client_id.starts_with("http://"));
            if !looks_like_document {
                return Err(OAuthError::new("invalid_client", "unknown client"));
            }
            match fetch_client_metadata(client_id, policy).await {
                Ok(mut fresh) => {
                    if let Some(old) = &stale {
                        fresh.created_at = old.created_at;
                    }
                    store.upsert_oauth_client(&fresh)?;
                    Ok(fresh)
                }
                // Keep working from the cache if the document is briefly unavailable.
                Err(e) => stale.ok_or(e),
            }
        }
    }
}

/// Raw query parameters of the authorization endpoint.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub state: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

/// A validated authorization request, ready to be shown on the consent screen.
#[derive(Debug, Clone)]
pub struct AuthorizeRequest {
    pub client: OAuthClient,
    pub redirect_uri: String,
    pub challenge: String,
    pub state: Option<String>,
    pub scope: String,
    pub resource: Option<String>,
    pub issuer: String,
}

/// Why an authorization request was rejected.
#[derive(Debug)]
pub enum AuthorizeError {
    /// The client or redirect URI cannot be trusted: show an error page,
    /// never redirect.
    Page(OAuthError),
    /// Redirect back to the client with an error (the full URL).
    Redirect(String),
}

fn resource_is_ours(resource: &str, issuer: &str) -> bool {
    let (r, i) = (trim_url(resource), trim_url(issuer));
    r == i || r == format!("{i}/mcp")
}

fn redirect_with(redirect_uri: &str, params: &[(&str, &str)]) -> String {
    match Url::parse(redirect_uri) {
        Ok(mut url) => {
            {
                let mut q = url.query_pairs_mut();
                for (k, v) in params {
                    q.append_pair(k, v);
                }
            }
            url.to_string()
        }
        Err(_) => redirect_uri.to_string(),
    }
}

pub async fn validate_authorize(
    store: &Store,
    params: &AuthorizeParams,
    issuer: &str,
    policy: FetchPolicy,
) -> Result<AuthorizeRequest, AuthorizeError> {
    let page = |d: &str| AuthorizeError::Page(OAuthError::new("invalid_request", d.to_string()));
    let client_id = params.client_id.as_deref().ok_or_else(|| page("client_id is missing"))?;
    let client = resolve_client(store, client_id, policy).await.map_err(AuthorizeError::Page)?;
    let redirect_uri = match params.redirect_uri.as_deref() {
        Some(u) => u.to_string(),
        None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
        None => return Err(page("redirect_uri is missing")),
    };
    if !redirect_uri_matches(&client, &redirect_uri) {
        return Err(page("redirect_uri is not registered for this client"));
    }
    // From here on, errors go back to the client.
    let state = params.state.clone();
    let back = |error: &str, description: &str| {
        let mut p = vec![("error", error), ("error_description", description), ("iss", trim_url(issuer))];
        if let Some(s) = state.as_deref() {
            p.push(("state", s));
        }
        AuthorizeError::Redirect(redirect_with(&redirect_uri, &p))
    };
    if params.response_type.as_deref() != Some("code") {
        return Err(back("unsupported_response_type", "only response_type=code is supported"));
    }
    let challenge = match params.code_challenge.as_deref() {
        Some(c) if (43..=128).contains(&c.len()) => c.to_string(),
        _ => return Err(back("invalid_request", "a PKCE code_challenge is required")),
    };
    if params.code_challenge_method.as_deref() != Some("S256") {
        return Err(back("invalid_request", "code_challenge_method must be S256"));
    }
    if let Some(r) = params.resource.as_deref() {
        if !resource_is_ours(r, issuer) {
            return Err(back("invalid_target", "unknown resource"));
        }
    }
    Ok(AuthorizeRequest {
        client,
        redirect_uri,
        challenge,
        state,
        scope: normalize_scope(params.scope.as_deref()),
        resource: params.resource.clone(),
        issuer: trim_url(issuer).to_string(),
    })
}

/// Records the user's consent and returns the URL to redirect to (with the code).
///
/// `restrictions` is the list of folders the user ticked. The caller must
/// have dropped entries the user cannot read; levels above the user's own
/// are harmless because the effective right is always the minimum of both.
///
/// `create_brains` lets the client create brains of its own; it is ignored
/// for a read-only scope, and the user's own right to create brains is
/// checked again each time the client uses it.
pub fn approve(
    store: &Store,
    user: &User,
    req: &AuthorizeRequest,
    restrictions: Vec<Restriction>,
    create_brains: bool,
) -> Result<String, OAuthError> {
    approve_with_keys(store, user, req, restrictions, create_brains, None)
}

/// Like [`approve`]. `keys` holds the keys of the encrypted brains the
/// consent covers: they travel with the code, then with each token,
/// encrypted under it, and are never stored in a form the server can read
/// on its own.
pub fn approve_with_keys(
    store: &Store,
    user: &User,
    req: &AuthorizeRequest,
    restrictions: Vec<Restriction>,
    create_brains: bool,
    keys: Option<&KeyHandle>,
) -> Result<String, OAuthError> {
    let restrictions: Vec<Restriction> = restrictions
        .into_iter()
        .filter(|r| r.level >= Level::Read)
        .map(|r| Restriction { level: r.level.min(Level::Editor), ..r })
        .collect();
    let authorization = OAuthAuthorization {
        id: new_id(),
        user_id: user.id.clone(),
        client_id: req.client.client_id.clone(),
        client_name: req.client.name.clone(),
        scope: req.scope.clone(),
        created_at: now(),
        last_used: 0,
        revoked: false,
        create_brains: create_brains && req.scope.split_whitespace().any(|s| s == SCOPE_WRITE),
        restrictions,
    };
    store.create_oauth_authorization(&authorization)?;
    let code = new_token();
    store.create_oauth_code(
        &hash_token(&code),
        &OAuthCode {
            authorization_id: authorization.id.clone(),
            client_id: req.client.client_id.clone(),
            redirect_uri: req.redirect_uri.clone(),
            challenge: req.challenge.clone(),
            resource: req.resource.clone(),
            expires_at: now() + CODE_TTL,
        },
    )?;
    if let Some(keys) = keys {
        store.set_oauth_code_handle(&hash_token(&code), Some(&keys.wrap_for_token(code.as_bytes())))?;
    }
    let _ = store.audit(&AuditEntry {
        user_id: Some(user.id.clone()),
        actor: user.name.clone(),
        client: Some(req.client.name.clone()),
        action: "oauth.authorized".into(),
        target: req.client.client_id.clone(),
        detail: req.scope.clone(),
        ..Default::default()
    });
    let mut params = vec![("code", code.as_str()), ("iss", req.issuer.as_str())];
    if let Some(s) = req.state.as_deref() {
        params.push(("state", s));
    }
    Ok(redirect_with(&req.redirect_uri, &params))
}

/// URL to redirect to when the user refuses.
pub fn deny(req: &AuthorizeRequest) -> String {
    let mut params = vec![("error", "access_denied"), ("iss", req.issuer.as_str())];
    if let Some(s) = req.state.as_deref() {
        params.push(("state", s));
    }
    redirect_with(&req.redirect_uri, &params)
}

/// Form parameters of the token endpoint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TokenForm {
    pub grant_type: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub client_id: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    pub resource: Option<String>,
}

fn issue(
    store: &Store,
    authorization: &OAuthAuthorization,
    keys: Option<KeyHandle>,
) -> Result<Value, OAuthError> {
    let (access, refresh) = (new_token(), new_token());
    store.create_oauth_token(
        &new_id(),
        &authorization.id,
        &hash_token(&access),
        &hash_token(&refresh),
        now() + ACCESS_TTL,
        now() + REFRESH_TTL,
    )?;
    if let Some(keys) = keys {
        store.set_oauth_token_handles(
            &hash_token(&access),
            &keys.wrap_for_token(access.as_bytes()),
            &keys.wrap_for_token(refresh.as_bytes()),
        )?;
    }
    Ok(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL,
        "refresh_token": refresh,
        "scope": authorization.scope,
    }))
}

/// The token endpoint.
pub fn token(store: &Store, form: &TokenForm, issuer: &str) -> Result<Value, OAuthError> {
    let grant = |d: &str| OAuthError::new("invalid_grant", d.to_string());
    if let Some(r) = form.resource.as_deref() {
        if !resource_is_ours(r, issuer) {
            return Err(OAuthError::new("invalid_target", "unknown resource"));
        }
    }
    match form.grant_type.as_deref() {
        Some("authorization_code") => {
            let code =
                form.code.as_deref().ok_or_else(|| OAuthError::new("invalid_request", "code is missing"))?;
            let verifier = form
                .code_verifier
                .as_deref()
                .ok_or_else(|| OAuthError::new("invalid_request", "code_verifier is missing"))?;
            let client_id = form
                .client_id
                .as_deref()
                .ok_or_else(|| OAuthError::new("invalid_request", "client_id is missing"))?;
            let carried = store.oauth_code_handle(&hash_token(code))?;
            let stored =
                store.take_oauth_code(&hash_token(code))?.ok_or_else(|| grant("invalid or expired code"))?;
            store.set_oauth_code_handle(&hash_token(code), None)?;
            let revoke = |why: &str| {
                let _ = store.revoke_oauth_authorization(&stored.authorization_id);
                grant(why)
            };
            if stored.client_id != client_id {
                return Err(revoke("code was issued to another client"));
            }
            if let Some(uri) = form.redirect_uri.as_deref() {
                if uri != stored.redirect_uri {
                    return Err(revoke("redirect_uri does not match"));
                }
            }
            if !crate::crypto::constant_time_eq(&pkce_challenge(verifier), &stored.challenge) {
                return Err(revoke("PKCE verification failed"));
            }
            if let (Some(asked), Some(bound)) = (form.resource.as_deref(), stored.resource.as_deref()) {
                if trim_url(asked) != trim_url(bound) {
                    return Err(OAuthError::new(
                        "invalid_target",
                        "resource does not match the authorization request",
                    ));
                }
            }
            let authorization = store
                .get_oauth_authorization(&stored.authorization_id)?
                .filter(|a| !a.revoked)
                .ok_or_else(|| grant("authorization was revoked"))?;
            issue(store, &authorization, carried_keys(code, carried))
        }
        Some("refresh_token") => {
            let refresh = form
                .refresh_token
                .as_deref()
                .ok_or_else(|| OAuthError::new("invalid_request", "refresh_token is missing"))?;
            let carried = store.oauth_refresh_handle(&hash_token(refresh))?;
            let tok = store
                .get_oauth_token_by_refresh(&hash_token(refresh))?
                .ok_or_else(|| grant("invalid refresh token"))?;
            let authorization = store
                .get_oauth_authorization(&tok.authorization_id)?
                .filter(|a| !a.revoked)
                .ok_or_else(|| grant("authorization was revoked"))?;
            if let Some(client_id) = form.client_id.as_deref() {
                if client_id != authorization.client_id {
                    return Err(grant("refresh token was issued to another client"));
                }
            }
            if tok.refresh_expires <= now() {
                return Err(grant("refresh token expired"));
            }
            // Rotation: a refresh token works once. Seeing it twice means it
            // leaked, so the whole authorization is revoked.
            if !store.consume_oauth_refresh(&tok.id)? {
                store.revoke_oauth_authorization(&authorization.id)?;
                return Err(grant("refresh token was already used"));
            }
            let user_ok = store.get_user(&authorization.user_id)?.map(|u| !u.disabled).unwrap_or(false);
            if !user_ok {
                store.revoke_oauth_authorization(&authorization.id)?;
                return Err(grant("account is disabled"));
            }
            issue(store, &authorization, carried_keys(refresh, carried))
        }
        _ => Err(OAuthError::new("unsupported_grant_type", "use authorization_code or refresh_token")),
    }
}

/// The keys a code or a token carries, opened with the code or token.
fn carried_keys(token: &str, wrapped: Option<Vec<u8>>) -> Option<KeyHandle> {
    KeyHandle::unwrap_with_token(token.as_bytes(), &wrapped?).ok()
}

/// Revocation endpoint (RFC 7009). Revoking either token ends the whole
/// authorization. Unknown tokens are silently ignored, as the RFC requires.
pub fn revoke(store: &Store, token: &str) -> Result<(), OAuthError> {
    let hash = hash_token(token);
    let found = match store.get_oauth_token_by_access(&hash)? {
        Some(t) => Some(t),
        None => store.get_oauth_token_by_refresh(&hash)?,
    };
    if let Some(t) = found {
        store.revoke_oauth_authorization(&t.authorization_id)?;
    }
    Ok(())
}

/// A caller authenticated with a bearer token.
#[derive(Debug, Clone)]
pub struct Delegated {
    pub user: User,
    pub principal: Principal,
    pub authorization_id: String,
}

/// Resolves an access token. `None` when it is unknown, expired or revoked.
pub fn bearer(store: &Store, access_token: &str) -> memex_core::Result<Option<Delegated>> {
    let Some(tok) = store.get_oauth_token_by_access(&hash_token(access_token))? else { return Ok(None) };
    if tok.access_expires <= now() {
        return Ok(None);
    }
    let Some(authorization) = store.get_oauth_authorization(&tok.authorization_id)?.filter(|a| !a.revoked)
    else {
        return Ok(None);
    };
    let Some(user) = store.get_user(&authorization.user_id)?.filter(|u| !u.disabled) else { return Ok(None) };
    store.touch_oauth_authorization(&authorization.id)?;
    let keys = carried_keys(access_token, store.oauth_access_handle(&hash_token(access_token))?);
    let principal = Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: user.role,
        via: Via::Mcp,
        client: Some(authorization.client_name.clone()),
        can_write: authorization.scope.split_whitespace().any(|s| s == SCOPE_WRITE),
        keys,
        restrictions: Some(authorization.restrictions),
        authorization: Some(authorization.id.clone()),
    };
    Ok(Some(Delegated { user, principal, authorization_id: authorization.id }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts;
    use memex_core::Role;

    const ISSUER: &str = "https://brain.example.test";
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";

    fn setup() -> (Store, User, String) {
        let store = Store::memory().unwrap();
        let user =
            accounts::create_user(&store, "u@x.io", "U", "a-long-password", Role::Member, "en").unwrap();
        let reg =
            register_client(&store, &json!({"client_name": "Claude", "redirect_uris": [CALLBACK]})).unwrap();
        let client_id = reg["client_id"].as_str().unwrap().to_string();
        (store, user, client_id)
    }

    fn params(client_id: &str) -> AuthorizeParams {
        AuthorizeParams {
            response_type: Some("code".into()),
            client_id: Some(client_id.into()),
            redirect_uri: Some(CALLBACK.into()),
            code_challenge: Some(pkce_challenge(VERIFIER)),
            code_challenge_method: Some("S256".into()),
            state: Some("st".into()),
            scope: None,
            resource: Some(format!("{ISSUER}/mcp")),
        }
    }

    async fn authorize(
        store: &Store,
        user: &User,
        client_id: &str,
        restrictions: Vec<Restriction>,
    ) -> String {
        let req =
            validate_authorize(store, &params(client_id), ISSUER, FetchPolicy::default()).await.unwrap();
        let redirect = approve(store, user, &req, restrictions, false).unwrap();
        let url = Url::parse(&redirect).unwrap();
        assert!(redirect.starts_with(CALLBACK));
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["state"], "st");
        assert_eq!(q["iss"], ISSUER);
        q["code"].clone()
    }

    fn code_form(client_id: &str, code: &str) -> TokenForm {
        TokenForm {
            grant_type: Some("authorization_code".into()),
            code: Some(code.into()),
            redirect_uri: Some(CALLBACK.into()),
            client_id: Some(client_id.into()),
            code_verifier: Some(VERIFIER.into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn full_flow_with_refresh_rotation() {
        let (store, user, client_id) = setup();
        let restrictions =
            vec![Restriction { brain_id: "b".into(), path: "Clients".into(), level: Level::Owner }];
        let code = authorize(&store, &user, &client_id, restrictions).await;
        let res = token(&store, &code_form(&client_id, &code), ISSUER).unwrap();
        let access = res["access_token"].as_str().unwrap().to_string();
        let refresh = res["refresh_token"].as_str().unwrap().to_string();
        assert_eq!(res["token_type"], "Bearer");

        let who = bearer(&store, &access).unwrap().unwrap();
        assert_eq!(who.user.id, user.id);
        assert_eq!(who.principal.client.as_deref(), Some("Claude"));
        assert!(who.principal.can_write);
        // Owner was asked for, editor is the most a client can hold.
        assert_eq!(who.principal.restrictions.unwrap()[0].level, Level::Editor);

        // Refresh rotates both tokens.
        let form = TokenForm {
            grant_type: Some("refresh_token".into()),
            refresh_token: Some(refresh.clone()),
            client_id: Some(client_id.clone()),
            ..Default::default()
        };
        let res2 = token(&store, &form, ISSUER).unwrap();
        let access2 = res2["access_token"].as_str().unwrap().to_string();
        assert!(bearer(&store, &access).unwrap().is_none(), "old access token must die on refresh");
        assert!(bearer(&store, &access2).unwrap().is_some());

        // Replaying the old refresh token revokes everything.
        assert_eq!(token(&store, &form, ISSUER).unwrap_err().error, "invalid_grant");
        assert!(bearer(&store, &access2).unwrap().is_none());
    }

    #[tokio::test]
    async fn code_is_single_use_and_bound() {
        let (store, user, client_id) = setup();

        // Wrong verifier.
        let code = authorize(&store, &user, &client_id, vec![]).await;
        let mut form = code_form(&client_id, &code);
        form.code_verifier = Some("x".repeat(43));
        assert_eq!(token(&store, &form, ISSUER).unwrap_err().error, "invalid_grant");
        // The code is burnt even with the right verifier afterwards.
        assert!(token(&store, &code_form(&client_id, &code), ISSUER).is_err());

        // Wrong client.
        let code = authorize(&store, &user, &client_id, vec![]).await;
        assert!(token(&store, &code_form("other", &code), ISSUER).is_err());

        // Wrong redirect URI.
        let code = authorize(&store, &user, &client_id, vec![]).await;
        let mut form = code_form(&client_id, &code);
        form.redirect_uri = Some("https://evil.test/cb".into());
        assert!(token(&store, &form, ISSUER).is_err());

        // Replay revokes the tokens obtained with the first use.
        let code = authorize(&store, &user, &client_id, vec![]).await;
        let res = token(&store, &code_form(&client_id, &code), ISSUER).unwrap();
        assert!(token(&store, &code_form(&client_id, &code), ISSUER).is_err());
        assert!(bearer(&store, res["access_token"].as_str().unwrap()).unwrap().is_none());
    }

    #[tokio::test]
    async fn authorize_validation() {
        let (store, _user, client_id) = setup();
        let check = |p: AuthorizeParams| {
            let store = &store;
            async move { validate_authorize(store, &p, ISSUER, FetchPolicy::default()).await }
        };
        // Unknown client and unregistered redirect: never redirect.
        let mut p = params("nope");
        assert!(matches!(check(p).await, Err(AuthorizeError::Page(_))));
        p = params(&client_id);
        p.redirect_uri = Some("https://evil.test/cb".into());
        assert!(matches!(check(p).await, Err(AuthorizeError::Page(_))));
        // Protocol errors go back to the client.
        p = params(&client_id);
        p.code_challenge = None;
        assert!(
            matches!(check(p).await, Err(AuthorizeError::Redirect(u)) if u.contains("error=invalid_request") && u.contains("state=st"))
        );
        p = params(&client_id);
        p.code_challenge_method = Some("plain".into());
        assert!(matches!(check(p).await, Err(AuthorizeError::Redirect(_))));
        p = params(&client_id);
        p.response_type = Some("token".into());
        assert!(
            matches!(check(p).await, Err(AuthorizeError::Redirect(u)) if u.contains("unsupported_response_type"))
        );
        p = params(&client_id);
        p.resource = Some("https://other.test/mcp".into());
        assert!(matches!(check(p).await, Err(AuthorizeError::Redirect(u)) if u.contains("invalid_target")));
        // Read-only scope.
        p = params(&client_id);
        p.scope = Some("brain:read openid".into());
        assert_eq!(check(p).await.unwrap().scope, "brain:read");
    }

    #[tokio::test]
    async fn read_only_scope_and_revocation() {
        let (store, user, client_id) = setup();
        let mut p = params(&client_id);
        p.scope = Some(SCOPE_READ.into());
        let req = validate_authorize(&store, &p, ISSUER, FetchPolicy::default()).await.unwrap();
        // Asking to create brains is pointless without write access.
        let redirect = approve(&store, &user, &req, vec![], true).unwrap();
        let code =
            Url::parse(&redirect).unwrap().query_pairs().find(|(k, _)| k == "code").unwrap().1.to_string();
        let res = token(&store, &code_form(&client_id, &code), ISSUER).unwrap();
        let access = res["access_token"].as_str().unwrap();
        assert!(store.list_oauth_authorizations(&user.id).unwrap().iter().all(|a| !a.create_brains));
        assert!(!bearer(&store, access).unwrap().unwrap().principal.can_write);
        revoke(&store, res["refresh_token"].as_str().unwrap()).unwrap();
        assert!(bearer(&store, access).unwrap().is_none());
        revoke(&store, "unknown").unwrap();
    }

    #[test]
    fn redirect_uri_rules() {
        for ok in [
            "https://claude.ai/cb",
            "http://localhost:1234/cb",
            "http://127.0.0.1/cb",
            "cursor://anysphere.cursor/oauth",
        ] {
            assert!(redirect_uri_is_acceptable(ok), "{ok}");
        }
        for bad in [
            "http://example.com/cb",
            "javascript:alert(1)",
            "data:text/html,x",
            "https://a.test/cb#frag",
            "not a url",
            "file:///etc/passwd",
        ] {
            assert!(!redirect_uri_is_acceptable(bad), "{bad}");
        }
        let client = OAuthClient {
            client_id: "c".into(),
            kind: "dcr".into(),
            name: "c".into(),
            redirect_uris: vec!["http://localhost/callback".into(), "https://a.test/cb".into()],
            created_at: 0,
            fetched_at: 0,
        };
        assert!(redirect_uri_matches(&client, "http://localhost:53124/callback"));
        assert!(!redirect_uri_matches(&client, "http://localhost:53124/other"));
        assert!(!redirect_uri_matches(&client, "https://a.test:8443/cb"));
        assert!(!redirect_uri_matches(&client, "https://a.test/cb?x=1"));
    }

    #[test]
    fn dcr_rejects_bad_metadata() {
        let store = Store::memory().unwrap();
        assert!(register_client(&store, &json!({})).is_err());
        assert!(register_client(&store, &json!({"redirect_uris": ["http://evil.test/cb"]})).is_err());
        assert!(register_client(&store, &json!({"redirect_uris": [CALLBACK], "grant_types": ["implicit"]}))
            .is_err());
        let ok = register_client(&store, &json!({"redirect_uris": [CALLBACK]})).unwrap();
        assert_eq!(ok["token_endpoint_auth_method"], "none");
        assert_eq!(ok["client_name"], "MCP client");
    }

    #[test]
    fn metadata_document_ids_and_ssrf_guard() {
        assert!(is_metadata_document_id("https://claude.ai/oauth/client.json"));
        assert!(!is_metadata_document_id("https://claude.ai/"));
        assert!(!is_metadata_document_id("http://claude.ai/client.json"));
        assert!(!is_metadata_document_id("mcp_123"));
        assert!(!is_metadata_document_id("https://user:pw@a.test/c.json"));
        for private in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "0.0.0.0",
        ] {
            assert!(!ip_is_public(private.parse().unwrap()), "{private}");
        }
        assert!(ip_is_public("1.1.1.1".parse().unwrap()));
        assert!(ip_is_public("2606:4700::1111".parse().unwrap()));
    }

    #[tokio::test]
    async fn metadata_document_fetch_is_refused_for_private_hosts() {
        let err =
            fetch_client_metadata("https://localhost/client.json", FetchPolicy::default()).await.unwrap_err();
        assert_eq!(err.error, "invalid_client");
    }

    #[test]
    fn discovery_documents() {
        let m = authorization_server_metadata("https://brain.example.test/");
        assert_eq!(m["issuer"], ISSUER);
        assert_eq!(m["code_challenge_methods_supported"], json!(["S256"]));
        let r = protected_resource_metadata(ISSUER);
        assert_eq!(r["resource"], "https://brain.example.test/mcp");
        assert_eq!(r["authorization_servers"], json!([ISSUER]));
    }
}
