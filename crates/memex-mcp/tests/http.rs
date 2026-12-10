//! End-to-end tests: a real `Service` in a temporary directory, the router
//! nested under `/mcp` on a loopback port, driven with raw JSON-RPC over HTTP
//! so that the wire format is the one real MCP clients see.

use memex_core::{Brain, Level, Principal, Restriction, Role, User, Via};
use memex_mcp::{router, McpConfig};
use memex_service::{Service, WriteMode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const ADMIN: &str = "tok-admin";
const CLIENTS_RO: &str = "tok-clients-read";
const NO_WRITE: &str = "tok-read-scope";

struct Env {
    _dir: tempfile::TempDir,
    service: Arc<Service>,
    /// First-party principal of the admin (for seeding and checking).
    admin: Principal,
    brain: Brain,
    /// `http://127.0.0.1:<port>/mcp`
    url: String,
    public_url: Arc<Mutex<String>>,
    http: reqwest::Client,
}

struct Reply {
    status: reqwest::StatusCode,
    content_type: String,
    www_authenticate: Option<String>,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text))
    }
}

/// Outcome of a `tools/call`.
#[derive(Debug)]
enum Tool {
    Ok(Value),
    Err(String),
}

impl Tool {
    fn ok(self) -> Value {
        match self {
            Tool::Ok(v) => v,
            Tool::Err(e) => panic!("unexpected tool error: {e}"),
        }
    }
    fn err(self) -> String {
        match self {
            Tool::Ok(v) => panic!("expected a tool error, got {v}"),
            Tool::Err(e) => e,
        }
    }
}

async fn env() -> Env {
    env_mounted(|mcp| axum::Router::new().nest("/mcp", mcp)).await
}

async fn env_mounted(mount: impl FnOnce(axum::Router) -> axum::Router) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Service::open(dir.path()).unwrap());
    let user = User {
        id: memex_core::new_id(),
        email: "alice@example.test".into(),
        name: "Alice".into(),
        role: Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    service.store.create_user(&user, "x").unwrap();
    let admin = Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: Role::Admin,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    };
    let brain = service.create_brain(&admin, "Mon agence").unwrap();
    for (path, text) in [
        (
            "Clients/Martin/brief.md",
            "# Brief Martin\n\nSee [[note]] and [[Missing page]].\nTODO call\nTODO mail\n",
        ),
        ("Clients/Leroux/note.md", "# Note\n\nLeroux likes zebras & <tags>.\n"),
        ("Finance/budget.md", "# Budget\n\nThe secret budget mentions zebras too.\n"),
    ] {
        service.write(&admin, &brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
    }

    let delegate = |restrictions: Vec<(&str, Level)>, can_write: bool| Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(
            restrictions
                .into_iter()
                .map(|(path, level)| Restriction { brain_id: brain.id.clone(), path: path.into(), level })
                .collect(),
        ),
        authorization: None,
        can_write,
        ..admin.clone()
    };
    let mut tokens = HashMap::new();
    tokens.insert(ADMIN.to_string(), delegate(vec![("", Level::Editor)], true));
    tokens.insert(CLIENTS_RO.to_string(), delegate(vec![("Clients", Level::Read)], true));
    tokens.insert(NO_WRITE.to_string(), delegate(vec![("", Level::Editor)], false));

    let public_url = Arc::new(Mutex::new("https://memex.example.test".to_string()));
    let config = McpConfig {
        service: service.clone(),
        authenticate: Arc::new(move |token| tokens.get(token).cloned()),
        public_url: {
            let public_url = public_url.clone();
            Arc::new(move || public_url.lock().unwrap().clone())
        },
    };
    let app = mount(router(config)).fallback(|| async { "outer fallback" });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let http =
        reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(30)).build().unwrap();
    Env { _dir: dir, service, admin, brain, url: format!("http://{addr}/mcp"), public_url, http }
}

impl Env {
    async fn send(&self, request: reqwest::RequestBuilder) -> Reply {
        let response = request.send().await.unwrap();
        let header = |name: &str| response.headers().get(name).map(|v| v.to_str().unwrap().to_string());
        Reply {
            status: response.status(),
            content_type: header("content-type").unwrap_or_default(),
            www_authenticate: header("www-authenticate"),
            text: response.text().await.unwrap(),
        }
    }

    /// POSTs a raw body the way an MCP client does.
    async fn post_raw(&self, token: Option<&str>, body: impl Into<String>) -> Reply {
        let mut request = self
            .http
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(body.into());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        self.send(request).await
    }

    /// Sends one JSON-RPC request and returns the whole JSON-RPC response.
    async fn rpc(&self, token: &str, method: &str, params: Value) -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        let reply = self.post_raw(Some(token), body.to_string()).await;
        assert_eq!(reply.status, 200, "{method}: {}", reply.text);
        assert!(reply.content_type.starts_with("application/json"), "{method}: {}", reply.content_type);
        let value = reply.json();
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], 7);
        value
    }

    async fn call(&self, token: &str, tool: &str, arguments: Value) -> Tool {
        let response = self.rpc(token, "tools/call", json!({ "name": tool, "arguments": arguments })).await;
        let result = &response["result"];
        assert!(result.is_object(), "{tool}: protocol error instead of a tool result: {response}");
        let text =
            result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{tool}: no text: {response}"));
        assert_eq!(result["content"][0]["type"], "text");
        if result["isError"] == true {
            return Tool::Err(text.to_string());
        }
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!(result["structuredContent"], value, "{tool}: structured content differs from text");
        Tool::Ok(value)
    }

    fn brain(&self) -> &str {
        &self.brain.slug
    }

    fn paths(value: &Value, list: &str) -> Vec<String> {
        value[list].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_string()).collect()
    }
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#;

#[tokio::test]
async fn requests_without_a_valid_token_are_challenged() {
    let e = env().await;
    let meta = "https://memex.example.test/.well-known/oauth-protected-resource";

    let reply = e.post_raw(None, INITIALIZE).await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.www_authenticate.unwrap(), format!("Bearer resource_metadata=\"{meta}\""));

    let reply = e.post_raw(Some("nope"), INITIALIZE).await;
    assert_eq!(reply.status, 401);
    assert_eq!(
        reply.www_authenticate.unwrap(),
        format!("Bearer error=\"invalid_token\", resource_metadata=\"{meta}\"")
    );

    // Not a bearer scheme: treated as no token at all.
    let reply = e
        .send(
            e.http
                .post(&e.url)
                .header("authorization", "Basic YTpi")
                .header("content-type", "application/json")
                .body(INITIALIZE),
        )
        .await;
    assert_eq!(reply.status, 401);
    assert!(!reply.www_authenticate.unwrap().contains("invalid_token"));

    // GET is challenged too, before anything else is revealed.
    let reply = e.send(e.http.get(&e.url)).await;
    assert_eq!(reply.status, 401);

    // The public URL can change at runtime (quick tunnel restart).
    *e.public_url.lock().unwrap() = "https://other.trycloudflare.com/".into();
    let reply = e.post_raw(None, INITIALIZE).await;
    assert_eq!(
        reply.www_authenticate.unwrap(),
        "Bearer resource_metadata=\"https://other.trycloudflare.com/.well-known/oauth-protected-resource\""
    );
}

#[tokio::test]
async fn protocol_basics_are_stateless_json() {
    let e = env().await;

    let reply = e.post_raw(Some(ADMIN), INITIALIZE).await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.content_type, "application/json");
    let init = reply.json();
    assert_eq!(init["id"], 1);
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "memex");
    assert_eq!(result["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    let instructions = result["instructions"].as_str().unwrap();
    for word in [
        "long-term memory",
        "list_brains",
        "`profile`",
        "`search`",
        "edit_note",
        "append_note",
        "[[wiki links]]",
        "archive_note",
        "superseded_by",
        "`pinned: true`",
        "never unpin",
        "read-only",
    ] {
        assert!(instructions.contains(word), "instructions do not mention {word}");
    }
    // Paid for in every conversation: about 240 tokens, at four characters a token.
    assert!(instructions.len() <= 960, "instructions grew to {} bytes", instructions.len());

    let reply = e.post_raw(Some(ADMIN), r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
    assert!(reply.status == 202 || reply.status == 200, "{}", reply.status);
    assert!(reply.text.is_empty(), "{}", reply.text);

    let ping = e.rpc(ADMIN, "ping", json!({})).await;
    assert_eq!(ping["result"], json!({}));

    let tools = e.rpc(ADMIN, "tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "append_note",
            "archive_note",
            "create_brain",
            "create_folder",
            "delete_path",
            "edit_note",
            "get_links",
            "list_brains",
            "list_directory",
            "move_path",
            "read_note",
            "recent_changes",
            "search",
            "write_note"
        ]
    );
    let read_only = ["get_links", "list_brains", "list_directory", "read_note", "recent_changes", "search"];
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(tool["description"].as_str().unwrap().len() > 20, "{name}");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}");
        if name != "list_brains" && name != "create_brain" {
            let properties = schema["properties"].as_object().unwrap();
            assert!(properties.contains_key("brain"), "{name}");
            for (param, spec) in properties {
                assert!(spec["description"].as_str().is_some_and(|d| !d.is_empty()), "{name}.{param}");
            }
            assert!(schema["required"].as_array().unwrap().contains(&json!("brain")), "{name}");
        }
        let annotations = &tool["annotations"];
        // Every tool states all four hints, as booleans: some directories
        // refuse a tool that leaves one out.
        for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
            assert!(annotations[hint].is_boolean(), "{name}: {hint} is {}", annotations[hint]);
        }
        assert_eq!(annotations["openWorldHint"], false, "{name}");
        if read_only.contains(&name) {
            assert_eq!(annotations["destructiveHint"], false, "{name}");
            assert_eq!(annotations["idempotentHint"], true, "{name}");
        }
        assert_eq!(annotations["readOnlyHint"], read_only.contains(&name), "{name}");
        if ["delete_path", "write_note", "edit_note"].contains(&name) {
            assert_eq!(annotations["destructiveHint"], true, "{name}");
        }
    }
    let schema_of = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap()["inputSchema"].clone();
    assert_eq!(schema_of("write_note")["required"], json!(["brain", "path", "content"]));
    assert_eq!(schema_of("list_directory")["required"], json!(["brain"]));

    // A client that only accepts JSON and sends no MCP header at all is served as well.
    let reply = e
        .send(
            e.http
                .post(&e.url)
                .bearer_auth(ADMIN)
                .header("content-type", "application/json; charset=utf-8")
                .header("accept", "application/json")
                .body(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.content_type, "application/json");
    assert_eq!(reply.json()["result"]["tools"].as_array().unwrap().len(), 14);
    assert_eq!(reply.json()["id"], "a");
}

/// Behind a tunnel or reverse proxy the `Host` header is the public name.
#[tokio::test]
async fn public_host_names_are_accepted() {
    let e = env().await;
    let reply = e
        .send(
            e.http
                .post(&e.url)
                .bearer_auth(ADMIN)
                .header("host", "random-words.trycloudflare.com")
                .header("origin", "https://claude.ai")
                .header("content-type", "application/json")
                .body(INITIALIZE),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.json()["result"]["serverInfo"]["name"], "memex");
}

/// How the endpoint behaves for `/mcp`, `/mcp/` and sub-paths under the two
/// ways of mounting the router.
#[tokio::test]
async fn mounting_and_trailing_slash() {
    const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let post = |e: &Env, suffix: &str| {
        e.http
            .post(format!("{}{suffix}", e.url))
            .bearer_auth(ADMIN)
            .header("content-type", "application/json")
            .body(LIST)
    };

    // `nest_service`: `/mcp` and `/mcp/` are the endpoint, anything below is a 404.
    let e = env_mounted(|mcp| axum::Router::new().nest_service("/mcp", mcp)).await;
    for suffix in ["", "/"] {
        let reply = e.send(post(&e, suffix)).await;
        assert_eq!(reply.status, 200, "{suffix:?}: {}", reply.text);
        assert_eq!(reply.content_type, "application/json");
        assert_eq!(reply.json()["result"]["tools"].as_array().unwrap().len(), 14);
        let reply = e.send(e.http.post(format!("{}{suffix}", e.url)).body(LIST)).await;
        assert_eq!(reply.status, 401, "{suffix:?}");
        let reply = e.send(e.http.get(format!("{}{suffix}", e.url)).bearer_auth(ADMIN)).await;
        assert_eq!(reply.status, 405, "{suffix:?}");
    }
    let reply = e.send(post(&e, "/other")).await;
    assert_eq!(reply.status, 404);

    // `nest`: `/mcp` is the endpoint. axum never hands `/mcp/` to a nested
    // router, so it ends up in the outer application (here: its fallback).
    let e = env().await;
    let reply = e.send(post(&e, "")).await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.json()["result"]["tools"].as_array().unwrap().len(), 14);
    for suffix in ["/", "/other"] {
        let reply = e.send(post(&e, suffix)).await;
        assert_eq!(reply.text, "outer fallback", "{suffix:?}");
    }
}

#[tokio::test]
async fn a_read_only_connection_is_not_told_to_write() {
    let e = env().await;
    let instructions = |reply: Reply| reply.json()["result"]["instructions"].as_str().unwrap().to_string();

    let read_only = instructions(e.post_raw(Some(NO_WRITE), INITIALIZE).await);
    for word in ["long-term memory", "list_brains", "`profile`", "`search`", "read-only"] {
        assert!(read_only.contains(word), "read-only instructions do not mention {word}");
    }
    for tool in ["write_note", "edit_note", "append_note", "archive_note", "create_brain", "delete_path"] {
        assert!(!read_only.contains(tool), "read-only instructions mention {tool}");
    }
    assert!(read_only.len() <= 900, "{}", read_only.len());

    // Write access limited to some folders is still write access: the
    // instructions say a write can be refused.
    let writer = instructions(e.post_raw(Some(ADMIN), INITIALIZE).await);
    assert_ne!(writer, read_only);
    assert_eq!(instructions(e.post_raw(Some(CLIENTS_RO), INITIALIZE).await), writer);
}

#[tokio::test]
async fn list_brains_points_to_the_profile_note() {
    let e = env().await;
    let profile = |brains: Value| brains["brains"][0]["profile"].clone();

    // No profile note: nothing is listed, and listing does not create one.
    assert_eq!(profile(e.call(ADMIN, "list_brains", json!({})).await.ok()), Value::Null);
    assert!(e.service.stat(&e.admin, &e.brain.id, "Profile.md").is_err());

    // A note elsewhere, or under another name, is not the profile.
    for path in ["Clients/Profile.md", "profile.txt"] {
        e.service.write(&e.admin, &e.brain.id, path, b"x".to_vec(), WriteMode::Overwrite).unwrap();
    }
    assert_eq!(profile(e.call(ADMIN, "list_brains", json!({})).await.ok()), Value::Null);

    let text = "# Profile\n\nAlice runs an agency. Answer in French.\n";
    e.service
        .write(&e.admin, &e.brain.id, "Profile.md", text.as_bytes().to_vec(), WriteMode::Overwrite)
        .unwrap();
    for token in [ADMIN, NO_WRITE] {
        let brains = e.call(token, "list_brains", json!({})).await.ok();
        assert_eq!(profile(brains), "Profile.md", "{token}");
        let note = e.call(token, "read_note", json!({ "brain": e.brain(), "path": "Profile.md" })).await.ok();
        assert_eq!(note["content"], text);
    }

    // A client that was only given a folder does not learn that the note exists.
    let brains = e.call(CLIENTS_RO, "list_brains", json!({})).await.ok();
    assert_eq!(profile(brains.clone()), Value::Null, "{brains}");
    e.call(CLIENTS_RO, "read_note", json!({ "brain": e.brain(), "path": "Profile.md" })).await.err();
}

#[tokio::test]
async fn tools_work_without_initialize() {
    // A brand new server that never saw `initialize`: the first request is a tool call.
    let e = env().await;
    let brains = e.call(ADMIN, "list_brains", json!({})).await.ok();
    assert_eq!(
        brains,
        json!({ "brains": [{
            "id": e.brain.id, "slug": "mon-agence", "name": "Mon agence", "level": "editor", "file_count": 3
        }] })
    );
    // Newer clients announce the protocol version on every request.
    let reply = e
        .send(
            e.http
                .post(&e.url)
                .bearer_auth(ADMIN)
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("mcp-protocol-version", "2025-06-18")
                .body(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_brains","arguments":{}}}"#),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text);
    assert_eq!(reply.content_type, "application/json");
    assert_eq!(reply.json()["result"]["isError"], false);
}

#[tokio::test]
async fn get_and_garbage_are_rejected_cleanly() {
    let e = env().await;
    let reply = e.send(e.http.get(&e.url).bearer_auth(ADMIN).header("accept", "text/event-stream")).await;
    assert_eq!(reply.status, 405);
    let reply = e.send(e.http.delete(&e.url).bearer_auth(ADMIN)).await;
    assert_eq!(reply.status, 405);

    let reply = e.post_raw(Some(ADMIN), "{ this is not json").await;
    assert!(reply.status.is_client_error() || reply.status == 200, "{}", reply.status);
    let body = reply.json();
    assert_eq!(body["error"]["code"], -32700, "{body}");

    // Valid JSON-RPC, unknown method and unknown tool: JSON-RPC errors, not crashes.
    let unknown = e.rpc(ADMIN, "no/such/method", json!({})).await;
    assert!(unknown["error"]["code"].is_i64(), "{unknown}");
    let unknown = e.rpc(ADMIN, "tools/call", json!({ "name": "nope", "arguments": {} })).await;
    assert!(unknown["error"]["code"].is_i64(), "{unknown}");
    // A missing required argument is a tool error the model can read and fix.
    let err = e.call(ADMIN, "read_note", json!({ "brain": "x" })).await.err();
    assert!(err.contains("missing field `path`"), "{err}");
}

#[tokio::test]
async fn reading_tools() {
    let e = env().await;
    let b = e.brain();

    // list_directory: root, direct children only.
    let root = e.call(ADMIN, "list_directory", json!({ "brain": b })).await.ok();
    assert_eq!(root["path"], "");
    assert_eq!(
        root["entries"],
        json!([
            { "path": "Clients", "type": "folder", "level": "editor" },
            { "path": "Finance", "type": "folder", "level": "editor" },
        ])
    );
    // The brain id works as well as the slug; so do stray slashes.
    let martin = e
        .call(ADMIN, "list_directory", json!({ "brain": e.brain.id, "path": "/Clients/Martin/" }))
        .await
        .ok();
    let entry = &martin["entries"][0];
    assert_eq!(martin["entries"].as_array().unwrap().len(), 1);
    assert_eq!(entry["path"], "Clients/Martin/brief.md");
    assert_eq!(entry["type"], "file");
    assert_eq!(entry["level"], "editor");
    assert_eq!(entry["updated_by"], "Alice");
    assert_eq!(entry["hash"].as_str().unwrap().len(), 64);
    assert!(entry["size"].as_i64().unwrap() > 10);
    let updated_at = entry["updated_at"].as_str().unwrap();
    assert!(
        updated_at.len() == 20 && updated_at.starts_with("20") && updated_at.ends_with('Z'),
        "{updated_at}"
    );
    let all = e
        .call(ADMIN, "list_directory", json!({ "brain": b, "path": "Clients", "recursive": true }))
        .await
        .ok();
    assert_eq!(
        Env::paths(&all, "entries"),
        ["Clients/Leroux", "Clients/Leroux/note.md", "Clients/Martin", "Clients/Martin/brief.md"]
    );
    let err = e.call(ADMIN, "list_directory", json!({ "brain": b, "path": "Nope" })).await.err();
    assert!(err.contains("not found"), "{err}");
    let err = e.call(ADMIN, "list_directory", json!({ "brain": b, "path": "Finance/budget.md" })).await.err();
    assert!(err.contains("not a folder"), "{err}");
    let err = e.call(ADMIN, "list_directory", json!({ "brain": "no-such-brain" })).await.err();
    assert_eq!(err, "error-not-found: brain not found");

    // read_note
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Clients/Leroux/note.md" })).await.ok();
    assert_eq!(note["content"], "# Note\n\nLeroux likes zebras & <tags>.\n");
    assert_eq!(note["hash"], memex_core::content_hash(note["content"].as_str().unwrap().as_bytes()));
    assert_eq!(note["updated_by"], "Alice");
    assert!(note["updated_at"].as_str().unwrap().ends_with('Z'));
    let err = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Clients/none.md" })).await.err();
    assert_eq!(err, "error-not-found: file not found");
    let err = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "../memex.db" })).await.err();
    assert!(err.starts_with("error-path-invalid"), "{err}");

    // search: plain-text passages, and the mode that ran.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    let mut keys: Vec<&String> = found.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["mode", "results", "tokens", "truncated"]);
    assert_eq!((&found["mode"], &found["truncated"]), (&json!("keyword"), &json!(false)));
    let mut hits = Env::paths(&found, "results");
    hits.sort();
    assert_eq!(hits, ["Clients/Leroux/note.md", "Finance/budget.md"]);
    for hit in found["results"].as_array().unwrap() {
        let excerpt = hit["excerpt"].as_str().unwrap();
        assert!(
            excerpt.contains("zebras") && !excerpt.contains("<mark>") && !excerpt.contains("&amp;"),
            "{excerpt}"
        );
        assert!(hit["title"].as_str().is_some_and(|t| !t.is_empty()));
        let mut keys: Vec<&String> = hit.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["excerpt", "path", "title", "updated"]);
        let updated = hit["updated"].as_str().unwrap();
        assert!(updated.len() == 10 && updated.starts_with("20"), "{updated}");
    }
    let leroux =
        found["results"].as_array().unwrap().iter().find(|h| h["path"] == "Clients/Leroux/note.md").unwrap();
    assert_eq!(leroux["excerpt"], "Leroux likes zebras & <tags>.");
    let one = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras", "limit": 1 })).await.ok();
    assert_eq!(one["results"].as_array().unwrap().len(), 1);
    // Out-of-range limits are clamped rather than refused.
    let many = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras", "limit": 5000 })).await.ok();
    assert_eq!(many["results"].as_array().unwrap().len(), 2);

    // get_links
    let links =
        e.call(ADMIN, "get_links", json!({ "brain": b, "path": "Clients/Martin/brief.md" })).await.ok();
    assert_eq!(links["outgoing"], json!(["Clients/Leroux/note.md"]));
    assert_eq!(links["incoming"], json!([]));
    assert_eq!(links["unresolved"], json!(["Missing page"]));
    let links =
        e.call(ADMIN, "get_links", json!({ "brain": b, "path": "Clients/Leroux/note.md" })).await.ok();
    assert_eq!(links["incoming"], json!(["Clients/Martin/brief.md"]));
    let err = e.call(ADMIN, "get_links", json!({ "brain": b, "path": "Clients/none.md" })).await.err();
    assert!(err.contains("not found"), "{err}");

    // recent_changes
    let recent = e.call(ADMIN, "recent_changes", json!({ "brain": b })).await.ok();
    let changes = recent["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0]["path"], "Finance/budget.md");
    assert_eq!(changes[0]["op"], "put");
    assert_eq!(changes[0]["author"], "Alice");
    assert_eq!(changes[0]["via"], "web");
    assert_eq!(changes[0]["client"], Value::Null);
    assert!(changes[0]["time"].as_str().unwrap().ends_with('Z'));
    let recent = e.call(ADMIN, "recent_changes", json!({ "brain": b, "limit": 2 })).await.ok();
    assert_eq!(recent["changes"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn writing_tools_and_attribution() {
    let e = env().await;
    let b = e.brain();

    // write_note: created, unchanged, updated.
    let args = json!({ "brain": b, "path": "Ideas/plan.md", "content": "# Plan\n" });
    let created = e.call(ADMIN, "write_note", args.clone()).await.ok();
    assert_eq!(created["status"], "created");
    assert_eq!(created["path"], "Ideas/plan.md");
    assert_eq!(created["hash"], memex_core::content_hash(b"# Plan\n"));
    assert_eq!(e.call(ADMIN, "write_note", args).await.ok()["status"], "unchanged");
    let updated = e
        .call(ADMIN, "write_note", json!({ "brain": b, "path": "Ideas/plan.md", "content": "# Plan v2\n" }))
        .await
        .ok();
    assert_eq!(updated["status"], "updated");

    // Attribution: the change log names the user, the interface and the AI client.
    let history = e.service.history(&e.admin, &e.brain.id, "Ideas/plan.md", 10).unwrap();
    assert_eq!(history.len(), 2);
    for change in &history {
        assert_eq!(change.via, "mcp");
        assert_eq!(change.client.as_deref(), Some("Claude"));
        assert_eq!(change.author_name, "Alice");
    }
    let recent = e.call(ADMIN, "recent_changes", json!({ "brain": b, "limit": 1 })).await.ok();
    assert_eq!(recent["changes"][0]["via"], "mcp");
    assert_eq!(recent["changes"][0]["client"], "Claude");

    // expected_hash: the current one passes, a stale one is a conflict and writes nothing.
    let with_hash = |hash: &Value, content: &str| json!({ "brain": b, "path": "Ideas/plan.md", "content": content, "expected_hash": hash });
    let v3 = e.call(ADMIN, "write_note", with_hash(&updated["hash"], "# Plan v3\n")).await.ok();
    assert_eq!(v3["status"], "updated");
    let err = e.call(ADMIN, "write_note", with_hash(&updated["hash"], "# Plan v4\n")).await.err();
    assert!(err.contains("conflict"), "{err}");
    let err = e
        .call(
            ADMIN,
            "write_note",
            json!({ "brain": b, "path": "Ideas/new.md", "content": "x", "expected_hash": "abc" }),
        )
        .await
        .err();
    assert!(err.contains("conflict"), "{err}");
    let now = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Ideas/plan.md" })).await.ok();
    assert_eq!(now["content"], "# Plan v3\n");
    assert_eq!(now["hash"], v3["hash"]);
    assert_eq!(now["updated_by"], "Alice");

    // append_note: creates, then appends with a separating line break when needed.
    let log = json!({ "brain": b, "path": "Journal/log.md", "content": "- first" });
    assert_eq!(e.call(ADMIN, "append_note", log).await.ok()["status"], "created");
    let log = json!({ "brain": b, "path": "Journal/log.md", "content": "- second\n" });
    assert_eq!(e.call(ADMIN, "append_note", log).await.ok()["status"], "updated");
    let log = json!({ "brain": b, "path": "Journal/log.md", "content": "- third\n" });
    let appended = e.call(ADMIN, "append_note", log).await.ok();
    let text = e.service.read(&e.admin, &e.brain.id, "Journal/log.md").unwrap();
    assert_eq!(text.bytes, b"- first\n- second\n- third\n");
    assert_eq!(appended["hash"], text.meta.hash);
    assert_eq!(e.service.history(&e.admin, &e.brain.id, "Journal/log.md", 1).unwrap()[0].via, "mcp");

    // create_folder, move_path, delete_path.
    let made = e.call(ADMIN, "create_folder", json!({ "brain": b, "path": "Archive/2026" })).await.ok();
    assert_eq!(made, json!({ "path": "Archive/2026", "created": true }));
    let moved = e
        .call(
            ADMIN,
            "move_path",
            json!({ "brain": b, "from": "Journal/log.md", "to": "Archive/2026/log.md" }),
        )
        .await
        .ok();
    assert_eq!(moved, json!({ "moved": true, "from": "Journal/log.md", "to": "Archive/2026/log.md" }));
    let err = e
        .call(ADMIN, "move_path", json!({ "brain": b, "from": "Ideas/plan.md", "to": "Archive/2026/log.md" }))
        .await
        .err();
    assert!(err.starts_with("error-exists"), "{err}");
    // A whole folder moves with its content.
    e.call(ADMIN, "move_path", json!({ "brain": b, "from": "Ideas", "to": "Archive/Ideas" })).await.ok();
    let archive = e
        .call(ADMIN, "list_directory", json!({ "brain": b, "path": "Archive", "recursive": true }))
        .await
        .ok();
    assert_eq!(
        Env::paths(&archive, "entries"),
        ["Archive/2026", "Archive/2026/log.md", "Archive/Ideas", "Archive/Ideas/plan.md"]
    );
    let deleted =
        e.call(ADMIN, "delete_path", json!({ "brain": b, "path": "Archive/2026/log.md" })).await.ok();
    assert_eq!(deleted, json!({ "path": "Archive/2026/log.md", "deleted_files": 1 }));
    let deleted = e.call(ADMIN, "delete_path", json!({ "brain": b, "path": "Clients" })).await.ok();
    assert_eq!(deleted["deleted_files"], 2);
    let err = e.call(ADMIN, "delete_path", json!({ "brain": b, "path": "Clients" })).await.err();
    assert!(err.contains("not found"), "{err}");
    let err = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Clients/Leroux/note.md" })).await.err();
    assert!(err.contains("not found"), "{err}");
    let last = e.service.recent_changes(&e.admin, &e.brain.id, 1).unwrap();
    assert_eq!((last[0].op.as_str(), last[0].via.as_str()), ("delete", "mcp"));
}

#[tokio::test]
async fn edit_note_replaces_exact_text() {
    let e = env().await;
    let b = e.brain();
    let path = "Clients/Martin/brief.md";
    let edit = |old: &str, new: &str, all: Option<bool>| {
        let mut args = json!({ "brain": b, "path": path, "old_text": old, "new_text": new });
        if let Some(all) = all {
            args["replace_all"] = json!(all);
        }
        e.call(ADMIN, "edit_note", args)
    };
    let content = || String::from_utf8(e.service.read(&e.admin, &e.brain.id, path).unwrap().bytes).unwrap();
    let before = content();

    let err = edit("does not occur", "x", None).await.err();
    assert!(err.starts_with("error-no-match"), "{err}");
    let err = edit("TODO", "DONE", None).await.err();
    assert!(err.starts_with("error-ambiguous-match") && err.contains("2 times"), "{err}");
    let err = edit("TODO", "DONE", Some(false)).await.err();
    assert!(err.starts_with("error-ambiguous-match"), "{err}");
    let err = edit("", "x", None).await.err();
    assert!(err.starts_with("error-invalid"), "{err}");
    assert_eq!(content(), before, "failed edits must not write");

    let one = edit("TODO call", "DONE call", None).await.ok();
    assert_eq!((one["status"].as_str(), one["replacements"].as_i64()), (Some("updated"), Some(1)));
    assert_eq!(one["hash"], memex_core::content_hash(content().as_bytes()));
    let all = edit("TODO", "LATER", Some(true)).await.ok();
    assert_eq!(all["replacements"], 1);
    let all = edit("call\n", "call\ncall\n", None).await.ok();
    assert_eq!(all["status"], "updated");
    let all = edit("call", "ring", Some(true)).await.ok();
    assert_eq!(all["replacements"], 2);
    assert_eq!(
        content(),
        "# Brief Martin\n\nSee [[note]] and [[Missing page]].\nDONE ring\nring\nLATER mail\n"
    );
    // Deleting text, and an edit that changes nothing.
    assert_eq!(edit("ring\n", "", Some(true)).await.ok()["replacements"], 2);
    assert_eq!(edit("LATER", "LATER", None).await.ok()["status"], "unchanged");
    assert_eq!(content(), "# Brief Martin\n\nSee [[note]] and [[Missing page]].\nDONE LATER mail\n");

    let history = e.service.history(&e.admin, &e.brain.id, path, 1).unwrap();
    assert_eq!((history[0].via.as_str(), history[0].client.as_deref()), ("mcp", Some("Claude")));
    let err = e
        .call(ADMIN, "edit_note", json!({ "brain": b, "path": "none.md", "old_text": "a", "new_text": "b" }))
        .await
        .err();
    assert_eq!(err, "error-not-found: file not found");
}

#[tokio::test]
async fn folder_restrictions_are_enforced() {
    let e = env().await;
    let b = e.brain();
    let t = CLIENTS_RO;

    let brains = e.call(t, "list_brains", json!({})).await.ok();
    assert_eq!(brains["brains"][0]["level"], "none");
    assert_eq!(brains["brains"][0]["file_count"], 2);

    // Finance is invisible everywhere.
    let root = e.call(t, "list_directory", json!({ "brain": b, "recursive": true })).await.ok();
    let paths = Env::paths(&root, "entries");
    assert!(paths.contains(&"Clients/Martin/brief.md".to_string()));
    assert!(paths.iter().all(|p| !p.starts_with("Finance")), "{paths:?}");
    for entry in root["entries"].as_array().unwrap() {
        assert_eq!(entry["level"], "read", "{entry}");
    }
    let missing = e.call(t, "list_directory", json!({ "brain": b, "path": "Nope" })).await.err();
    let hidden = e.call(t, "list_directory", json!({ "brain": b, "path": "Finance" })).await.err();
    assert_eq!(hidden, missing, "a hidden folder must look exactly like a missing one");
    assert_eq!(hidden, "error-not-found: folder not found");

    let found = e.call(t, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(Env::paths(&found, "results"), ["Clients/Leroux/note.md"]);
    assert_eq!(
        e.call(t, "search", json!({ "brain": b, "query": "secret budget" })).await.ok()["results"],
        json!([])
    );

    let missing = e.call(t, "read_note", json!({ "brain": b, "path": "Finance/nope.md" })).await.err();
    for tool in ["read_note", "get_links"] {
        let hidden = e.call(t, tool, json!({ "brain": b, "path": "Finance/budget.md" })).await.err();
        assert_eq!(hidden, missing, "{tool}");
    }
    assert_eq!(missing, "error-not-found: file not found");
    let recent = e.call(t, "recent_changes", json!({ "brain": b })).await.ok();
    assert!(Env::paths(&recent, "changes").iter().all(|p| p.starts_with("Clients/")), "{recent}");

    // Reading what was allowed works.
    let note = e.call(t, "read_note", json!({ "brain": b, "path": "Clients/Martin/brief.md" })).await.ok();
    assert!(note["content"].as_str().unwrap().starts_with("# Brief Martin"));

    // Read level: every write is a tool error, and nothing changes.
    let p = "Clients/Martin/brief.md";
    let attempts = [
        ("write_note", json!({ "brain": b, "path": p, "content": "hacked" })),
        ("write_note", json!({ "brain": b, "path": "Clients/new.md", "content": "new" })),
        ("edit_note", json!({ "brain": b, "path": p, "old_text": "TODO call", "new_text": "x" })),
        ("append_note", json!({ "brain": b, "path": p, "content": "more" })),
        ("append_note", json!({ "brain": b, "path": "Clients/new.md", "content": "more" })),
        ("delete_path", json!({ "brain": b, "path": p })),
        ("delete_path", json!({ "brain": b, "path": "Clients" })),
        ("move_path", json!({ "brain": b, "from": p, "to": "Clients/moved.md" })),
        ("create_folder", json!({ "brain": b, "path": "Clients/New" })),
        ("archive_note", json!({ "brain": b, "path": p })),
        ("archive_note", json!({ "brain": b, "path": p, "pinned": true })),
        ("archive_note", json!({ "brain": b, "path": p, "text": "TODO call" })),
        ("archive_note", json!({ "brain": b, "path": p, "superseded_by": "Clients/Leroux/note.md" })),
    ];
    for (tool, args) in attempts {
        let err = e.call(t, tool, args.clone()).await.err();
        assert_eq!(err, "error-forbidden: you do not have permission to do this", "{tool} {args}");
    }
    // Outside the allowed folder a write does not even confirm the path exists.
    let attempts = [
        ("write_note", json!({ "brain": b, "path": "Finance/budget.md", "content": "hacked" })),
        ("write_note", json!({ "brain": b, "path": "Finance/new.md", "content": "new" })),
        (
            "edit_note",
            json!({ "brain": b, "path": "Finance/budget.md", "old_text": "secret", "new_text": "x" }),
        ),
        ("append_note", json!({ "brain": b, "path": "Finance/budget.md", "content": "more" })),
        ("delete_path", json!({ "brain": b, "path": "Finance/budget.md" })),
        ("delete_path", json!({ "brain": b, "path": "Finance" })),
        ("move_path", json!({ "brain": b, "from": "Finance/budget.md", "to": "Clients/budget.md" })),
        ("create_folder", json!({ "brain": b, "path": "Finance/New" })),
        ("write_note", json!({ "brain": b, "path": "root.md", "content": "new" })),
        ("archive_note", json!({ "brain": b, "path": "Finance/budget.md" })),
        ("archive_note", json!({ "brain": b, "path": "Finance/budget.md", "pinned": true })),
        ("archive_note", json!({ "brain": b, "path": "Finance/budget.md", "text": "secret" })),
    ];
    for (tool, args) in attempts {
        let err = e.call(t, tool, args.clone()).await.err();
        assert_eq!(err, "error-not-found: file not found", "{tool} {args}");
    }
    let tree: Vec<String> =
        e.service.tree(&e.admin, &e.brain.id).unwrap().into_iter().map(|t| t.path).collect();
    assert_eq!(
        tree,
        [
            "Clients",
            "Clients/Leroux",
            "Clients/Leroux/note.md",
            "Clients/Martin",
            "Clients/Martin/brief.md",
            "Finance",
            "Finance/budget.md"
        ]
    );
    assert_eq!(e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len(), 3);
}

#[tokio::test]
async fn read_only_scope_cannot_write() {
    let e = env().await;
    let b = e.brain();
    let brains = e.call(NO_WRITE, "list_brains", json!({})).await.ok();
    assert_eq!(brains["brains"][0]["level"], "read");
    assert_eq!(brains["brains"][0]["file_count"], 3);
    let note = e.call(NO_WRITE, "read_note", json!({ "brain": b, "path": "Finance/budget.md" })).await.ok();
    assert!(note["content"].as_str().unwrap().contains("secret budget"));

    let p = "Finance/budget.md";
    let attempts = [
        ("write_note", json!({ "brain": b, "path": p, "content": "x" })),
        ("write_note", json!({ "brain": b, "path": p, "content": "x", "expected_hash": note["hash"] })),
        ("write_note", json!({ "brain": b, "path": "new.md", "content": "x" })),
        ("edit_note", json!({ "brain": b, "path": p, "old_text": "secret", "new_text": "x" })),
        ("append_note", json!({ "brain": b, "path": p, "content": "x" })),
        ("append_note", json!({ "brain": b, "path": "new.md", "content": "x" })),
        ("move_path", json!({ "brain": b, "from": p, "to": "b.md" })),
        ("delete_path", json!({ "brain": b, "path": p })),
        ("create_folder", json!({ "brain": b, "path": "New" })),
        ("archive_note", json!({ "brain": b, "path": p })),
        ("archive_note", json!({ "brain": b, "path": p, "archived": false })),
        ("archive_note", json!({ "brain": b, "path": p, "pinned": true })),
        ("archive_note", json!({ "brain": b, "path": p, "text": "secret" })),
        ("archive_note", json!({ "brain": b, "path": p, "superseded_by": "Clients/Leroux/note.md" })),
    ];
    for (tool, args) in attempts {
        let err = e.call(NO_WRITE, tool, args.clone()).await.err();
        assert!(err.starts_with("error-forbidden"), "{tool} {args}: {err}");
    }
    assert_eq!(e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len(), 3);
    assert_eq!(e.service.read(&e.admin, &e.brain.id, p).unwrap().meta.hash, note["hash"].as_str().unwrap());
}

#[tokio::test]
async fn binary_and_oversized_files_are_not_dumped() {
    let e = env().await;
    let b = e.brain();
    let write = |path: &str, bytes: Vec<u8>| {
        e.service.write(&e.admin, &e.brain.id, path, bytes, WriteMode::Overwrite).unwrap();
    };
    write("Assets/logo.png", vec![0x89, b'P', b'N', b'G', 0xff, 0xfe, 0x00, 0x01]);
    write("Big/huge.md", "lorem ipsum dolor\n".repeat(60_000).into_bytes());
    write("Big/just-under.md", vec![b'a'; 1024 * 1024]);

    let err = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Assets/logo.png" })).await.err();
    assert!(err.contains("binary file") && err.contains("8 bytes"), "{err}");
    for tool in ["edit_note", "append_note"] {
        let args = json!({ "brain": b, "path": "Assets/logo.png", "old_text": "P", "new_text": "Q", "content": "x" });
        let err = e.call(ADMIN, tool, args).await.err();
        assert!(err.contains("binary file"), "{tool}: {err}");
    }
    assert_eq!(e.service.read(&e.admin, &e.brain.id, "Assets/logo.png").unwrap().bytes.len(), 8);

    let err = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Big/huge.md" })).await.err();
    assert!(err.contains("too large") && err.contains("`search`") && err.contains("1080000 bytes"), "{err}");
    assert!(err.len() < 400, "the content must not leak into the error");
    let ok = e.call(ADMIN, "read_note", json!({ "brain": b, "path": "Big/just-under.md" })).await.ok();
    assert_eq!(ok["size"], 1024 * 1024);
}

/// Switches semantic search on with the deterministic test embedder and
/// indexes what the environment holds.
fn enable_semantic(e: &Env) {
    let embedder: Arc<dyn memex_embed::Embedder> =
        Arc::new(memex_embed::testing::HashEmbedder::new("hash-v1", 256));
    e.service.semantic_configure(|c| c.embedder = Some(embedder));
    e.service.store.set_setting(memex_service::semantic::SETTING_ENABLED, "true").unwrap();
    e.service.semantic_sync().unwrap();
    assert!(e.service.semantic_available());
}

#[tokio::test]
async fn search_is_hybrid_where_semantic_search_is_enabled() {
    let e = env().await;
    let b = e.brain();

    // Not enabled on this server: full-text only, and the answer says so.
    let query = "which note likes zebras and tags";
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(found["mode"], "keyword");
    assert_eq!(found["results"].as_array().unwrap().len(), 2);
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": query })).await.ok();
    assert_eq!((&found["mode"], &found["results"]), (&json!("keyword"), &json!([])));
    // The separate tool is gone.
    let gone = e.rpc(ADMIN, "tools/call", json!({ "name": "semantic_search", "arguments": {} })).await;
    assert!(gone["error"].is_object(), "{gone}");

    enable_semantic(&e);
    // A question in other words than the notes: no keyword hit, but the
    // notes sharing its vocabulary come back, closest first.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": query })).await.ok();
    assert_eq!(found["mode"], "hybrid");
    assert_eq!(Env::paths(&found, "results")[0], "Clients/Leroux/note.md");
    assert!(Env::paths(&found, "results").contains(&"Finance/budget.md".to_string()));
    let top = &found["results"][0];
    let mut keys: Vec<&String> = top.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["excerpt", "match", "path", "title", "updated"]);
    assert_eq!(top["title"], "Note");
    assert_eq!(top["match"], "semantic");
    // The excerpt is the passage itself, as plain text.
    assert_eq!(top["excerpt"], "Leroux likes zebras & <tags>.");
    // Words and meaning agree on a note: it is reported as found by both.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(found["mode"], "hybrid");
    assert!(found["results"].as_array().unwrap().iter().all(|r| r["match"] == "both"), "{found}");

    // Limits: explicit, clamped; blank queries; service errors.
    let one = e.call(ADMIN, "search", json!({ "brain": b, "query": query, "limit": 1 })).await.ok();
    assert_eq!(one["results"].as_array().unwrap().len(), 1);
    let all = e.call(ADMIN, "search", json!({ "brain": b, "query": query })).await.ok();
    let many = e.call(ADMIN, "search", json!({ "brain": b, "query": query, "limit": 5000 })).await.ok();
    assert_eq!(many["results"], all["results"]);
    let none = e.call(ADMIN, "search", json!({ "brain": b, "query": "   " })).await.ok();
    assert_eq!(none["results"], json!([]));
    let err = e.call(ADMIN, "search", json!({ "brain": "no-such-brain", "query": "zebras" })).await.err();
    assert_eq!(err, "error-not-found: brain not found");
}

#[tokio::test]
async fn hybrid_search_respects_folder_restrictions() {
    let e = env().await;
    let b = e.brain();
    enable_semantic(&e);

    // "zebras" is in a note under Clients and in one under Finance.
    let all = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    let mut everything = Env::paths(&all, "results");
    everything.sort();
    assert_eq!(everything, ["Clients/Leroux/note.md", "Finance/budget.md"]);

    // The client capped to Clients never sees Finance, by any wording.
    let t = CLIENTS_RO;
    let found = e.call(t, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(found["mode"], "hybrid");
    assert_eq!(Env::paths(&found, "results"), ["Clients/Leroux/note.md"]);
    let visible = |v: &Value| {
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == "Clients/Leroux/note.md")
            .unwrap()
            .clone()
    };
    assert_eq!(visible(&found), visible(&all), "hidden notes must not change what visible ones look like");
    for query in ["secret budget", "the secret budget mentions zebras too", "Budget"] {
        for neighbors in [0, 5] {
            let args = json!({ "brain": b, "query": query, "neighbors": neighbors });
            let found = e.call(t, "search", args).await.ok();
            let paths = Env::paths(&found, "results");
            assert!(paths.iter().all(|p| p.starts_with("Clients/")), "{query}: {paths:?}");
            let text = found.to_string();
            assert!(!text.contains("secret") && !text.contains("Finance"), "{query}: {text}");
        }
    }
    assert_eq!(
        e.call(t, "search", json!({ "brain": b, "query": "secret budget" })).await.ok()["results"],
        json!([])
    );
    // A read-only connection can search: the tool does not write.
    let found = e.call(NO_WRITE, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(found["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn search_stops_at_the_token_budget() {
    let e = env().await;
    let b = e.brain();
    for i in 0..15 {
        let text =
            format!("# Report {i}\n\n## Findings\n\n{}\n", "The \"okapi\" count rose again. ".repeat(30));
        let path = format!("Reports/r{i:02}.md");
        e.service.write(&e.admin, &e.brain.id, &path, text.into_bytes(), WriteMode::Overwrite).unwrap();
    }
    let measured = |found: &Value| -> usize {
        found["results"].as_array().unwrap().iter().map(|r| r.to_string().chars().count().div_ceil(4)).sum()
    };
    // The default budget.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "okapi" })).await.ok();
    let count = found["results"].as_array().unwrap().len();
    assert!((2..10).contains(&count), "{count}");
    assert_eq!(found["truncated"], true);
    assert_eq!(found["tokens"], measured(&found));
    assert!(measured(&found) <= 2000, "{}", measured(&found));
    assert_eq!(found["results"][0]["heading"], "Findings");
    // An explicit one, a larger one, and values out of range.
    for (asked, effective) in [(500, 500), (6000, 6000), (1, 200), (10_000_000, 20_000)] {
        let args = json!({ "brain": b, "query": "okapi", "max_tokens": asked, "limit": 50 });
        let found = e.call(ADMIN, "search", args).await.ok();
        assert!(measured(&found) <= effective, "{asked}: {}", measured(&found));
        assert_eq!(found["tokens"], measured(&found));
        let count = found["results"].as_array().unwrap().len();
        assert_eq!(found["truncated"], count < 15, "{asked}: {count} results");
        assert!(count >= 1, "{asked}");
    }
}

#[tokio::test]
async fn search_lists_linked_notes_within_the_rights_of_the_client() {
    let e = env().await;
    let b = e.brain();
    let secret = "# Ledger\n\nThe secret ledger refers to [[brief]] and its TODO list.\n";
    e.service
        .write(&e.admin, &e.brain.id, "Finance/ledger.md", secret.as_bytes().to_vec(), WriteMode::Overwrite)
        .unwrap();
    let brief = |v: &Value| {
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == "Clients/Martin/brief.md")
            .unwrap()
            .clone()
    };
    // Off unless asked for.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "TODO" })).await.ok();
    assert!(brief(&found).get("links").is_none(), "{found}");
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "TODO", "neighbors": 5 })).await.ok();
    assert_eq!(
        brief(&found)["links"],
        json!([
            { "path": "Clients/Leroux/note.md", "title": "Note" },
            { "path": "Finance/ledger.md", "title": "Ledger" },
        ])
    );
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "TODO", "neighbors": 1 })).await.ok();
    assert_eq!(brief(&found)["links"].as_array().unwrap().len(), 1);
    // The capped client sees neither the hidden note nor that it links here.
    let found =
        e.call(CLIENTS_RO, "search", json!({ "brain": b, "query": "TODO", "neighbors": 5 })).await.ok();
    assert_eq!(Env::paths(&found, "results"), ["Clients/Martin/brief.md"]);
    assert_eq!(brief(&found)["links"], json!([{ "path": "Clients/Leroux/note.md", "title": "Note" }]));
    let text = found.to_string();
    assert!(!text.contains("Finance") && !text.contains("edger"), "{text}");
}

#[tokio::test]
async fn read_note_outline_and_section() {
    let e = env().await;
    let b = e.brain();
    let text = "# Handbook\n\nIntro.\n\n## Travel\n\nBook early.\n\n### Expenses\n\nKeep receipts.\n\n\
                ## Holidays\n\nAsk first.\n\n### Expenses\n\nNone.\n";
    let path = "Team/handbook.md";
    e.service.write(&e.admin, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
    let read = |extra: Value| {
        let mut args = json!({ "brain": b, "path": path });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.call(ADMIN, "read_note", args)
    };

    // The default is unchanged: the whole note.
    let whole = read(json!({})).await.ok();
    assert_eq!(whole["content"], text);
    let mut keys: Vec<&String> = whole.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["content", "hash", "path", "size", "updated_at", "updated_by"]);
    assert_eq!(read(json!({ "outline": false, "section": " " })).await.ok(), whole);

    // Outline: headings and sizes, no content.
    let outline = read(json!({ "outline": true })).await.ok();
    assert!(outline.get("content").is_none(), "{outline}");
    assert_eq!((&outline["hash"], &outline["size"]), (&whole["hash"], &whole["size"]));
    assert_eq!(outline["tokens"], text.chars().count().div_ceil(4));
    let tokens = |section: &str| section.chars().count().div_ceil(4);
    assert_eq!(
        outline["outline"],
        json!([
            { "level": 1, "heading": "Handbook", "tokens": tokens(text) },
            { "level": 2, "heading": "Travel", "tokens": tokens("## Travel\n\nBook early.\n\n### Expenses\n\nKeep receipts.\n\n") },
            { "level": 3, "heading": "Expenses", "tokens": tokens("### Expenses\n\nKeep receipts.\n\n") },
            { "level": 2, "heading": "Holidays", "tokens": tokens("## Holidays\n\nAsk first.\n\n### Expenses\n\nNone.\n") },
            { "level": 3, "heading": "Expenses", "tokens": tokens("### Expenses\n\nNone.\n") },
        ])
    );

    // One section, with its sub-sections, exactly as it is in the note.
    let travel = read(json!({ "section": "travel" })).await.ok();
    assert_eq!(travel["content"], "## Travel\n\nBook early.\n\n### Expenses\n\nKeep receipts.\n\n");
    assert_eq!(travel["section"], "Handbook > Travel");
    assert_eq!(travel["hash"], whole["hash"], "the hash is the one of the whole note");
    assert!(travel.get("other_matches").is_none());
    // An ambiguous title returns the first match and names the others.
    let first = read(json!({ "section": "Expenses" })).await.ok();
    assert_eq!(first["content"], "### Expenses\n\nKeep receipts.\n\n");
    assert_eq!(first["other_matches"], json!(["Handbook > Holidays > Expenses"]));
    let second = read(json!({ "section": "Holidays > Expenses" })).await.ok();
    assert_eq!(second["content"], "### Expenses\n\nNone.\n");
    // The heading path of a search result opens the passage it came from.
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "receipts" })).await.ok();
    assert_eq!(found["results"][0]["heading"], "Travel > Expenses");
    let opened = read(json!({ "section": found["results"][0]["heading"] })).await.ok();
    assert_eq!(opened["content"], first["content"]);

    let err = read(json!({ "section": "Salaries" })).await.err();
    assert!(err.starts_with("error-no-section") && err.contains("`outline`"), "{err}");
    let err = read(json!({ "outline": true, "section": "Travel" })).await.err();
    assert!(err.starts_with("error-invalid"), "{err}");

    // Rights are those of a plain read: a hidden note has no outline either.
    for extra in [json!({ "outline": true }), json!({ "section": "Budget" })] {
        let mut args = json!({ "brain": b, "path": "Finance/budget.md" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let hidden = e.call(CLIENTS_RO, "read_note", args.clone()).await.err();
        assert_eq!(hidden, "error-not-found: file not found");
        args["path"] = json!("Finance/nope.md");
        assert_eq!(e.call(CLIENTS_RO, "read_note", args).await.err(), hidden);
    }
    let allowed = json!({ "brain": b, "path": "Clients/Leroux/note.md", "outline": true });
    assert_eq!(e.call(CLIENTS_RO, "read_note", allowed).await.ok()["outline"][0]["heading"], "Note");

    // A note too large to read whole can still be outlined and read by section.
    let big =
        format!("# Big\n\n## Small\n\nTiny part.\n\n## Large\n\n{}", "lorem ipsum dolor\n".repeat(60_000));
    e.service.write(&e.admin, &e.brain.id, "Big/huge.md", big.into_bytes(), WriteMode::Overwrite).unwrap();
    let huge = |extra: Value| {
        let mut args = json!({ "brain": b, "path": "Big/huge.md" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.call(ADMIN, "read_note", args)
    };
    let err = huge(json!({})).await.err();
    assert!(err.starts_with("error-too-large") && err.contains("`outline`"), "{err}");
    assert_eq!(huge(json!({ "outline": true })).await.ok()["outline"].as_array().unwrap().len(), 3);
    assert_eq!(huge(json!({ "section": "Small" })).await.ok()["content"], "## Small\n\nTiny part.\n\n");
    let err = huge(json!({ "section": "Large" })).await.err();
    assert!(err.starts_with("error-too-large") && err.len() < 400, "{err}");
}

#[tokio::test]
async fn archiving_a_note_takes_it_out_of_search_until_asked() {
    let e = env().await;
    let b = e.brain();
    let p = "Clients/Leroux/note.md";
    let before = e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len();

    let done = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p })).await.ok();
    assert_eq!(done["archived"], true);
    assert_eq!(done["scope"], "note");
    assert_eq!(e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len(), before + 1);
    // Archiving again changes nothing and records nothing.
    let again = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p })).await.ok();
    assert_eq!(again["hash"], done["hash"]);
    assert_eq!(e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len(), before + 1);

    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(Env::paths(&found, "results"), ["Finance/budget.md"]);
    let found = e
        .call(ADMIN, "search", json!({ "brain": b, "query": "zebras", "include_archived": true }))
        .await
        .ok();
    let mut paths = Env::paths(&found, "results");
    paths.sort();
    assert_eq!(paths, ["Clients/Leroux/note.md", "Finance/budget.md"]);
    let archived: Vec<&Value> =
        found["results"].as_array().unwrap().iter().filter(|r| r["archived"] == true).collect();
    assert_eq!(archived.len(), 1, "{found}");
    assert_eq!(archived[0]["path"], p);

    // The note is still there, readable, and says what it is.
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    assert_eq!(note["archived"], true);
    assert!(note["content"].as_str().unwrap().contains("Leroux likes zebras"), "{note}");
    assert!(note["notice"].as_str().unwrap().contains("archived"), "{note}");
    let listed = e.call(ADMIN, "list_directory", json!({ "brain": b, "path": "Clients/Leroux" })).await.ok();
    assert_eq!(listed["entries"][0]["archived"], true, "{listed}");

    let back = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "archived": false })).await.ok();
    assert_eq!(back["archived"], false);
    let text = String::from_utf8(e.service.read(&e.admin, &e.brain.id, p).unwrap().bytes).unwrap();
    assert_eq!(text, "# Note\n\nLeroux likes zebras & <tags>.\n");
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(found["results"].as_array().unwrap().len(), 2);
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    assert!(note.get("archived").is_none() && note.get("notice").is_none(), "{note}");

    let err = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": "Clients" })).await.err();
    assert!(err.starts_with("error-not-found"), "{err}");
}

#[tokio::test]
async fn a_pinned_note_says_so_and_is_not_archived_until_unpinned() {
    let e = env().await;
    let b = e.brain();
    let p = "Clients/Leroux/note.md";
    let before = e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len();

    let done = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "pinned": true })).await.ok();
    assert_eq!((&done["pinned"], &done["scope"]), (&json!(true), &json!("note")));
    assert!(done.get("archived").is_none(), "{done}");
    assert_eq!(e.service.recent_changes(&e.admin, &e.brain.id, 50).unwrap().len(), before + 1);
    let text = String::from_utf8(e.service.read(&e.admin, &e.brain.id, p).unwrap().bytes).unwrap();
    assert!(text.starts_with("---\npinned: true\n---\n# Note"), "{text}");

    // Whoever reads, lists or searches is told.
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    assert_eq!(note["pinned"], true);
    assert!(note.get("archived").is_none() && note.get("notice").is_none(), "{note}");
    let listed = e.call(ADMIN, "list_directory", json!({ "brain": b, "path": "Clients/Leroux" })).await.ok();
    assert_eq!(listed["entries"][0]["pinned"], true, "{listed}");
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    let pinned: Vec<&Value> =
        found["results"].as_array().unwrap().iter().filter(|r| r["pinned"] == true).collect();
    assert_eq!(pinned.len(), 1, "{found}");
    assert_eq!(pinned[0]["path"], p);

    // Neither archived nor replaced, and a rewrite cannot drop the pin.
    for args in [
        json!({ "brain": b, "path": p }),
        json!({ "brain": b, "path": p, "superseded_by": "Finance/budget.md" }),
    ] {
        let err = e.call(ADMIN, "archive_note", args.clone()).await.err();
        assert!(err.starts_with("error-pinned"), "{args}: {err}");
    }
    for content in ["# Note\n\nRewritten.\n", "---\npinned: true\narchived: true\n---\n# Note\n"] {
        let err =
            e.call(ADMIN, "write_note", json!({ "brain": b, "path": p, "content": content })).await.err();
        assert!(err.starts_with("error-pinned") && err.contains("`pinned: false`"), "{err}");
    }
    let kept = "---\npinned: true\n---\n# Note\n\nLeroux likes zebras, still.\n";
    e.call(ADMIN, "write_note", json!({ "brain": b, "path": p, "content": kept })).await.ok();
    // Nor can an edit or an addition, while changes that keep the pin go through.
    for (old, new) in [
        ("pinned: true\n", ""),
        ("pinned: true", "pinned: false"),
        ("pinned: true", "pinned: true\narchived: true"),
    ] {
        let args = json!({ "brain": b, "path": p, "old_text": old, "new_text": new });
        let err = e.call(ADMIN, "edit_note", args.clone()).await.err();
        assert!(err.starts_with("error-pinned") && err.contains("`pinned: false`"), "{args}: {err}");
    }
    let bare = "Clients/Leroux/bare.md";
    e.call(ADMIN, "write_note", json!({ "brain": b, "path": bare, "content": "---\npinned: true\n" }))
        .await
        .ok();
    e.call(ADMIN, "append_note", json!({ "brain": b, "path": bare, "content": "---\nBody\n" })).await.ok();
    let pinned_now = e.call(ADMIN, "read_note", json!({ "brain": b, "path": bare })).await.ok();
    assert_eq!(pinned_now["pinned"], true, "{pinned_now}");
    let err = e
        .call(ADMIN, "edit_note", json!({ "brain": b, "path": bare, "old_text": "---\nBody", "new_text": "archived: true\n---\nBody" }))
        .await
        .err();
    assert!(err.starts_with("error-pinned"), "{err}");
    let stored = |path: &'static str| {
        String::from_utf8(e.service.read(&e.admin, &e.brain.id, path).unwrap().bytes).unwrap()
    };
    assert_eq!(stored(p), kept);
    e.call(ADMIN, "edit_note", json!({ "brain": b, "path": p, "old_text": "still", "new_text": "still" }))
        .await
        .ok();
    e.call(ADMIN, "append_note", json!({ "brain": b, "path": p, "content": "More.\n" })).await.ok();
    assert_eq!(stored(p), format!("{kept}More.\n"));
    e.call(ADMIN, "edit_note", json!({ "brain": b, "path": p, "old_text": "More.\n", "new_text": "" }))
        .await
        .ok();

    // Not deleted, alone or with its folder; moved, it stays pinned.
    for path in [p, "Clients/Leroux", "Clients"] {
        let err = e.call(ADMIN, "delete_path", json!({ "brain": b, "path": path })).await.err();
        assert!(err.starts_with("error-pinned"), "{path}: {err}");
    }
    assert_eq!(stored(p), kept);
    e.call(ADMIN, "delete_path", json!({ "brain": b, "path": bare })).await.err();
    e.call(ADMIN, "archive_note", json!({ "brain": b, "path": bare, "pinned": false })).await.ok();
    e.call(ADMIN, "delete_path", json!({ "brain": b, "path": bare })).await.ok();
    let moved = "Clients/Leroux/moved.md";
    e.call(ADMIN, "move_path", json!({ "brain": b, "from": p, "to": moved })).await.ok();
    assert_eq!(e.call(ADMIN, "read_note", json!({ "brain": b, "path": moved })).await.ok()["pinned"], true);
    e.call(ADMIN, "move_path", json!({ "brain": b, "from": moved, "to": p })).await.ok();
    // A passage of a pinned note can be archived.
    let passage = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "text": "still" })).await.ok();
    assert_eq!(passage["scope"], "passage");
    // `pinned` is an action of its own.
    for args in [
        json!({ "brain": b, "path": p, "pinned": false, "archived": true }),
        json!({ "brain": b, "path": p, "pinned": true, "text": "zebras" }),
        json!({ "brain": b, "path": p, "pinned": true, "superseded_by": "Finance/budget.md" }),
    ] {
        let err = e.call(ADMIN, "archive_note", args.clone()).await.err();
        assert!(err.starts_with("error-invalid"), "{args}: {err}");
    }

    let back = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "pinned": false })).await.ok();
    assert_eq!(back["pinned"], false);
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    assert!(note.get("pinned").is_none(), "{note}");
    e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p })).await.ok();
    // An archived note is restored before it is pinned.
    let err = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "pinned": true })).await.err();
    assert!(err.starts_with("error-pin-archived"), "{err}");
}

#[tokio::test]
async fn a_superseded_note_points_its_reader_to_the_new_one() {
    let e = env().await;
    let b = e.brain();
    let old = "Clients/Leroux/note.md";
    let new = "Clients/Martin/brief.md";

    let done =
        e.call(ADMIN, "archive_note", json!({ "brain": b, "path": old, "superseded_by": new })).await.ok();
    assert_eq!(done["superseded_by"], new);
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": old })).await.ok();
    assert_eq!(note["superseded_by"], new);
    assert!(note["notice"].as_str().unwrap().contains(new), "{note}");
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras" })).await.ok();
    assert_eq!(Env::paths(&found, "results"), ["Finance/budget.md"]);

    // A reader who cannot see the new note is not told where it is.
    let done = e
        .call(ADMIN, "archive_note", json!({ "brain": b, "path": old, "superseded_by": "Finance/budget.md" }))
        .await
        .ok();
    assert_eq!(done["superseded_by"], "Finance/budget.md");
    let note = e.call(CLIENTS_RO, "read_note", json!({ "brain": b, "path": old })).await.ok();
    assert!(note.get("superseded_by").is_none(), "{note}");
    assert_eq!(note["archived"], true);
    assert!(!note["notice"].as_str().unwrap().contains("Finance"), "{note}");

    for (args, code) in [
        (json!({ "brain": b, "path": old, "superseded_by": old }), "error-supersede-target"),
        (json!({ "brain": b, "path": old, "superseded_by": "nope.md" }), "error-not-found"),
        (json!({ "brain": b, "path": old, "superseded_by": new, "text": "zebras" }), "error-invalid"),
        (json!({ "brain": b, "path": old, "superseded_by": new, "archived": false }), "error-invalid"),
    ] {
        let err = e.call(ADMIN, "archive_note", args.clone()).await.err();
        assert!(err.starts_with(code), "{args}: {err}");
    }

    // Restoring is one action: the mark goes away.
    e.call(ADMIN, "archive_note", json!({ "brain": b, "path": old, "archived": false })).await.ok();
    let text = String::from_utf8(e.service.read(&e.admin, &e.brain.id, old).unwrap().bytes).unwrap();
    assert_eq!(text, "# Note\n\nLeroux likes zebras & <tags>.\n");
}

#[tokio::test]
async fn archived_passages_are_left_out_of_reads_and_search_and_never_lost() {
    let e = env().await;
    let b = e.brain();
    let p = "Projects/plan.md";
    let text = "# Plan\n\n## Now\n\nShip the walrus release.\n\n## Before\n\nThe ocelot plan was dropped.\n\n## Later\n\nThink about narwhals.\n";
    e.call(ADMIN, "write_note", json!({ "brain": b, "path": p, "content": text })).await.ok();

    let done =
        e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "section": "Before" })).await.ok();
    assert_eq!(done["scope"], "passage");
    let stored = String::from_utf8(e.service.read(&e.admin, &e.brain.id, p).unwrap().bytes).unwrap();
    assert!(stored.contains("<!-- memex:archived -->\n## Before"), "{stored}");
    assert!(stored.contains("The ocelot plan was dropped."), "{stored}");

    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    let content = note["content"].as_str().unwrap();
    assert!(!content.contains("ocelot") && !content.contains("memex:archived"), "{content}");
    assert!(content.contains("walrus") && content.contains("narwhals"), "{content}");
    assert_eq!(note["archived_passages"], 1);
    assert!(note["archived_notice"].as_str().unwrap().contains("include_archived"), "{note}");
    assert!(note.get("archived").is_none(), "{note}");
    let outline = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p, "outline": true })).await.ok();
    let headings: Vec<&str> =
        outline["outline"].as_array().unwrap().iter().map(|h| h["heading"].as_str().unwrap()).collect();
    assert_eq!(headings, ["Plan", "Now", "Later"]);
    let full =
        e.call(ADMIN, "read_note", json!({ "brain": b, "path": p, "include_archived": true })).await.ok();
    assert_eq!(full["content"], stored);
    assert!(full.get("archived_passages").is_none(), "{full}");

    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "ocelot" })).await.ok();
    assert_eq!(found["results"], json!([]));
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "walrus" })).await.ok();
    assert_eq!(Env::paths(&found, "results"), [p]);
    let found = e
        .call(ADMIN, "search", json!({ "brain": b, "query": "ocelot", "include_archived": true }))
        .await
        .ok();
    assert_eq!(Env::paths(&found, "results"), [p]);

    // A rewrite made from what `read_note` returned would delete the passage: refused.
    let err = e
        .call(
            ADMIN,
            "write_note",
            json!({ "brain": b, "path": p, "content": content, "expected_hash": note["hash"] }),
        )
        .await
        .err();
    assert!(err.starts_with("error-archived-passages"), "{err}");
    assert_eq!(e.service.read(&e.admin, &e.brain.id, p).unwrap().meta.hash, note["hash"].as_str().unwrap());
    // The other writing tools work on the whole note and keep it.
    e.call(ADMIN, "edit_note", json!({ "brain": b, "path": p, "old_text": "walrus", "new_text": "seal" }))
        .await
        .ok();
    e.call(ADMIN, "append_note", json!({ "brain": b, "path": p, "content": "Done.\n" })).await.ok();
    let stored = String::from_utf8(e.service.read(&e.admin, &e.brain.id, p).unwrap().bytes).unwrap();
    assert!(stored.contains("The ocelot plan was dropped.") && stored.contains("seal"), "{stored}");
    // So does a rewrite that keeps the passage.
    let rewritten = stored.replace("narwhals", "belugas");
    e.call(ADMIN, "write_note", json!({ "brain": b, "path": p, "content": rewritten })).await.ok();

    // A passage is archived by a text it holds, and restored the same way.
    e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "text": "Think about belugas." }))
        .await
        .ok();
    let note = e.call(ADMIN, "read_note", json!({ "brain": b, "path": p })).await.ok();
    assert_eq!(note["archived_passages"], 2);
    let err = e.call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "text": "nowhere" })).await.err();
    assert!(err.starts_with("error-no-match"), "{err}");
    let err = e
        .call(ADMIN, "archive_note", json!({ "brain": b, "path": p, "text": "seal", "archived": false }))
        .await
        .err();
    assert!(err.starts_with("error-not-archived"), "{err}");
    for args in [
        json!({ "brain": b, "path": p, "text": "ocelot", "archived": false }),
        json!({ "brain": b, "path": p, "text": "belugas", "archived": false }),
    ] {
        e.call(ADMIN, "archive_note", args).await.ok();
    }
    let stored = String::from_utf8(e.service.read(&e.admin, &e.brain.id, p).unwrap().bytes).unwrap();
    assert_eq!(stored, text.replace("walrus", "seal").replace("narwhals", "belugas") + "Done.\n");
    let found = e.call(ADMIN, "search", json!({ "brain": b, "query": "ocelot" })).await.ok();
    assert_eq!(Env::paths(&found, "results"), [p]);
}

/// `folder` makes the notes of one folder the only candidates: they are
/// returned even when more notes than a search considers match better
/// elsewhere, and the budget is spent on them alone.
#[tokio::test]
async fn search_can_be_limited_to_a_folder() {
    let e = env().await;
    let b = e.brain();
    for i in 0..160 {
        let text = b"# Zebras\n\nzebras zebras zebras\n".to_vec();
        e.service
            .write(&e.admin, &e.brain.id, &format!("Archive/{i:03}.md"), text, WriteMode::Overwrite)
            .unwrap();
    }
    let schema = e.rpc(ADMIN, "tools/list", json!({})).await["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "search")
        .unwrap()["inputSchema"]
        .clone();
    assert!(schema["properties"]["folder"]["description"].as_str().unwrap().len() < 120, "{schema}");
    assert_eq!(schema["required"], json!(["brain", "query"]));

    for semantic in [false, true] {
        if semantic {
            enable_semantic(&e);
        }
        let mode = if semantic { "hybrid" } else { "keyword" };
        let everywhere = e
            .call(ADMIN, "search", json!({ "brain": b, "query": "zebras", "limit": 50, "max_tokens": 20000 }))
            .await
            .ok();
        assert_eq!(
            (everywhere["mode"].as_str(), everywhere["results"].as_array().unwrap().len()),
            (Some(mode), 50)
        );
        assert!(Env::paths(&everywhere, "results").iter().all(|p| p.starts_with("Archive/")), "{mode}");

        let args = json!({ "brain": b, "query": "zebras", "folder": "Clients" });
        let found = e.call(ADMIN, "search", args).await.ok();
        assert_eq!(found["mode"], mode);
        assert_eq!(Env::paths(&found, "results"), ["Clients/Leroux/note.md"], "{mode}");
        assert_eq!(found["truncated"], false);
        let args = json!({ "brain": b, "query": "zebras", "folder": "/Clients/Leroux/", "max_tokens": 200 });
        let found = e.call(ADMIN, "search", args).await.ok();
        assert_eq!(Env::paths(&found, "results"), ["Clients/Leroux/note.md"], "{mode}");
        // No folder, or an empty one: the whole brain.
        let args = json!({ "brain": b, "query": "zebras", "folder": "", "limit": 3 });
        assert_eq!(e.call(ADMIN, "search", args).await.ok()["results"].as_array().unwrap().len(), 3);

        // The cap of the client still applies, and a folder outside of it
        // answers like one that does not exist.
        let args = |folder: &str| json!({ "brain": b, "query": "zebras", "folder": folder });
        let capped = e.call(CLIENTS_RO, "search", args("Clients")).await.ok();
        assert_eq!(Env::paths(&capped, "results"), ["Clients/Leroux/note.md"], "{mode}");
        let hidden = e.call(CLIENTS_RO, "search", args("Finance")).await.ok();
        let missing = e.call(CLIENTS_RO, "search", args("Nowhere")).await.ok();
        assert_eq!(hidden, missing, "{mode}");
        assert_eq!(hidden["results"], json!([]), "{mode}");
        assert_eq!(e.call(CLIENTS_RO, "search", args("Archive")).await.ok(), missing, "{mode}");
        for folder in ["Client", "clients", "Clients/Leroux/note.md"] {
            assert_eq!(
                e.call(ADMIN, "search", args(folder)).await.ok()["results"],
                json!([]),
                "{mode} {folder}"
            );
        }
    }
    let err = e.call(ADMIN, "search", json!({ "brain": b, "query": "zebras", "folder": "../x" })).await.err();
    assert!(err.starts_with("error-path-invalid"), "{err}");
}
