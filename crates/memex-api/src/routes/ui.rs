//! The embedded web UI (a single-page app) and its static assets.

use crate::integrations::Integrations;
use crate::state::AppState;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "$CARGO_MANIFEST_DIR/../memex-ui/dist"]
struct Assets;

/// Policy for our own pages: only our own scripts (plus WebAssembly), no
/// third-party requests. Who may frame the page is added per response
/// (see [`frame_ancestors_directive`]).
const CSP: &str =
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
                   img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:; \
                   connect-src 'self' ws: wss:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
                   form-action 'self'; ";

/// The only client-side routes another site may show in a frame, by first
/// path segment (the empty one is the root): notes, the graph, search and
/// the sign-in form. Everything else is where a click gives something
/// away (the consent screen of an AI client, API keys, account deletion,
/// the administration, setting a password) and is never framed, whatever
/// `frame_ancestors` says.
const FRAMABLE_ROUTES: &[&str] = &["", "b", "graph", "search", "login"];

/// Marks a response as one that the sites of `frame_ancestors` may frame:
/// it then goes out without `X-Frame-Options`, which can only say "nobody"
/// or "same origin" and would contradict the policy.
#[derive(Clone, Copy)]
pub struct Framable;

pub fn mark_framable(integrations: &Integrations, res: &mut Response) {
    if integrations.framed() {
        res.extensions_mut().insert(Framable);
    }
}

/// The `frame-ancestors` directive of a page that may be framed: the
/// configured origins, or nobody when there are none.
pub fn frame_ancestors_directive(integrations: &Integrations) -> String {
    if integrations.framed() {
        format!("frame-ancestors {}", integrations.frame_ancestors.join(" "))
    } else {
        "frame-ancestors 'none'".to_string()
    }
}

/// Adds `X-Frame-Options: DENY` to every response that is not marked
/// [`Framable`].
pub async fn frame_options(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut res = next.run(req).await;
    let framable = res.extensions_mut().remove::<Framable>().is_some();
    if !framable && !res.headers().contains_key(header::X_FRAME_OPTIONS) {
        res.headers_mut().insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    res
}

/// First path segment of the client-side routes of the web UI.
const APP_ROUTES: &[&str] = &[
    "b",
    "login",
    "signup",
    "verify-email",
    "setup",
    "invite",
    "reset-password",
    "oauth",
    "settings",
    "admin",
    "graph",
    "search",
];

fn asset(path: &str, cache: &'static str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut res = file.data.into_owned().into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref()).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    Some(res)
}

/// The app shell, for the client-side route `path`.
fn shell(integrations: &Integrations, path: &str) -> Option<Response> {
    let mut res = asset("index.html", "no-cache")?;
    let first = path.split('/').next().unwrap_or("");
    let framable = integrations.framed() && FRAMABLE_ROUTES.contains(&first);
    let ancestors =
        if framable { frame_ancestors_directive(integrations) } else { "frame-ancestors 'none'".to_string() };
    if let Ok(csp) = HeaderValue::from_str(&format!("{CSP}{ancestors}")) {
        res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    if framable {
        mark_framable(integrations, &mut res);
    }
    Some(res)
}

/// Serves a static asset, or the app shell for any other path so that
/// client-side routes (`/b/…`, `/invite/…`, `/oauth/authorize`) work on reload.
pub async fn serve(State(state): State<AppState>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") || path.starts_with("oauth/token") || path.starts_with(".well-known/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !path.is_empty() && path != "index.html" {
        // Build output file names are content-hashed where it matters; a short
        // cache with revalidation keeps updates immediate.
        if let Some(res) = asset(path, "public, max-age=300, must-revalidate") {
            return res;
        }
        // A missing file with an extension is a real 404 — unless it is an
        // app route, which may end with a note's file name.
        let app_route = APP_ROUTES.iter().any(|r| path == *r || path.starts_with(&format!("{r}/")));
        if !app_route && path.rsplit('/').next().map(|name| name.contains('.')).unwrap_or(false) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    shell(&state.integrations, path).unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}
