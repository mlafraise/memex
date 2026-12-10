//! The description of the REST API: `GET /api/v1/openapi.json` (OpenAPI
//! 3.1) and `GET /api/v1/docs`, a page that needs nothing but itself.
//!
//! Both come from the one table below, and a test compares that table
//! with the routes the server declares: a route added without a line
//! here, or a line left behind by a route that went away, fails the
//! build. The description is the same on every instance and says nothing
//! the public documentation does not: it is served without a session.
//!
//! What is precise: every path and method, who may call it, and the
//! bodies of the integration endpoints. The other bodies are described as
//! JSON objects and documented in `docs/api.md`.

use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};

/// Who may call an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Auth {
    /// Anyone; no session is read (or it is optional).
    Public,
    /// A signed-in person (session cookie or app token). API keys and AI
    /// clients are refused.
    Person,
    /// A signed-in administrator. API keys and AI clients are refused.
    Admin,
    /// Whoever holds rights on the brain: a person, an AI client within
    /// its consent, or an API key with a `notes:` scope within its grants.
    Notes,
    /// A signed-in person, or an API key with this scope.
    Scope(&'static str),
}

pub struct Op {
    pub method: &'static str,
    /// As axum declares it, under `/api/v1`.
    pub path: &'static str,
    pub tag: &'static str,
    pub auth: Auth,
    pub summary: &'static str,
}

const fn op(
    method: &'static str,
    path: &'static str,
    tag: &'static str,
    auth: Auth,
    summary: &'static str,
) -> Op {
    Op { method, path, tag, auth, summary }
}

use Auth::{Admin, Notes, Person, Public, Scope};

/// Every operation under `/api/v1`.
pub const OPS: &[Op] = &[
    op("GET", "/openapi.json", "meta", Public, "This description, as OpenAPI 3.1."),
    op("GET", "/docs", "meta", Public, "This description, as a page."),
    op("GET", "/status", "session", Public, "What the sign-in screens need to know about the instance."),
    op("POST", "/auth/bootstrap", "session", Public, "First-time setup: creates the first administrator with the setup key."),
    op("POST", "/auth/login", "session", Public, "Signs in with an e-mail address and a password; sets the session cookie."),
    op("POST", "/auth/logout", "session", Public, "Closes the session."),
    op("POST", "/auth/register", "session", Public, "Signs up, where the instance lets anyone do so."),
    op("POST", "/auth/verify/resend", "session", Public, "Sends the confirmation link of a sign-up again."),
    op("POST", "/auth/verify/{token}", "session", Public, "Confirms the e-mail address of an account, with the password the link stands for."),
    op("GET", "/me", "account", Person, "The signed-in account."),
    op("PATCH", "/me", "account", Person, "Changes the name, address or preferences of the account."),
    op("DELETE", "/me", "account", Person, "Deletes the account."),
    op("GET", "/me/usage", "account", Person, "What the account uses against its quotas."),
    op("POST", "/me/password", "account", Person, "Changes the password."),
    op("POST", "/me/recovery-key", "account", Person, "Makes the recovery key of the account; shown once."),
    op("POST", "/me/recovery-key/confirm", "account", Person, "Confirms the recovery key was written down."),
    op("GET", "/me/authorizations", "account", Person, "The AI clients the account has connected."),
    op("DELETE", "/me/authorizations/{id}", "account", Person, "Disconnects an AI client."),
    op("GET", "/me/notifications", "account", Person, "Notification preferences."),
    op("PUT", "/me/notifications", "account", Person, "Replaces the notification preferences."),
    op("GET", "/invite/{token}", "invitations", Public, "What an invitation offers."),
    op("POST", "/invite/{token}", "invitations", Public, "Accepts an invitation: creates the account and signs it in, or (open registration) answers 202 and sends a link to confirm the address first."),
    op("POST", "/password-reset", "session", Public, "Asks for a password-reset link."),
    op("GET", "/password-reset/{token}", "session", Public, "Whether a reset link is still valid."),
    op("POST", "/password-reset/{token}", "session", Public, "Sets a new password with a reset link."),
    op("GET", "/users", "users", Person, "The accounts the caller may see."),
    op("PATCH", "/users/{id}", "users", Admin, "Changes the role of an account, or disables it."),
    op("DELETE", "/users/{id}", "users", Admin, "Deletes an account."),
    op("POST", "/users/{id}/reset-link", "users", Admin, "Makes a password-reset link to hand over."),
    op("GET", "/invitations", "invitations", Person, "Invitations waiting to be accepted."),
    op(
        "POST",
        "/invitations",
        "invitations",
        Scope("invitations:create"),
        "Creates an invitation to folders the caller owns. A key invites no administrator and gives no more than it holds.",
    ),
    op("DELETE", "/invitations/{id}", "invitations", Person, "Withdraws an invitation."),
    op("GET", "/brains", "brains", Notes, "The brains the caller can open."),
    op("POST", "/brains", "brains", Notes, "Creates a brain. Refused to API keys and AI clients."),
    op("GET", "/brains/{brain}", "brains", Notes, "One brain, by id or slug."),
    op("PATCH", "/brains/{brain}", "brains", Notes, "Renames a brain (its owner)."),
    op("DELETE", "/brains/{brain}", "brains", Notes, "Deletes a brain (its owner)."),
    op("GET", "/brains/{brain}/tree", "notes", Notes, "The files and folders the caller can read."),
    op("GET", "/brains/{brain}/files/{*path}", "notes", Notes, "Reads a file."),
    op("PUT", "/brains/{brain}/files/{*path}", "notes", Notes, "Writes a file; the body is its content."),
    op("DELETE", "/brains/{brain}/files/{*path}", "notes", Notes, "Deletes a file or a folder."),
    op("POST", "/brains/{brain}/move", "notes", Notes, "Moves or renames a file or a folder."),
    op("POST", "/brains/{brain}/folders", "notes", Notes, "Creates a folder."),
    op("GET", "/brains/{brain}/history/{*path}", "notes", Notes, "The versions of a file."),
    op("GET", "/brains/{brain}/links/{*path}", "notes", Notes, "The links from and to a note."),
    op("GET", "/brains/{brain}/search", "notes", Notes, "Searches the notes the caller can read."),
    op("GET", "/brains/{brain}/graph", "notes", Notes, "The graph of links between notes."),
    op(
        "GET",
        "/brains/{brain}/changes",
        "changes",
        Notes,
        "Recent changes; with `since`, the change feed from a cursor, which `wait` turns into long polling.",
    ),
    op("POST", "/brains/{brain}/archive", "notes", Notes, "Archives notes, or restores them."),
    op("POST", "/brains/{brain}/archive/passage", "notes", Notes, "Archives a passage of a note, or restores it."),
    op("POST", "/brains/{brain}/supersede", "notes", Notes, "Marks a note as replaced by another."),
    op("POST", "/brains/{brain}/pin", "notes", Notes, "Pins notes, or unpins them."),
    op("GET", "/brains/{brain}/to-sort", "notes", Notes, "Notes left alone for long."),
    op("GET", "/brains/{brain}/grants", "sharing", Notes, "Who a brain is shared with (its owner)."),
    op("PUT", "/brains/{brain}/grants", "sharing", Notes, "Shares a folder with an account (its owner)."),
    op("DELETE", "/brains/{brain}/grants", "sharing", Notes, "Takes a folder back from an account (its owner)."),
    op("GET", "/brains/{brain}/shares", "sharing", Notes, "Shares waiting for their address to get an account."),
    op("DELETE", "/brains/{brain}/shares/{id}", "sharing", Notes, "Cancels a waiting share."),
    op("GET", "/brains/{brain}/export", "notes", Notes, "The files the caller can read, as a .tar.gz archive."),
    op("POST", "/brains/{brain}/encrypt", "brains", Notes, "Encrypts a brain, for good (its owner, in person)."),
    op(
        "POST",
        "/imports",
        "import",
        Notes,
        "Opens an import of existing notes, into a new brain or a folder; given the list of the files, answers with those to send.",
    ),
    op("GET", "/imports/{id}", "import", Notes, "The progress of an import and, once it is over, its report."),
    op("DELETE", "/imports/{id}", "import", Notes, "Gives an import up; what it wrote stays."),
    op("PUT", "/imports/{id}/files/{index}", "import", Notes, "Sends one file of the list (raw body, 50 MB at most)."),
    op(
        "POST",
        "/imports/{id}/zip",
        "import",
        Notes,
        "Sends a .zip archive as the raw body, imports it and closes the import.",
    ),
    op("POST", "/imports/{id}/finish", "import", Notes, "Writes what is left, closes the import and answers with the report."),
    op("GET", "/admin/settings", "administration", Admin, "The settings of the instance."),
    op("PATCH", "/admin/settings", "administration", Admin, "Changes settings of the instance."),
    op("GET", "/admin/audit", "administration", Admin, "The audit log."),
    op(
        "GET",
        "/admin/brains",
        "administration",
        Admin,
        "Every brain of the instance: its name and its owners, nothing of its content.",
    ),
    op("GET", "/admin/notify/providers", "administration", Admin, "The notification providers and their fields."),
    op("GET", "/admin/notify/channels", "administration", Admin, "The configured notification channels."),
    op("POST", "/admin/notify/channels", "administration", Admin, "Adds a notification channel."),
    op("PATCH", "/admin/notify/channels/{id}", "administration", Admin, "Changes a notification channel."),
    op("DELETE", "/admin/notify/channels/{id}", "administration", Admin, "Removes a notification channel."),
    op("POST", "/admin/notify/channels/{id}/test", "administration", Admin, "Sends a test message on a channel."),
    op("GET", "/admin/update", "administration", Admin, "The installed version and the update found, if any."),
    op("POST", "/admin/update/check", "administration", Admin, "Looks for an update now."),
    op("POST", "/admin/update/apply", "administration", Admin, "Installs the update found."),
    op("GET", "/admin/semantic", "administration", Admin, "The state of semantic search."),
    op("POST", "/admin/semantic", "administration", Admin, "Turns semantic search on or off."),
    op("POST", "/admin/semantic/reindex", "administration", Admin, "Rebuilds the semantic index."),
    op("POST", "/admin/semantic/purge", "administration", Admin, "Deletes the semantic index."),
    op("GET", "/sync/{brain}/snapshot", "sync", Notes, "Sync clients: every file with its hash."),
    op("GET", "/sync/{brain}/changes", "sync", Notes, "Sync clients: changes after a sequence number."),
    op("GET", "/sync/{brain}/blob", "sync", Notes, "Sync clients: a version of a file by hash."),
    op("POST", "/sync/{brain}/push", "sync", Notes, "Sync clients: sends local changes."),
    op("GET", "/api-keys", "integrations", Person, "The caller's API keys, without their secret."),
    op("POST", "/api-keys", "integrations", Person, "Creates an API key; the key is in the answer, once."),
    op("DELETE", "/api-keys/{id}", "integrations", Person, "Revokes an API key."),
    op(
        "POST",
        "/login-links",
        "integrations",
        Scope("login-links:create"),
        "Makes a link that signs an account in, once. Administrators only; a key, only for accounts it invited.",
    ),
    op("GET", "/webhooks", "integrations", Scope("webhooks:manage"), "The caller's outgoing webhooks, without their secret."),
    op(
        "POST",
        "/webhooks",
        "integrations",
        Scope("webhooks:manage"),
        "Creates an outgoing webhook on a folder the caller can read; the secret is in the answer, once.",
    ),
    op("DELETE", "/webhooks/{id}", "integrations", Scope("webhooks:manage"), "Deletes an outgoing webhook."),
    op("GET", "/oauth/consent", "oauth", Person, "What the consent screen of an AI client shows."),
    op("POST", "/oauth/consent", "oauth", Person, "Grants or refuses what an AI client asks for."),
    op("GET", "/events", "changes", Person, "The stream of events, as a WebSocket. API keys use the change feed instead."),
];

/// The path as OpenAPI writes it: a catch-all is a parameter like another.
fn openapi_path(path: &str) -> String {
    format!("/api/v1{}", path.replace("{*", "{"))
}

/// Names of the parameters in a path, catch-all marked.
fn path_params(path: &str) -> Vec<(String, bool)> {
    path.split('{')
        .skip(1)
        .filter_map(|part| part.split('}').next())
        .map(|name| (name.trim_start_matches('*').to_string(), name.starts_with('*')))
        .collect()
}

fn auth_text(auth: Auth) -> String {
    match auth {
        Public => "No session needed.".into(),
        Person => "A signed-in person. API keys and AI clients are refused.".into(),
        Admin => "A signed-in administrator. API keys and AI clients are refused.".into(),
        Notes => {
            "A signed-in person, an AI client within its consent, or an API key with a `notes:` scope within \
                  its folders. Managing the brain itself is refused to keys and AI clients."
                .into()
        }
        Scope(scope) => format!("A signed-in person, or an API key with the scope `{scope}`."),
    }
}

fn security(auth: Auth) -> Value {
    match auth {
        Public => json!([]),
        Person | Admin => json!([{ "session": [] }]),
        Notes => json!([{ "session": [] }, { "apiKey": [] }, { "oauth": [] }]),
        Scope(_) => json!([{ "session": [] }, { "apiKey": [] }]),
    }
}

/// Bodies and parameters of the operations an integration calls.
fn details(method: &str, path: &str) -> (Option<Value>, Vec<Value>) {
    let string = || json!({ "type": "string" });
    let query = |name: &str, schema: Value, description: &str| json!({ "name": name, "in": "query", "required": false, "schema": schema, "description": description });
    let grant = json!({
        "type": "object",
        "required": ["brain_id", "path", "level"],
        "properties": {
            "brain_id": string(),
            "path": { "type": "string", "description": "A folder; empty for the whole brain." },
            "level": { "type": "string", "enum": ["read", "editor"] }
        }
    });
    match (method, path) {
        ("POST", "/api-keys") => (
            Some(json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": string(),
                    "scopes": { "type": "array", "items": { "type": "string", "enum": memex_auth::apikeys::SCOPES } },
                    "grants": { "type": "array", "items": grant }
                }
            })),
            vec![],
        ),
        ("POST", "/login-links") => (
            Some(json!({
                "type": "object",
                "required": ["user"],
                "properties": {
                    "user": { "type": "string", "description": "Id or e-mail address of the account." },
                    "redirect": { "type": "string", "description": "A path of this instance; `/` when absent." },
                    "ttl_seconds": { "type": "integer", "minimum": 1, "maximum": 600, "default": 60 }
                }
            })),
            vec![],
        ),
        ("POST", "/webhooks") => (
            Some(json!({
                "type": "object",
                "required": ["url", "brain_id"],
                "properties": {
                    "url": { "type": "string", "format": "uri", "description": "A public https URL." },
                    "brain_id": string(),
                    "path": { "type": "string", "description": "A folder; empty for the whole brain." },
                    "secret": { "type": "string", "minLength": 16, "maxLength": 200 }
                }
            })),
            vec![],
        ),
        ("GET", "/brains/{brain}/changes") => (
            None,
            vec![
                query("since", json!({ "type": "integer" }), "The cursor of a previous answer (0 to start)."),
                query(
                    "wait",
                    json!({ "type": "integer", "maximum": 30 }),
                    "With `since`: seconds to wait for a change.",
                ),
                query("limit", json!({ "type": "integer" }), "The most changes to return."),
            ],
        ),
        ("PUT", "/brains/{brain}/files/{*path}") => (Some(Value::Null), vec![]),
        ("POST", "/imports") => (
            Some(json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Name of the source: the folder, or the archive without `.zip`. The new brain, or the folder made in the existing one, is named after it." },
                    "brain": { "type": "string", "description": "Id or address of the brain to import into; a new brain when absent." },
                    "folder": { "type": "string", "description": "A folder of that brain; its root when absent." },
                    "files": {
                        "type": "array",
                        "description": "What the source holds, paths relative to it. Absent when an archive follows.",
                        "items": {
                            "type": "object",
                            "required": ["path"],
                            "properties": { "path": string(), "size": { "type": "integer" } }
                        }
                    },
                    "hidden": { "type": "integer", "description": "Hidden files already left out of `files`, for the report." }
                }
            })),
            vec![],
        ),
        ("PUT", "/imports/{id}/files/{index}") | ("POST", "/imports/{id}/zip") => (Some(Value::Null), vec![]),
        ("POST", "/imports/{id}/finish") => (None, vec![]),
        ("POST" | "PUT" | "PATCH", _) => (Some(json!({ "type": "object" })), vec![]),
        _ => (None, vec![]),
    }
}

/// The OpenAPI document.
pub fn document() -> Value {
    let mut paths = Map::new();
    for op in OPS {
        let mut parameters: Vec<Value> = path_params(op.path)
            .into_iter()
            .map(|(name, rest)| {
                let description = if rest { "The rest of the path; may hold `/`." } else { "" };
                json!({ "name": name, "in": "path", "required": true, "schema": { "type": "string" }, "description": description })
            })
            .collect();
        let (body, query) = details(op.method, op.path);
        parameters.extend(query);
        let id =
            format!("{}{}", op.method.to_lowercase(), op.path.replace(['/', '{', '}', '*', '-', '.'], "_"));
        let mut operation = json!({
            "operationId": id,
            "tags": [op.tag],
            "summary": op.summary,
            "description": auth_text(op.auth),
            "security": security(op.auth),
            "parameters": parameters,
            "responses": {
                "2XX": { "description": "Done. JSON unless the operation says otherwise." },
                "4XX": {
                    "description": "Refused.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                }
            }
        });
        match body {
            Some(Value::Null) => {
                operation["requestBody"] = json!({ "content": { "application/octet-stream": {} } });
            }
            Some(schema) => {
                operation["requestBody"] = json!({ "content": { "application/json": { "schema": schema } } });
            }
            None => {}
        }
        let entry = paths.entry(openapi_path(op.path)).or_insert_with(|| json!({}));
        entry[op.method.to_lowercase()] = operation;
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Memex REST API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Every path and method of the REST API and who may call each. Bodies and answers are \
                            documented in docs/api.md of the project. Errors are `{\"error\": {\"code\", \"kind\", \
                            \"message\"}}`; a brain or a note the caller may not see answers 404, as if absent."
        },
        "servers": [{ "url": "/" }],
        "paths": paths,
        "components": {
            "securitySchemes": {
                "session": { "type": "apiKey", "in": "cookie", "name": "memex_session" },
                "apiKey": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "An API key (`mx_…`), where the instance turned them on."
                },
                "oauth": { "type": "http", "scheme": "bearer", "description": "The access token of an AI client." }
            },
            "schemas": {
                "Error": {
                    "type": "object",
                    "properties": {
                        "error": {
                            "type": "object",
                            "properties": {
                                "code": { "type": "string" },
                                "kind": { "type": "string" },
                                "message": { "type": "string" }
                            }
                        }
                    }
                }
            }
        }
    })
}

pub async fn json_document() -> Response {
    let mut res = Json(document()).into_response();
    res.headers_mut().insert(CACHE_CONTROL, "public, max-age=300".parse().expect("static header"));
    res
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The same table as a page: plain HTML and its own style, no script and
/// nothing fetched from anywhere.
pub async fn page() -> Response {
    let mut tags: Vec<&str> = Vec::new();
    for op in OPS {
        if !tags.contains(&op.tag) {
            tags.push(op.tag);
        }
    }
    let mut body = String::new();
    for tag in tags {
        body.push_str(&format!("<h2 id=\"{tag}\">{tag}</h2>"));
        for op in OPS.iter().filter(|op| op.tag == tag) {
            body.push_str(&format!(
                "<section><h3><span class=\"m {}\">{}</span> <code>{}</code></h3><p>{}</p><p class=\"who\">{}</p></section>",
                op.method.to_lowercase(),
                op.method,
                escape(&openapi_path(op.path)),
                escape(op.summary),
                escape(&auth_text(op.auth)),
            ));
        }
    }
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Memex REST API</title>\
         <style>body{{font:15px/1.5 system-ui,sans-serif;max-width:52rem;margin:2rem auto;padding:0 1rem;\
         color-scheme:light dark}}h2{{margin-top:2.5rem;text-transform:capitalize;border-bottom:1px solid #8884}}\
         h3{{font-size:1rem;margin:1.2rem 0 .2rem}}p{{margin:.1rem 0}}.who{{opacity:.7;font-size:.9em}}\
         .m{{display:inline-block;min-width:3.6rem;font:600 .8rem ui-monospace,monospace}}\
         .get{{color:#2a7}}.post{{color:#27c}}.put,.patch{{color:#b70}}.delete{{color:#c33}}</style></head>\
         <body><h1>Memex REST API</h1><p>Version {}. The same description for programs: \
         <a href=\"/api/v1/openapi.json\">openapi.json</a>. Authenticate with the session cookie, or with \
         <code>Authorization: Bearer mx_…</code> where the instance turned API keys on.</p>{body}</body></html>",
        env!("CARGO_PKG_VERSION")
    );
    let mut res = html.into_response();
    let h = res.headers_mut();
    h.insert(CONTENT_TYPE, "text/html; charset=utf-8".parse().expect("static header"));
    h.insert(CACHE_CONTROL, "public, max-age=300".parse().expect("static header"));
    h.insert(
        CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
            .parse()
            .expect("static header"),
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The `(method, path)` of every `.route(…)` in the body of `function`.
    fn declared(source: &str, function: &str) -> Vec<(String, String)> {
        let start =
            source.find(&format!("pub fn {function}(")).unwrap_or_else(|| panic!("{function} not found"));
        let body = &source[start..start + source[start..].find("\n}\n").expect("end of the function")];
        let mut found = Vec::new();
        let mut rest = body;
        while let Some(at) = rest.find(".route(") {
            rest = &rest[at + ".route(".len()..];
            let mut depth = 1;
            let end = rest
                .char_indices()
                .find(|(_, c)| {
                    depth += (*c == '(') as i32 - (*c == ')') as i32;
                    depth == 0
                })
                .map(|(i, _)| i)
                .expect("a closed call");
            let call = &rest[..end];
            let path = call.split('"').nth(1).expect("a path").to_string();
            let handlers = &call[call.find(&path).unwrap() + path.len()..];
            let mut any = false;
            for method in ["get", "post", "put", "patch", "delete"] {
                let called = handlers.match_indices(&format!("{method}(")).any(|(i, _)| {
                    // `get(` and not the end of another word.
                    i == 0
                        || !handlers.as_bytes()[i - 1].is_ascii_alphanumeric()
                            && handlers.as_bytes()[i - 1] != b'_'
                });
                if called {
                    any = true;
                    found.push((method.to_uppercase(), path.clone()));
                }
            }
            assert!(any, "no method understood in the route {path}");
        }
        assert!(!found.is_empty(), "{function} declares no route");
        found
    }

    #[test]
    fn every_route_is_described_and_nothing_else_is() {
        let mut routes = BTreeSet::new();
        for (source, function) in [
            (include_str!("routes/accounts.rs"), "routes"),
            (include_str!("routes/brains.rs"), "routes"),
            (include_str!("routes/import.rs"), "routes"),
            (include_str!("routes/admin.rs"), "routes"),
            (include_str!("routes/semantic.rs"), "routes"),
            (include_str!("routes/sync.rs"), "routes"),
            (include_str!("routes/integrations.rs"), "routes"),
            (include_str!("routes/oauth.rs"), "consent_routes"),
            // The routes `app` adds itself, events and this description.
            (include_str!("lib.rs"), "app"),
        ] {
            routes.extend(declared(source, function));
        }
        // `app` also declares `/health`, outside `/api/v1`.
        routes.remove(&("GET".to_string(), "/health".to_string()));
        let described: BTreeSet<(String, String)> =
            OPS.iter().map(|op| (op.method.to_string(), op.path.to_string())).collect();
        assert_eq!(described.len(), OPS.len(), "an operation is described twice");
        let missing: Vec<_> = routes.difference(&described).collect();
        let stale: Vec<_> = described.difference(&routes).collect();
        assert!(missing.is_empty(), "routes without a line in openapi.rs: {missing:?}");
        assert!(stale.is_empty(), "lines of openapi.rs without a route: {stale:?}");
        assert!(routes.len() > 80, "the scan of the sources found too little: {}", routes.len());
    }

    #[test]
    fn the_document_is_well_formed() {
        let doc = document();
        assert_eq!(doc["openapi"], "3.1.0");
        let mut ids = BTreeSet::new();
        let mut operations = 0;
        for (path, item) in doc["paths"].as_object().unwrap() {
            assert!(path.starts_with("/api/v1/") && !path.contains('*'), "{path}");
            for (method, operation) in item.as_object().unwrap() {
                operations += 1;
                assert!(
                    ids.insert(operation["operationId"].as_str().unwrap().to_string()),
                    "{method} {path}"
                );
                // Every `{name}` of the path is a declared parameter.
                let declared: Vec<&str> = operation["parameters"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|p| p["in"] == "path")
                    .map(|p| p["name"].as_str().unwrap())
                    .collect();
                assert_eq!(declared.len(), path.matches('{').count(), "{method} {path}");
                assert!(declared.iter().all(|name| path.contains(&format!("{{{name}}}"))), "{method} {path}");
                for scheme in operation["security"].as_array().unwrap() {
                    for name in scheme.as_object().unwrap().keys() {
                        assert!(doc["components"]["securitySchemes"].get(name).is_some(), "{name}");
                    }
                }
            }
        }
        assert_eq!(operations, OPS.len());
        // What integrations call is described precisely.
        let key = &doc["paths"]["/api/v1/api-keys"]["post"];
        assert_eq!(key["security"], json!([{ "session": [] }]));
        let scopes = &key["requestBody"]["content"]["application/json"]["schema"]["properties"]["scopes"];
        assert_eq!(scopes["items"]["enum"].as_array().unwrap().len(), memex_auth::apikeys::SCOPES.len());
        let links = &doc["paths"]["/api/v1/login-links"]["post"];
        assert!(links["description"].as_str().unwrap().contains("login-links:create"));
    }
}
