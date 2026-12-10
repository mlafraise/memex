//! [`Transport`] over the REST API (`/api/v1/sync/…`), for real clients.
//!
//! Nothing the server answers is read without a bound: a file is copied to
//! where it goes piece by piece and stops at [`MAX_DOWNLOAD`], a JSON
//! answer stops at [`MAX_JSON_BYTES`]. A server that is wrong, or that
//! means harm, costs a failed pass, not the memory of the device.

use crate::client::{
    download_too_large, error_from_status, BlobSink, Transport, MAX_DOWNLOAD, NETWORK_ERROR,
};
use crate::protocol::*;
use memex_core::{Error, ErrorKind, Result};
use serde::de::DeserializeOwned;
use serde_json::json;
use std::io::Read;
use std::time::Duration;

/// Largest JSON answer read from a server.
///
/// The large one is the snapshot, which lists every file of a brain: about
/// 200 bytes per file with paths of ordinary length and 270 with long ones
/// (a test below measures it), so 10 to 13.5 MB for 50 000 files. The bound
/// is twenty times that: room for a brain of a million files.
pub const MAX_JSON_BYTES: u64 = 256 * 1024 * 1024;

/// Largest error answer read: a code and a sentence.
const MAX_ERROR_BYTES: u64 = 64 * 1024;

/// Code of the error for a JSON answer over [`MAX_JSON_BYTES`].
pub const RESPONSE_TOO_LARGE: &str = "error-response-too-large";

/// Blocking HTTP transport. `token` is the app token returned by
/// `POST /api/v1/auth/login` when `device_name` is given.
pub struct HttpTransport {
    http: reqwest::blocking::Client,
    base: String,
    /// The content API of the same brain (`/api/v1/brains/{brain}`).
    brain_api: String,
    token: String,
    /// [`MAX_DOWNLOAD`] and [`MAX_JSON_BYTES`]; lowered by tests.
    max_download: u64,
    max_json: u64,
}

fn network(e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string())
}

/// Reads the body of `res`, at most `limit` bytes of it. `None` when the
/// body is longer.
fn read_bounded(res: &mut reqwest::blocking::Response, limit: u64) -> Result<Option<Vec<u8>>> {
    if res.content_length().is_some_and(|announced| announced > limit) {
        return Ok(None);
    }
    let mut body = Vec::new();
    // One byte more than allowed tells a longer body from one that fits.
    res.take(limit + 1).read_to_end(&mut body).map_err(network)?;
    Ok((body.len() as u64 <= limit).then_some(body))
}

impl HttpTransport {
    /// `server` is the instance URL, `brain` its id or slug.
    pub fn new(server: &str, brain: &str, token: &str) -> Result<HttpTransport> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(Error::internal)?;
        Ok(HttpTransport {
            http,
            base: format!("{}/api/v1/sync/{brain}", server.trim_end_matches('/')),
            brain_api: format!("{}/api/v1/brains/{brain}", server.trim_end_matches('/')),
            token: token.to_string(),
            max_download: MAX_DOWNLOAD,
            max_json: MAX_JSON_BYTES,
        })
    }

    fn check(&self, mut res: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status().as_u16();
        // An answer that is not a Memex error (too long, not JSON) reads
        // as an empty one.
        let body: serde_json::Value = read_bounded(&mut res, MAX_ERROR_BYTES)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Err(error_from_status(status, &body))
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<reqwest::blocking::Response> {
        let res = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        self.check(res)
    }

    fn json<T: DeserializeOwned>(&self, mut res: reqwest::blocking::Response) -> Result<T> {
        let Some(body) = read_bounded(&mut res, self.max_json)? else {
            return Err(Error::new(
                ErrorKind::TooLarge,
                RESPONSE_TOO_LARGE,
                "the server sent a longer answer than this client accepts",
            ));
        };
        serde_json::from_slice(&body).map_err(network)
    }
}

impl Transport for HttpTransport {
    fn snapshot(&self) -> Result<Snapshot> {
        self.json(self.get("/snapshot", &[])?)
    }

    fn changes(&self, since: i64) -> Result<ChangesPage> {
        self.json(self.get("/changes", &[("since", since.to_string())])?)
    }

    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        struct Buffer(Vec<u8>);
        impl BlobSink for Buffer {
            fn put(&mut self, piece: &[u8]) -> Result<()> {
                self.0.extend_from_slice(piece);
                Ok(())
            }
        }
        let mut buffer = Buffer(Vec::new());
        self.blob_to(path, hash, &mut buffer)?;
        Ok(buffer.0)
    }

    fn blob_to(&self, path: &str, hash: &str, out: &mut dyn BlobSink) -> Result<()> {
        let mut res = self.get("/blob", &[("path", path.to_string()), ("hash", hash.to_string())])?;
        // Refused before a byte is read when the server says how much it
        // is about to send; counted as it comes when it does not, or lies.
        if res.content_length().is_some_and(|announced| announced > self.max_download) {
            return Err(download_too_large());
        }
        let mut received = 0u64;
        let mut piece = vec![0u8; 64 * 1024];
        loop {
            let read = match res.read(&mut piece) {
                Ok(0) => return Ok(()),
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(network(e)),
            };
            received += read as u64;
            if received > self.max_download {
                return Err(download_too_large());
            }
            out.put(&piece[..read])?;
        }
    }

    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        let res = self
            .http
            .post(format!("{}/push", self.base))
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .json(req)
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        self.json(self.check(res)?)
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let res = self
            .http
            .post(format!("{}/move", self.brain_api))
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .json(&json!({ "from": from, "to": to }))
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        self.check(res).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    /// A server answering every request with `head`, then `body` again and
    /// again until `total` bytes went out or the client hangs up. Returns
    /// its address and the count of body bytes it managed to send.
    fn serve(head: &'static str, body: &'static [u8], total: u64) -> (String, Arc<AtomicU64>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let sent = Arc::new(AtomicU64::new(0));
        let counter = sent.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream): std::io::Result<TcpStream> = stream else { return };
                let counter = counter.clone();
                std::thread::spawn(move || {
                    // The request: up to the blank line.
                    let mut seen = Vec::new();
                    let mut byte = [0u8; 1];
                    while !seen.ends_with(b"\r\n\r\n") {
                        match stream.read(&mut byte) {
                            Ok(1) => seen.push(byte[0]),
                            _ => return,
                        }
                    }
                    if stream.write_all(head.as_bytes()).is_err() {
                        return;
                    }
                    let mut left = total;
                    while left > 0 {
                        let piece = &body[..body.len().min(left as usize)];
                        if stream.write_all(piece).is_err() {
                            return;
                        }
                        counter.fetch_add(piece.len() as u64, Ordering::SeqCst);
                        left -= piece.len() as u64;
                    }
                });
            }
        });
        (url, sent)
    }

    fn transport(url: &str) -> HttpTransport {
        let mut t = HttpTransport::new(url, "brain", "token").unwrap();
        t.max_download = 1024 * 1024;
        t.max_json = 1024 * 1024;
        t
    }

    struct Counting(u64);
    impl BlobSink for Counting {
        fn put(&mut self, piece: &[u8]) -> Result<()> {
            self.0 += piece.len() as u64;
            Ok(())
        }
    }

    const STREAM: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
    const GIGABYTE: u64 = 1024 * 1024 * 1024;

    #[test]
    fn a_download_without_end_is_cut_off() {
        // No length announced, and a gigabyte on its way.
        let (url, sent) = serve(STREAM, &[7u8; 64 * 1024], GIGABYTE);
        let t = transport(&url);
        let mut sink = Counting(0);
        let err = t.blob_to("a.bin", "h", &mut sink).unwrap_err();
        assert_eq!(err.code, "error-too-large");
        assert!(sink.0 <= 1024 * 1024, "{} bytes were handed over", sink.0);
        // The same through the call that returns the bytes.
        assert_eq!(t.blob("a.bin", "h").unwrap_err().code, "error-too-large");
        // The server was hung up on long before it was done.
        assert!(sent.load(Ordering::SeqCst) < GIGABYTE / 4);
    }

    #[test]
    fn a_download_announced_too_large_is_refused_unread() {
        let (url, _) = serve(
            "HTTP/1.1 200 OK\r\nContent-Length: 1073741824\r\nConnection: close\r\n\r\n",
            &[7u8; 64 * 1024],
            GIGABYTE,
        );
        let mut sink = Counting(0);
        assert_eq!(transport(&url).blob_to("a.bin", "h", &mut sink).unwrap_err().code, "error-too-large");
        assert_eq!(sink.0, 0);
    }

    #[test]
    fn a_download_within_the_bound_arrives_whole() {
        let (url, _) = serve(STREAM, &[7u8; 1000], 300_000);
        let t = transport(&url);
        let mut sink = Counting(0);
        t.blob_to("a.bin", "h", &mut sink).unwrap();
        assert_eq!(sink.0, 300_000);
        assert_eq!(t.blob("a.bin", "h").unwrap(), vec![7u8; 300_000]);
    }

    #[test]
    fn json_answers_are_bounded() {
        // A snapshot that never ends.
        let (url, sent) = serve(STREAM, b"[[[[[[[[[[[[[[[[", GIGABYTE);
        let err = transport(&url).snapshot().unwrap_err();
        assert_eq!(err.code, RESPONSE_TOO_LARGE);
        assert!(!crate::client::is_network_error(&err));
        assert_eq!(transport(&url).changes(0).unwrap_err().code, RESPONSE_TOO_LARGE);
        assert!(sent.load(Ordering::SeqCst) < GIGABYTE / 4);
        // An error answer that never ends is a failure like any other.
        let (url, _) = serve("HTTP/1.1 500 Oops\r\nConnection: close\r\n\r\n", b"{\"error\":", GIGABYTE);
        assert_eq!(transport(&url).snapshot().unwrap_err().code, NETWORK_ERROR);
    }

    /// What the bound on JSON answers is measured against.
    #[test]
    fn the_snapshot_of_a_large_brain_is_far_below_the_bound() {
        let snapshot = |folder: &str| Snapshot {
            protocol: 1,
            seq: 1_000_000,
            scope: "f".repeat(64),
            roots: vec![String::new()],
            files: (0..50_000)
                .map(|n| FileEntry {
                    path: format!("{folder}/note number {n:05}.md"),
                    hash: "a".repeat(64),
                    size: 12_345,
                    author_name: Some("Ada Lovelace".into()),
                    at: Some(1_765_000_000),
                })
                .collect(),
            access: vec![],
        };
        let ordinary =
            serde_json::to_vec(&snapshot("Clients/Garage Dupont/Projets/2026")).unwrap().len() as u64;
        let long =
            serde_json::to_vec(&snapshot(&"a folder with a long name/".repeat(4))).unwrap().len() as u64;
        // 9.95 MB and 13.45 MB.
        assert!((8_000_000..12_000_000).contains(&ordinary), "{ordinary}");
        assert!((11_000_000..16_000_000).contains(&long), "{long}");
        assert!(long * 19 < MAX_JSON_BYTES);
        // And it is read through the same bound.
        let body: &'static [u8] = Box::leak(serde_json::to_vec(&snapshot("a")).unwrap().into_boxed_slice());
        let (url, _) = serve(STREAM, body, body.len() as u64);
        let mut t = transport(&url);
        t.max_json = MAX_JSON_BYTES;
        assert_eq!(t.snapshot().unwrap().files.len(), 50_000);
    }
}
