//! HTTP surface of the Memex server: REST API, OAuth endpoints, real-time
//! events and the embedded web UI.
//!
//! Handlers are thin: they authenticate the caller, then call
//! `memex-service` / `memex-auth`, which enforce the rules.

pub mod admin;
pub mod error;
pub mod extract;
pub mod hooks;
mod hub;
pub mod integrations;
pub mod notifier;
pub mod openapi;
mod routes;
pub mod state;
pub mod webhooks;

pub use integrations::Integrations;
pub use state::{ApiOptions, AppState};

use axum::http::{header, HeaderValue, Method};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};
use tower_http::set_header::SetResponseHeaderLayer;

/// Liveness probe. Also reports the running version.
async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

/// The MCP endpoint, authenticated with OAuth access tokens.
fn mcp(state: &AppState) -> Router {
    let (auth_state, url_state) = (state.clone(), state.clone());
    let config = memex_mcp::McpConfig {
        service: state.svc.clone(),
        authenticate: std::sync::Arc::new(move |token: &str| {
            memex_auth::oauth::bearer(&auth_state.svc.store, token).ok().flatten().map(|d| d.principal)
        }),
        public_url: std::sync::Arc::new(move || url_state.public_url()),
    };
    // `nest_service` (not `nest`) so that both `/mcp` and `/mcp/` reach it.
    Router::new().nest_service("/mcp", memex_mcp::router(config))
}

/// Builds the whole application.
pub fn app(state: AppState) -> Router {
    webhooks::start(&state);
    let transport = state.clone();
    let extra = mcp(&state);
    let api = Router::new()
        .merge(routes::accounts::routes())
        .merge(routes::brains::routes())
        .merge(routes::import::routes())
        .merge(routes::admin::routes())
        .merge(routes::semantic::routes())
        .merge(routes::sync::routes())
        .merge(routes::integrations::routes())
        .merge(routes::oauth::consent_routes())
        .route("/events", get(routes::events::events))
        .route("/openapi.json", get(openapi::json_document))
        .route("/docs", get(openapi::page))
        .fallback(|| async { error::ApiError(memex_core::Error::not_found("endpoint")) });

    // OAuth protocol endpoints are called by other origins (browser-based
    // MCP clients). They never read cookies, so an open CORS policy is safe.
    let open_cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers(Any)
        .expose_headers([header::WWW_AUTHENTICATE, header::HeaderName::from_static("mcp-session-id")]);

    let protocol = routes::oauth::protocol_routes().with_state(state.clone()).merge(extra).layer(open_cors);

    Router::new()
        .route("/health", get(health))
        .nest("/api/v1", api)
        .merge(routes::integrations::pages())
        .fallback(routes::ui::serve)
        .with_state(state)
        .merge(protocol)
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        // Setup, invitation and reset links carry a token in the URL.
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        // `DENY` on everything, except the pages an instance lets the
        // sites of `frame_ancestors` frame.
        .layer(axum::middleware::from_fn(routes::ui::frame_options))
        .layer(axum::middleware::from_fn_with_state(transport, transport_headers))
}

/// Whether `path` is one whose answers depend on who asks: the API, the
/// OAuth endpoints and the MCP endpoint.
fn answers_are_personal(path: &str) -> bool {
    ["/api/v1", "/oauth", "/mcp"]
        .iter()
        .any(|prefix| path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

/// Headers about how a response travels and where it may be kept.
///
/// - `Cache-Control: no-store` on what the API, the OAuth endpoints and
///   the MCP endpoint answer, unless the handler chose its own: none of it
///   belongs in a cache shared between people, whatever a proxy or CDN in
///   front is set up to do with a response that says nothing.
/// - `Strict-Transport-Security` on everything, when the instance is
///   reached over HTTPS (see [`AppState::hsts`]). One year, this host
///   only: other names under the same domain are not this server's to
///   speak for, and preloading is a decision for whoever owns the domain.
async fn transport_headers(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let personal = answers_are_personal(req.uri().path());
    let hsts = state.hsts(req.headers());
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    if personal && !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if hsts {
        headers.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    res
}

#[cfg(test)]
mod tests;
