//! Client for the REST API (`docs/api.md`).

use crate::i18n;
use crate::logic::paths::{encode_path, encode_segment};
use crate::logic::types::WriteResult;
use gloo_net::http::{Request, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

const BASE: &str = "/api/v1";

/// Desktop app: names the space a request is for, so that nothing lands in
/// another one if the app changes space while a request is on its way.
const SPACE_HEADER: &str = "x-memex-space";

thread_local! {
    static SPACE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Desktop app: the space this window shows (empty anywhere else).
pub fn space() -> String {
    SPACE.with(|s| s.borrow().clone())
}

pub fn set_space(id: &str) {
    SPACE.with(|s| *s.borrow_mut() = id.to_string());
}

fn spaced(request: RequestBuilder) -> RequestBuilder {
    let space = space();
    if space.is_empty() {
        request
    } else {
        request.header(SPACE_HEADER, &space)
    }
}

/// The upload limit of the server (50 MB).
pub const MAX_UPLOAD: f64 = 50.0 * 1024.0 * 1024.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApiError {
    pub status: u16,
    pub kind: String,
    pub code: String,
    pub message: String,
}

impl ApiError {
    fn network() -> ApiError {
        ApiError {
            status: 0,
            kind: "network".into(),
            code: "error-network".into(),
            message: "Network error".into(),
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    pub fn is_not_found(&self) -> bool {
        self.status == 404
    }

    /// The message to show: translated from the error code when we know it.
    pub fn text(&self) -> String {
        if memex_i18n::has(&self.code) {
            let translated = i18n::tu(&self.code);
            // `error-invalid` is generic: the server message says what is wrong.
            if self.code == "error-invalid" && !self.message.is_empty() {
                return format!("{translated} ({})", self.message);
            }
            translated
        } else if !self.message.is_empty() {
            self.message.clone()
        } else {
            i18n::tu("error-internal")
        }
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorInner,
}

#[derive(Deserialize)]
struct ErrorInner {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

async fn fail(res: Response) -> ApiError {
    let status = res.status();
    match res.json::<ErrorBody>().await {
        Ok(body) => {
            ApiError { status, kind: body.error.kind, code: body.error.code, message: body.error.message }
        }
        Err(_) => {
            let code = match status {
                401 => "error-unauthorized",
                403 => "error-forbidden",
                404 => "error-not-found",
                413 => "error-too-large",
                429 => "error-rate-limited",
                _ => "error-internal",
            };
            ApiError { status, kind: String::new(), code: code.into(), message: format!("HTTP {status}") }
        }
    }
}

async fn check(res: Result<Response, gloo_net::Error>) -> Result<Response, ApiError> {
    let res = res.map_err(|_| ApiError::network())?;
    if res.ok() {
        Ok(res)
    } else {
        let err = fail(res).await;
        if err.is_unauthorized() {
            crate::state::on_unauthorized();
        }
        if err.code == "error-space-gone" {
            crate::state::on_space_gone();
        }
        Err(err)
    }
}

async fn parse<T: DeserializeOwned>(res: Response) -> Result<T, ApiError> {
    res.json::<T>().await.map_err(|e| ApiError {
        status: res.status(),
        kind: "internal".into(),
        code: "error-internal".into(),
        message: format!("unexpected answer: {e}"),
    })
}

fn url(path: &str) -> String {
    format!("{BASE}{path}")
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    parse(check(spaced(Request::get(&url(path))).send().await).await?).await
}

fn builder(method: &str, path: &str) -> RequestBuilder {
    let u = url(path);
    match method {
        "POST" => Request::post(&u),
        "PUT" => Request::put(&u),
        "PATCH" => Request::patch(&u),
        "DELETE" => Request::delete(&u),
        _ => Request::get(&u),
    }
}

async fn send_raw<B: Serialize>(method: &str, path: &str, body: Option<&B>) -> Result<Response, ApiError> {
    let b = spaced(builder(method, path));
    let res = match body {
        Some(body) => match b.json(body) {
            Ok(req) => req.send().await,
            Err(e) => Err(e),
        },
        None => b.send().await,
    };
    check(res).await
}

/// Sends JSON and parses a JSON answer.
pub async fn send<B: Serialize, T: DeserializeOwned>(
    method: &str,
    path: &str,
    body: &B,
) -> Result<T, ApiError> {
    parse(send_raw(method, path, Some(body)).await?).await
}

/// Sends JSON (or nothing) and ignores the answer body.
pub async fn exec<B: Serialize>(method: &str, path: &str, body: Option<&B>) -> Result<(), ApiError> {
    send_raw(method, path, body).await.map(|_| ())
}

pub async fn delete(path: &str) -> Result<(), ApiError> {
    exec::<()>("DELETE", path, None).await
}

pub async fn post_empty<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    parse(send_raw::<()>("POST", path, None).await?).await
}

// ----- files -------------------------------------------------------------------

pub fn file_path(brain: &str, path: &str) -> String {
    format!("/brains/{}/files/{}", encode_segment(brain), encode_path(path))
}

/// Browser URL of the archive of a brain.
pub fn export_url(brain: &str) -> String {
    url(&format!("/brains/{}/export", encode_segment(brain)))
}

/// Browser URL of a file (for `<img>`, downloads…).
pub fn file_url(brain: &str, path: &str) -> String {
    url(&file_path(brain, path))
}

/// A text file with the hash it had when loaded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Loaded {
    pub text: String,
    pub hash: String,
}

pub async fn read_text(brain: &str, path: &str, seq: Option<i64>) -> Result<Loaded, ApiError> {
    let mut u = file_url(brain, path);
    if let Some(seq) = seq {
        u.push_str(&format!("?seq={seq}"));
    }
    let res = check(spaced(Request::get(&u)).cache(web_sys::RequestCache::NoStore).send().await).await?;
    let hash = res.headers().get("x-memex-hash").unwrap_or_default();
    let text = res.text().await.map_err(|_| ApiError::network())?;
    Ok(Loaded { text, hash })
}

/// Raw bytes of a file version (to restore a file that is not text).
pub async fn read_bytes(brain: &str, path: &str, seq: i64) -> Result<JsValue, ApiError> {
    let u = format!("{}?seq={seq}", file_url(brain, path));
    let res = check(spaced(Request::get(&u)).cache(web_sys::RequestCache::NoStore).send().await).await?;
    let bytes = res.binary().await.map_err(|_| ApiError::network())?;
    Ok(js_sys::Uint8Array::from(bytes.as_slice()).into())
}

/// Writes a file. `query` is e.g. `mode=merge&base=<hash>`.
pub async fn write(brain: &str, path: &str, body: JsValue, query: &str) -> Result<WriteResult, ApiError> {
    let mut u = file_url(brain, path);
    if !query.is_empty() {
        u.push('?');
        u.push_str(query);
    }
    let req = spaced(Request::put(&u)).header("content-type", "application/octet-stream").body(body);
    let res = match req {
        Ok(req) => req.send().await,
        Err(e) => Err(e),
    };
    let written: WriteResult = parse(check(res).await?).await?;
    if matches!(written.outcome.as_str(), "written" | "merged") {
        crate::embed::tell("note:saved", brain, path, Some(&written.meta.hash));
    }
    Ok(written)
}

pub async fn write_text(brain: &str, path: &str, text: &str, query: &str) -> Result<WriteResult, ApiError> {
    write(brain, path, JsValue::from_str(text), query).await
}

/// Plain GET outside `/api/v1` (the health probe).
pub async fn get_absolute<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    let res = Request::get(path)
        .cache(web_sys::RequestCache::NoStore)
        .send()
        .await
        .map_err(|_| ApiError::network())?;
    if !res.ok() {
        return Err(fail(res).await);
    }
    parse(res).await
}

/// Sends a raw body (a file, as it is) and parses a JSON answer.
pub async fn send_body<T: DeserializeOwned>(method: &str, path: &str, body: JsValue) -> Result<T, ApiError> {
    let req = spaced(builder(method, path)).header("content-type", "application/octet-stream").body(body);
    let res = match req {
        Ok(req) => req.send().await,
        Err(e) => Err(e),
    };
    parse(check(res).await?).await
}
