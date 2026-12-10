//! Test helpers: a local HTTP server that records what providers send.

use crate::outgoing::Policy;
use crate::{Event, Message};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Router;
use base64::Engine;
use std::sync::{Arc, Mutex};

/// Stands in for the caller's idea of a public address.
fn public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => !(v4.is_loopback() || v4.is_private() || v4.is_link_local()),
        std::net::IpAddr::V6(v6) => !v6.is_loopback(),
    }
}

/// The default: public destinations over `https` only.
pub(crate) const STRICT: Policy = Policy { allow_private: false, is_public: public };
/// What an operator opts into; lets tests talk to a [`MockServer`].
pub(crate) const OPEN: Policy = Policy { allow_private: true, is_public: public };

/// One request received by a [`MockServer`].
#[derive(Debug, Clone)]
pub(crate) struct Captured {
    pub(crate) method: String,
    /// Path and query string.
    pub(crate) path: String,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Vec<u8>,
}

impl Captured {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("the request body is JSON")
    }

    pub(crate) fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body).into_owned().collect()
    }

    /// User and password of an `Authorization: Basic` header.
    pub(crate) fn basic_auth(&self) -> Option<(String, String)> {
        let encoded = self.header("authorization")?.strip_prefix("Basic ")?;
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
        let (user, password) = std::str::from_utf8(&decoded).ok()?.split_once(':')?;
        Some((user.to_string(), password.to_string()))
    }
}

#[derive(Clone)]
struct Shared {
    status: StatusCode,
    body: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

/// An HTTP server on `127.0.0.1` that answers every request with a fixed
/// status and body. It stops when dropped.
pub(crate) struct MockServer {
    /// `http://127.0.0.1:<port>`
    pub(crate) url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    pub(crate) async fn start(status: u16, body: &str) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shared = Shared {
            status: StatusCode::from_u16(status).expect("valid status"),
            body: body.to_string(),
            requests: requests.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let app = Router::new().fallback(record).with_state(shared);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("mock server");
        });
        MockServer { url, requests, task }
    }

    pub(crate) fn requests(&self) -> Vec<Captured> {
        self.requests.lock().expect("lock").clone()
    }

    /// The only request received; panics when there are none or several.
    pub(crate) fn single_request(&self) -> Captured {
        let mut requests = self.requests();
        assert_eq!(requests.len(), 1, "expected exactly one request");
        requests.remove(0)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn record(State(shared): State<Shared>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.expect("request body").to_vec();
    let path = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    shared.requests.lock().expect("lock").push(Captured {
        method: parts.method.to_string(),
        path,
        headers: parts.headers,
        body,
    });
    let mut response = Response::new(Body::from(shared.body.clone()));
    *response.status_mut() = shared.status;
    response
}

/// A message with every field set, used by provider tests.
pub(crate) fn sample_message() -> Message {
    Message {
        subject: "Test subject".into(),
        text: "Plain body".into(),
        html: Some("<p>HTML body</p>".into()),
        action_url: Some("https://brain.example.org/go".into()),
        action_label: Some("Open".into()),
        event: Some(Event::Test),
    }
}
