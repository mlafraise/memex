//! Integration features: API keys, login links, framing. Each is off
//! unless the instance turns it on, which the first test of each shows.

use super::*;
use crate::Integrations;

fn on() -> ApiOptions {
    ApiOptions {
        integrations: Integrations { api_keys: true, login_links: true, ..Default::default() },
        ..Default::default()
    }
}

/// A client that sends nothing but what each request is given.
fn bare() -> Client {
    Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

async fn code_of(res: reqwest::Response) -> String {
    let v: Value = res.json().await.unwrap();
    v["error"]["code"].as_str().unwrap_or_default().to_string()
}

async fn new_key(s: &Server, c: &Client, name: &str, scopes: &[&str], grants: Value) -> (String, String) {
    let res = c
        .post(s.api("/api-keys"))
        .json(&json!({"name": name, "scopes": scopes, "grants": grants}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let v: Value = res.json().await.unwrap();
    (v["id"].as_str().unwrap().to_string(), v["key"].as_str().unwrap().to_string())
}

async fn get_with(s: &Server, key: &str, path: &str) -> reqwest::Response {
    bare().get(s.api(path)).bearer_auth(key).send().await.unwrap()
}

async fn put_with(s: &Server, key: &str, brain: &str, path: &str, body: &str) -> StatusCode {
    bare()
        .put(s.api(&format!("/brains/{brain}/files/{path}")))
        .bearer_auth(key)
        .body(body.to_string())
        .send()
        .await
        .unwrap()
        .status()
}

async fn user_id(s: &Server, c: &Client) -> String {
    let me: Value = c.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    me["user"]["id"].as_str().unwrap().to_string()
}

// ----- A. API keys ---------------------------------------------------------

#[tokio::test]
async fn api_keys_are_off_unless_the_instance_turns_them_on() {
    let s = server().await;
    let admin = s.admin().await;
    let res = admin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "CI", "scopes": ["notes:read"], "grants": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-api-keys-disabled");
    let v: Value = admin.get(s.api("/api-keys")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["enabled"], false);
    assert_eq!(v["api_keys"], json!([]));
    // Even a key that exists in the database is nobody here.
    let me = s.state.svc.store.get_user(&user_id(&s, &admin).await).unwrap().unwrap();
    let (_, secret) =
        memex_auth::apikeys::create(&s.state.svc.store, &me, "old", &["notes:read".to_string()], vec![])
            .unwrap();
    assert_eq!(get_with(&s, &secret, "/brains").await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(get_with(&s, "mx_nothing", "/brains").await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_key_acts_within_its_grants_and_scopes() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agency").await;
    s.put(&admin, &b, "Clients/a.md", "alpha").await;
    s.put(&admin, &b, "Finance/f.md", "secret").await;

    let grants = json!([{"brain_id": b, "path": "Clients", "level": "editor"}]);
    let (_, reader) = new_key(&s, &admin, "Reader", &["notes:read"], grants.clone()).await;
    let (writer_id, writer) = new_key(&s, &admin, "Importer", &["notes:write"], grants.clone()).await;
    assert!(reader.starts_with("mx_") && reader.len() == 46);

    // The list never holds a secret.
    let listed = admin.get(s.api("/api-keys")).send().await.unwrap().text().await.unwrap();
    assert!(listed.contains("Importer") && !listed.contains(&writer) && !listed.contains(&reader[3..]));
    // Nor does the database: only the digest.
    let stored = s.state.svc.store.get_api_key(&writer_id).unwrap().unwrap();
    assert!(!format!("{stored:?}").contains(&writer[3..]));

    // Reading: the folder of the grant, nothing else, even for an
    // administrator's key.
    let res = get_with(&s, &reader, &format!("/brains/{b}/files/Clients/a.md")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.text().await.unwrap(), "alpha");
    assert_eq!(get_with(&s, &reader, &format!("/brains/{b}/files/Finance/f.md")).await.status(), 404);
    let tree: Value = get_with(&s, &reader, &format!("/brains/{b}/tree")).await.json().await.unwrap();
    let paths: Vec<&str> =
        tree["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Clients", "Clients/a.md"]);
    let hits: Value =
        get_with(&s, &reader, &format!("/brains/{b}/search?q=secret")).await.json().await.unwrap();
    assert_eq!(hits["hits"], json!([]));

    // Writing takes the scope, and stays inside the grant.
    assert_eq!(put_with(&s, &reader, &b, "Clients/new.md", "x").await, StatusCode::FORBIDDEN);
    assert_eq!(put_with(&s, &writer, &b, "Clients/new.md", "x").await, StatusCode::OK);
    assert_eq!(put_with(&s, &writer, &b, "Finance/new.md", "x").await, StatusCode::NOT_FOUND);

    // The history names the key; the audit log has its creation, and
    // never the key itself.
    let h: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Clients/new.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(h["changes"][0]["via"], "api");
    assert_eq!(h["changes"][0]["client"], "Importer");
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    let entries = audit["entries"].as_array().unwrap();
    assert!(entries
        .iter()
        .any(|e| e["action"] == "api_key.created" && e["detail"].as_str().unwrap().contains("Importer")));
    assert!(!audit.to_string().contains(&writer[3..]));

    // What a key never does, whoever made it: create or delete brains,
    // change rights, make keys, read accounts or settings, listen to the
    // event stream, speak MCP.
    let refused = |res: reqwest::Response| assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let c = bare();
    refused(c.post(s.api("/brains")).bearer_auth(&writer).json(&json!({"name": "X"})).send().await.unwrap());
    refused(c.delete(s.api(&format!("/brains/{b}"))).bearer_auth(&writer).send().await.unwrap());
    refused(get_with(&s, &writer, &format!("/brains/{b}/grants")).await);
    refused(get_with(&s, &writer, "/api-keys").await);
    refused(
        c.post(s.api("/api-keys"))
            .bearer_auth(&writer)
            .json(&json!({"name": "more", "scopes": ["notes:read"]}))
            .send()
            .await
            .unwrap(),
    );
    refused(get_with(&s, &writer, "/users").await);
    refused(get_with(&s, &writer, "/admin/settings").await);
    refused(get_with(&s, &writer, "/admin/audit").await);
    refused(
        c.post(s.api("/invitations"))
            .bearer_auth(&writer)
            .json(&json!({"role": "guest"}))
            .send()
            .await
            .unwrap(),
    );
    refused(
        c.post(s.api("/login-links")).bearer_auth(&writer).json(&json!({"user": "x"})).send().await.unwrap(),
    );
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut ws =
        format!("{}/api/v1/events", s.url.replace("http://", "ws://")).into_client_request().unwrap();
    ws.headers_mut().insert("authorization", format!("Bearer {writer}").parse().unwrap());
    assert!(tokio_tungstenite::connect_async(ws).await.is_err());
    let mcp = c
        .post(format!("{}/mcp", s.url))
        .bearer_auth(&writer)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(mcp.status(), StatusCode::UNAUTHORIZED);

    // Bad requests: unknown scope, owner-level grant, a brain that does
    // not exist, no scope at all.
    for body in [
        json!({"name": "k", "scopes": ["everything"]}),
        json!({"name": "k", "scopes": []}),
        json!({"name": "", "scopes": ["notes:read"]}),
        json!({"name": "k", "scopes": ["notes:write"], "grants": [{"brain_id": b, "path": "", "level": "owner"}]}),
        json!({"name": "k", "scopes": ["notes:read"], "grants": [{"brain_id": b, "path": "../x", "level": "read"}]}),
    ] {
        let res = admin.post(s.api("/api-keys")).json(&body).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    let res = admin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "k", "scopes": ["notes:read"], "grants": [{"brain_id": "nope", "path": "", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Revoked: refused at the very next request.
    assert_eq!(admin.delete(s.api(&format!("/api-keys/{writer_id}"))).send().await.unwrap().status(), 204);
    assert_eq!(put_with(&s, &writer, &b, "Clients/new.md", "y").await, StatusCode::UNAUTHORIZED);
    assert_eq!(get_with(&s, &reader, &format!("/brains/{b}/tree")).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_key_never_exceeds_its_creator() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agency").await;
    s.put(&admin, &b, "Clients/a.md", "alpha").await;
    s.put(&admin, &b, "Finance/f.md", "secret").await;
    let (lin, lin_id) = s
        .invite(
            &admin,
            "lin@example.test",
            "member",
            json!([{"brain_id": b, "path": "Clients", "level": "read"}]),
        )
        .await;

    // A grant on a folder its creator cannot see is not accepted, and
    // tells nothing about the folder.
    let res = lin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "k", "scopes": ["notes:read"], "grants": [{"brain_id": b, "path": "Finance", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Asking for more than one holds gives what one holds: Lin reads, so
    // her key reads, whatever the key says.
    let grants = json!([{"brain_id": b, "path": "", "level": "editor"}]);
    let res = lin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "k", "scopes": ["notes:write"], "grants": grants}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND, "the root is not hers to see");
    let grants = json!([{"brain_id": b, "path": "Clients", "level": "editor"}]);
    let (key_id, key) = new_key(&s, &lin, "Lin's script", &["notes:write"], grants).await;
    assert_eq!(get_with(&s, &key, &format!("/brains/{b}/files/Clients/a.md")).await.status(), StatusCode::OK);
    assert_eq!(put_with(&s, &key, &b, "Clients/a.md", "x").await, StatusCode::FORBIDDEN);

    let grant = |level: &'static str| {
        let (s, admin, b, lin_id) = (&s, &admin, &b, &lin_id);
        async move {
            let res = admin
                .put(s.api(&format!("/brains/{b}/grants")))
                .json(&json!({"path": "Clients", "user_id": lin_id, "level": level}))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::NO_CONTENT);
        }
    };
    // She is made an owner: the key writes, and still does not manage.
    grant("owner").await;
    assert_eq!(put_with(&s, &key, &b, "Clients/a.md", "x").await, StatusCode::OK);
    assert_eq!(get_with(&s, &key, &format!("/brains/{b}/grants")).await.status(), StatusCode::FORBIDDEN);
    // Back to reading: so is the key, at the next request.
    grant("read").await;
    assert_eq!(put_with(&s, &key, &b, "Clients/a.md", "y").await, StatusCode::FORBIDDEN);
    // The grant is removed: the brain no longer exists for the key.
    let res = admin
        .delete(s.api(&format!("/brains/{b}/grants?path=Clients&user_id={lin_id}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        get_with(&s, &key, &format!("/brains/{b}/files/Clients/a.md")).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(get_with(&s, &key, "/brains").await.json::<Value>().await.unwrap()["brains"], json!([]));

    // Someone else's key cannot be revoked, or even seen; an
    // administrator sees it without its folders and can revoke it.
    let (ana, _) = s.invite(&admin, "ana@example.test", "member", json!([])).await;
    assert_eq!(
        ana.delete(s.api(&format!("/api-keys/{key_id}"))).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let v: Value = ana.get(s.api("/api-keys?all=1")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["api_keys"], json!([]));
    let v: Value = admin.get(s.api("/api-keys?all=1")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["api_keys"][0]["name"], "Lin's script");
    assert_eq!(v["api_keys"][0]["grants"], json!([]));

    // The account is disabled: the key is nobody, and stays revoked.
    grant("read").await;
    assert_eq!(get_with(&s, &key, "/brains").await.status(), StatusCode::OK);
    let res = admin
        .patch(s.api(&format!("/users/{lin_id}")))
        .json(&json!({"disabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(get_with(&s, &key, "/brains").await.status(), StatusCode::UNAUTHORIZED);
    admin.patch(s.api(&format!("/users/{lin_id}"))).json(&json!({"disabled": false})).send().await.unwrap();
    assert_eq!(get_with(&s, &key, "/brains").await.status(), StatusCode::UNAUTHORIZED);
}

/// Where anyone can sign up, an administrator opens nobody's brain; a key
/// they make does not either, whenever it was made.
#[tokio::test]
async fn an_administrators_key_opens_no_brain_of_an_open_instance() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    s.state.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let (lin, _) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let b = s.brain(&lin, "Journal").await;
    s.put(&lin, &b, "secret.md", "zebra").await;
    // Closed instance: the administrator reads it, and so does their key.
    let grants = json!([{"brain_id": b, "path": "", "level": "editor"}]);
    let (_, early) = new_key(&s, &admin, "early", &["notes:write"], grants.clone()).await;
    assert_eq!(get_with(&s, &early, &format!("/brains/{b}/files/secret.md")).await.status(), StatusCode::OK);

    s.state.svc.store.set_setting("registration", "open").unwrap();
    // The key made earlier lost the brain along with its creator.
    for path in ["", "/tree", "/files/secret.md", "/search?q=zebra", "/changes", "/export"] {
        let res = get_with(&s, &early, &format!("/brains/{b}{path}")).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(get_with(&s, &early, &format!("/sync/{b}/snapshot")).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(put_with(&s, &early, &b, "x.md", "x").await, StatusCode::NOT_FOUND);
    assert_eq!(get_with(&s, &early, "/brains").await.json::<Value>().await.unwrap()["brains"], json!([]));
    // And a new one cannot name it.
    let res = admin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "late", "scopes": ["notes:read"], "grants": grants}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // The owner's own key works as before.
    let (_, own) =
        new_key(&s, &lin, "mine", &["notes:read"], json!([{"brain_id": b, "path": "", "level": "read"}]))
            .await;
    assert_eq!(get_with(&s, &own, &format!("/brains/{b}/files/secret.md")).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_key_opens_no_encrypted_brain() {
    let s = server_with(on()).await;
    s.state.svc.store.set_setting(memex_core::BRAIN_ENCRYPTION, "optional").unwrap();
    let admin = s.admin().await;
    let clear = s.brain(&admin, "Clear").await;
    s.put(&admin, &clear, "a.md", "alpha").await;
    let (_, key) = new_key(
        &s,
        &admin,
        "k",
        &["notes:write"],
        json!([{"brain_id": clear, "path": "", "level": "editor"}]),
    )
    .await;
    assert_eq!(get_with(&s, &key, &format!("/brains/{clear}/files/a.md")).await.status(), StatusCode::OK);
    // A key cannot create an encrypted brain.
    let res = bare()
        .post(s.api("/brains"))
        .bearer_auth(&key)
        .json(&json!({"name": "E", "encrypted": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // The brain is encrypted afterwards: the grant of the key ends with
    // the conversion, and the brain is not found for it any more.
    let res = admin.post(s.api("/me/recovery-key")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    assert_eq!(
        admin.post(s.api("/me/recovery-key/confirm")).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let res = admin.post(s.api(&format!("/brains/{clear}/encrypt"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    assert_eq!(
        get_with(&s, &key, &format!("/brains/{clear}/files/a.md")).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(put_with(&s, &key, &clear, "a.md", "x").await, StatusCode::NOT_FOUND);
    // And no key can be given it.
    let res = admin
        .post(s.api("/api-keys"))
        .json(&json!({"name": "e", "scopes": ["notes:read"], "grants": [{"brain_id": clear, "path": "", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(res).await, "error-api-key-encrypted");
}

// ----- B. Login links ------------------------------------------------------

async fn new_link(s: &Server, c: &Client, body: Value) -> reqwest::Response {
    c.post(s.api("/login-links")).json(&body).send().await.unwrap()
}

/// The path of the page of a link, checked to be on this instance.
async fn link_path(s: &Server, res: reqwest::Response) -> String {
    assert_eq!(res.status(), StatusCode::OK);
    let v: Value = res.json().await.unwrap();
    let url = v["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("{}/login-link/", s.url)), "{url}");
    url[s.url.len()..].to_string()
}

async fn use_link(s: &Server, path: &str) -> reqwest::Response {
    bare().post(format!("{}{path}", s.url)).header("origin", &s.url).send().await.unwrap()
}

fn cookie_of(res: &reqwest::Response) -> Option<String> {
    let set = res.headers().get("set-cookie")?.to_str().ok()?;
    Some(set.split(';').next()?.to_string())
}

async fn me_with_cookie(s: &Server, cookie: &str) -> Value {
    bare().get(s.api("/me")).header("cookie", cookie).send().await.unwrap().json().await.unwrap()
}

#[tokio::test]
async fn login_links_are_off_unless_the_instance_turns_them_on() {
    let s = server().await;
    let admin = s.admin().await;
    let res = new_link(&s, &admin, json!({"user": "admin@example.test"})).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-login-links-disabled");
    // A link that exists in the database opens nothing.
    let id = user_id(&s, &admin).await;
    let link =
        memex_store::LoginLink { id: "l".into(), user_id: id.clone(), redirect: "/".into(), created_by: id };
    let store = &s.state.svc.store;
    store.create_login_link(&link, &memex_auth::crypto::hash_token("tok"), memex_core::now() + 60).unwrap();
    assert_eq!(
        bare().get(format!("{}/login-link/tok", s.url)).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let res = use_link(&s, "/login-link/tok").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(cookie_of(&res).is_none());
    assert!(store.login_link_is_live(&memex_auth::crypto::hash_token("tok")).unwrap());
}

#[tokio::test]
async fn a_login_link_signs_in_once_and_only_by_post() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let (_, lin_id) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let res =
        new_link(&s, &admin, json!({"user": "lin@example.test", "redirect": "/b/notes/Clients?embed=1"}))
            .await;
    let path = link_path(&s, res).await;
    // Only the digest of the token is stored.
    let token = path.rsplit('/').next().unwrap();
    assert!(s.state.svc.store.login_link_is_live(&memex_auth::crypto::hash_token(token)).unwrap());
    assert!(!s.state.svc.store.login_link_is_live(token).unwrap());

    // Fetching the link, any number of times, signs nobody in and spends
    // nothing: previews, scanners and prefetch only ever GET (or HEAD).
    for _ in 0..3 {
        let res = bare().get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(cookie_of(&res).is_none());
        assert_eq!(res.headers()["cache-control"], "no-store");
        // So that the browser posts the form with our origin, not `null`.
        assert_eq!(res.headers()["referrer-policy"], "same-origin");
        let csp = res.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(csp.contains("frame-ancestors 'none'") && csp.contains("script-src 'self'"), "{csp}");
        assert_eq!(res.headers()["x-frame-options"], "DENY");
        let html = res.text().await.unwrap();
        assert!(html.contains("<form method=\"post\"") && !html.contains(token));
    }
    let res = bare().head(format!("{}{path}", s.url)).send().await.unwrap();
    assert!(cookie_of(&res).is_none());
    // Another site posting the form is turned away, and spends nothing.
    let res = bare()
        .post(format!("{}{path}", s.url))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(cookie_of(&res).is_none());

    // Posted by ten at once: one session, for the account named.
    let attempts = futures_util::future::join_all((0..10).map(|_| use_link(&s, &path))).await;
    let won: Vec<&reqwest::Response> =
        attempts.iter().filter(|r| r.status() == StatusCode::SEE_OTHER).collect();
    assert_eq!(won.len(), 1);
    assert!(attempts
        .iter()
        .all(|r| r.status() == StatusCode::SEE_OTHER || r.status() == StatusCode::NOT_FOUND));
    assert_eq!(attempts.iter().filter(|r| cookie_of(r).is_some()).count(), 1);
    assert_eq!(won[0].headers()["location"], "/b/notes/Clients?embed=1");
    let set = won[0].headers()["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"), "{set}");
    let me = me_with_cookie(&s, &cookie_of(won[0]).unwrap()).await;
    assert_eq!(me["user"]["id"], lin_id);
    assert_eq!(me["delegated"], false);
    // Spent: the page says so, a new post opens nothing.
    assert_eq!(bare().get(format!("{}{path}", s.url)).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(cookie_of(&use_link(&s, &path).await).is_none());

    // Who made it, for whom, and when it was used.
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    let entries = audit["entries"].as_array().unwrap();
    let made = entries.iter().find(|e| e["action"] == "login_link.created").unwrap();
    assert_eq!((&made["actor"], &made["target"]), (&json!("Admin"), &json!("lin@example.test")));
    let used = entries.iter().find(|e| e["action"] == "login_link.used").unwrap();
    assert_eq!(used["user_id"], lin_id);
    assert!(!audit.to_string().contains(token));

    // It expires: one second here, sixty by default, ten minutes at most.
    let path = link_path(&s, new_link(&s, &admin, json!({"user": lin_id, "ttl_seconds": 1})).await).await;
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    assert_eq!(use_link(&s, &path).await.status(), StatusCode::NOT_FOUND);
    let v: Value = new_link(&s, &admin, json!({"user": lin_id})).await.json().await.unwrap();
    let left = v["expires_at"].as_i64().unwrap() - memex_core::now();
    assert!((58..=60).contains(&left), "{left}");
    for ttl in [0, -5, 601, 86_400] {
        let res = new_link(&s, &admin, json!({"user": lin_id, "ttl_seconds": ttl})).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{ttl}");
    }
}

#[tokio::test]
async fn a_login_link_redirects_nowhere_else() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    for redirect in [
        "https://evil.example/",
        "http://evil.example",
        "//evil.example",
        "///evil.example",
        "/\\evil.example",
        "\\\\evil.example",
        "/b\\x",
        "/\t/evil.example",
        "/\n/evil.example",
        "/\r\nSet-Cookie: x=1",
        "/ /evil.example",
        "javascript:alert(1)",
        "data:text/html,x",
        "b/notes",
        "",
        "evil.example",
    ] {
        let res = new_link(&s, &admin, json!({"user": "admin@example.test", "redirect": redirect})).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{redirect:?}");
        assert_eq!(code_of(res).await, "error-redirect-invalid", "{redirect:?}");
    }
    // A redirect that went bad in the database still leads home.
    let id = user_id(&s, &admin).await;
    let link = memex_store::LoginLink {
        id: "l".into(),
        user_id: id.clone(),
        redirect: "//evil.example".into(),
        created_by: id,
    };
    let hash = memex_auth::crypto::hash_token("tok");
    s.state.svc.store.create_login_link(&link, &hash, memex_core::now() + 60).unwrap();
    let res = use_link(&s, "/login-link/tok").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/");
    // Without one, home.
    let path = link_path(&s, new_link(&s, &admin, json!({"user": "admin@example.test"})).await).await;
    assert_eq!(use_link(&s, &path).await.headers()["location"], "/");
}

#[tokio::test]
async fn login_links_are_for_administrators_and_usable_accounts() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let (lin, lin_id) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    // Not an administrator: no link, not even for oneself.
    assert_eq!(new_link(&s, &lin, json!({"user": lin_id})).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        new_link(&s, &admin, json!({"user": "nobody@example.test"})).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bare().post(s.api("/login-links")).json(&json!({"user": lin_id})).send().await.unwrap().status(),
        401
    );

    // A link made, then the account disabled: the link opens nothing.
    let path = link_path(&s, new_link(&s, &admin, json!({"user": lin_id})).await).await;
    admin.patch(s.api(&format!("/users/{lin_id}"))).json(&json!({"disabled": true})).send().await.unwrap();
    let res = use_link(&s, &path).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(cookie_of(&res).is_none());
    // And none can be made for it.
    let res = new_link(&s, &admin, json!({"user": lin_id})).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-login-link-account");
}

/// Where anyone can sign up an administrator opens nobody's brains, so
/// they do not sign in as anybody either: the rule of reset links.
#[tokio::test]
async fn an_administrator_of_an_open_instance_makes_links_for_themself_only() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let (_, lin_id) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    assert_eq!(new_link(&s, &admin, json!({"user": lin_id})).await.status(), StatusCode::OK);
    s.state.svc.store.set_setting("registration", "open").unwrap();
    for user in [lin_id.as_str(), "lin@example.test"] {
        let res = new_link(&s, &admin, json!({"user": user})).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(code_of(res).await, "error-login-link-private");
    }
    assert_eq!(new_link(&s, &admin, json!({"user": "admin@example.test"})).await.status(), StatusCode::OK);
}

/// An API key signs in the accounts it brought in itself, and no other:
/// not its own, not another administrator, not someone who was already
/// there, on a closed instance or an open one.
#[tokio::test]
async fn a_key_makes_links_only_for_the_accounts_it_invited() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Portal").await;
    s.put(&admin, &b, "Customers/acme/welcome.md", "hello").await;
    let (lin, lin_id) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let grants = json!([{"brain_id": b, "path": "Customers", "level": "editor"}]);
    let scopes = ["notes:write", "invitations:create", "login-links:create"];
    let (key_id, key) = new_key(&s, &admin, "Portal", &scopes, grants.clone()).await;
    let link_with = |key: String, user: String| {
        let s = &s;
        async move {
            bare()
                .post(s.api("/login-links"))
                .bearer_auth(key)
                .json(&json!({"user": user}))
                .send()
                .await
                .unwrap()
        }
    };
    let invite_with = |key: String, body: Value| {
        let s = &s;
        async move { bare().post(s.api("/invitations")).bearer_auth(key).json(&body).send().await.unwrap() }
    };

    for target in [lin_id.clone(), "admin@example.test".to_string()] {
        let res = link_with(key.clone(), target).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(code_of(res).await, "error-login-link-private");
    }

    // The key invites: guests or members, into folders it may itself
    // write, at no more than its own level; never an administrator.
    let guest = |path: &str, level: &str| json!({"role": "guest", "grants": [{"brain_id": b, "path": path, "level": level}]});
    assert_eq!(invite_with(key.clone(), json!({"role": "admin"})).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(invite_with(key.clone(), guest("", "read")).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        invite_with(key.clone(), guest("Customers/acme", "owner")).await.status(),
        StatusCode::FORBIDDEN
    );
    let res = invite_with(key.clone(), guest("Customers/acme", "editor")).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let v: Value = res.json().await.unwrap();
    let token = v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let acme = client();
    let res = acme
        .post(s.api(&format!("/invite/{token}")))
        .json(&json!({"email": "acme@example.test", "name": "Acme", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let acme_id = user_id(&s, &acme).await;
    // The audit log names the key.
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "invitation.created" && e["client"] == "Portal"));

    // That account, the key signs in.
    let res = link_with(key.clone(), acme_id.clone()).await;
    let path = link_path(&s, res).await;
    let res = use_link(&s, &path).await;
    assert_eq!(me_with_cookie(&s, &cookie_of(&res).unwrap()).await["user"]["id"], acme_id);
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    let made = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "login_link.created")
        .unwrap()
        .clone();
    assert_eq!((&made["client"], &made["target"]), (&json!("Portal"), &json!("acme@example.test")));

    // Another key of the same administrator does not: the account is not
    // one it invited. Nor does a key without the scope, or a member's key.
    let (_, other) = new_key(&s, &admin, "Other", &scopes, grants.clone()).await;
    assert_eq!(link_with(other, acme_id.clone()).await.status(), StatusCode::FORBIDDEN);
    let (_, unscoped) =
        new_key(&s, &admin, "Notes", &["notes:write", "invitations:create"], grants.clone()).await;
    assert_eq!(link_with(unscoped, acme_id.clone()).await.status(), StatusCode::FORBIDDEN);
    let (_, members) = new_key(&s, &lin, "Lin", &["login-links:create"], json!([])).await;
    assert_eq!(link_with(members.clone(), acme_id.clone()).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(link_with(members, lin_id.clone()).await.status(), StatusCode::FORBIDDEN);

    // Opening the instance changes nothing to what the key may do.
    s.state.svc.store.set_setting("registration", "open").unwrap();
    assert_eq!(link_with(key.clone(), acme_id.clone()).await.status(), StatusCode::OK);
    assert_eq!(link_with(key.clone(), lin_id.clone()).await.status(), StatusCode::FORBIDDEN);
    s.state.svc.store.set_setting("registration", "closed").unwrap();

    // Made an administrator since: out of the key's reach.
    admin.patch(s.api(&format!("/users/{acme_id}"))).json(&json!({"role": "admin"})).send().await.unwrap();
    assert_eq!(link_with(key.clone(), acme_id.clone()).await.status(), StatusCode::FORBIDDEN);
    admin.patch(s.api(&format!("/users/{acme_id}"))).json(&json!({"role": "guest"})).send().await.unwrap();
    assert_eq!(link_with(key.clone(), acme_id.clone()).await.status(), StatusCode::OK);

    // The key is revoked: it is nobody, and the accounts it invited are
    // nobody's to sign in.
    assert_eq!(admin.delete(s.api(&format!("/api-keys/{key_id}"))).send().await.unwrap().status(), 204);
    assert_eq!(link_with(key, acme_id.clone()).await.status(), StatusCode::UNAUTHORIZED);
    let (_, fresh) = new_key(&s, &admin, "Portal", &scopes, grants).await;
    assert_eq!(link_with(fresh, acme_id).await.status(), StatusCode::FORBIDDEN);
}

// ----- C. Framing ----------------------------------------------------------

fn framed() -> ApiOptions {
    ApiOptions {
        integrations: Integrations {
            api_keys: true,
            login_links: true,
            frame_ancestors: vec!["https://app.example".into(), "https://other.example:8443".into()],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[tokio::test]
async fn only_the_listed_sites_frame_only_the_pages_of_notes() {
    let s = server_with(framed()).await;
    let c = bare();
    let allowed = "frame-ancestors https://app.example https://other.example:8443";
    for path in ["/", "/b/agency/Clients/brief.md", "/b/agency?embed=1", "/graph", "/search", "/login"] {
        let res = c.get(format!("{}{path}", s.url)).send().await.unwrap();
        let csp = res.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.ends_with(allowed), "{path}: {csp}");
        assert!(!csp.contains("'none'; frame") && csp.matches("frame-ancestors").count() == 1);
        assert!(res.headers().get("x-frame-options").is_none(), "{path}");
    }
    // Where a click gives something away, nobody frames: the consent
    // screen of an AI client, API keys and the account, the
    // administration, the pages that set a password.
    for path in [
        "/oauth/authorize?client_id=x",
        "/oauth/authorize",
        "/settings",
        "/settings/api-keys",
        "/settings/account",
        "/admin",
        "/admin/members",
        "/setup",
        "/invite/abc",
        "/reset-password/abc",
        "/signup",
        "/verify-email/abc",
        "/index.html",
    ] {
        let res = c.get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        let csp = res.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.ends_with("frame-ancestors 'none'"), "{path}: {csp}");
        assert_eq!(res.headers()["x-frame-options"], "DENY", "{path}");
    }
    // Everything that is not a page keeps `DENY`.
    for path in
        ["/api/v1/status", "/health", "/api/v1/nope", "/app.css", "/.well-known/oauth-authorization-server"]
    {
        let res = c.get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(res.headers()["x-frame-options"], "DENY", "{path}");
    }
    // The page of a login link can be the first page of a frame.
    let admin = origin_client(&s);
    bootstrap(&s, &admin).await;
    let path = link_path(&s, new_link(&s, &admin, json!({"user": "admin@example.test"})).await).await;
    let res = c.get(format!("{}{path}", s.url)).send().await.unwrap();
    assert!(res.headers()["content-security-policy"].to_str().unwrap().ends_with(allowed));
    assert!(res.headers().get("x-frame-options").is_none());
    // Its session cookie is the kind a frame on another site receives,
    // kept apart from the one of a direct visit where browsers can.
    let res = use_link(&s, &path).await;
    let set = res.headers()["set-cookie"].to_str().unwrap();
    assert!(
        set.contains("SameSite=None") && set.contains("; Secure") && set.contains("; Partitioned"),
        "{set}"
    );
    assert!(set.contains("HttpOnly"));
}

/// A client whose requests carry the instance's own `Origin`, as those of
/// its pages do.
fn origin_client(s: &Server) -> Client {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("origin", s.url.parse().unwrap());
    Client::builder().cookie_store(true).default_headers(headers).build().unwrap()
}

async fn bootstrap(s: &Server, c: &Client) {
    let res = c
        .post(s.api("/auth/bootstrap"))
        .json(&json!({"key": s.key, "email": "admin@example.test", "name": "Admin", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
}

/// With a cookie that other sites can make the browser send, the check of
/// where a request comes from is the whole defence against forged
/// requests: nothing that changes state passes without proof.
#[tokio::test]
async fn a_framed_instance_refuses_every_request_it_cannot_place() {
    let s = server_with(framed()).await;
    let admin = origin_client(&s);
    bootstrap(&s, &admin).await;
    let cookie = super::session_cookie_of(&s, &admin).await;
    let b = s.brain(&admin, "Agency").await;
    let attempt = |headers: Vec<(&'static str, String)>| {
        let (s, cookie, b) = (&s, &cookie, &b);
        async move {
            let mut req =
                bare().put(s.api(&format!("/brains/{b}/files/x.md"))).header("cookie", cookie).body("x");
            for (name, value) in headers {
                req = req.header(name, value);
            }
            req.send().await.unwrap().status()
        }
    };
    let own = s.url.clone();
    // From our own pages.
    assert_eq!(attempt(vec![("origin", own.clone())]).await, StatusCode::OK);
    assert_eq!(
        attempt(vec![("origin", own.clone()), ("sec-fetch-site", "same-origin".into())]).await,
        StatusCode::OK
    );
    assert_eq!(attempt(vec![("sec-fetch-site", "same-origin".into())]).await, StatusCode::OK);
    // From anywhere else, the framing site included, or from nowhere.
    for headers in [
        vec![],
        vec![("origin", "https://app.example".to_string())],
        vec![("origin", "https://evil.example".to_string())],
        vec![("origin", "null".to_string())],
        vec![("origin", own.clone()), ("sec-fetch-site", "cross-site".to_string())],
        vec![("origin", own.clone()), ("sec-fetch-site", "same-site".to_string())],
        vec![("sec-fetch-site", "cross-site".to_string())],
        vec![("sec-fetch-site", "none".to_string())],
    ] {
        assert_eq!(attempt(headers.clone()).await, StatusCode::FORBIDDEN, "{headers:?}");
    }
    // Every method that changes something is held to it.
    let c = bare();
    for req in [
        c.post(s.api("/brains")).json(&json!({"name": "X"})),
        c.delete(s.api(&format!("/brains/{b}"))),
        c.patch(s.api("/me")).json(&json!({"name": "X"})),
        c.post(s.api("/api-keys")).json(&json!({"name": "k", "scopes": ["notes:read"]})),
        c.delete(s.api("/me")).json(&json!({"password": PW})),
        c.post(s.api("/auth/logout")),
    ] {
        let res = req.header("cookie", &cookie).header("origin", "https://app.example").send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    // Reading changes nothing and is not refused; another site cannot
    // read the answer (no CORS on the API).
    let res = c
        .get(s.api("/me"))
        .header("cookie", &cookie)
        .header("origin", "https://app.example")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("access-control-allow-origin").is_none());

    // The event stream: a cookie needs our origin; an app token, which no
    // browser attaches by itself, does not.
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let ws = |headers: Vec<(&'static str, String)>| {
        let mut req =
            format!("{}/api/v1/events", s.url.replace("http://", "ws://")).into_client_request().unwrap();
        for (name, value) in headers {
            req.headers_mut().insert(name, value.parse().unwrap());
        }
        async move { tokio_tungstenite::connect_async(req).await.is_ok() }
    };
    assert!(ws(vec![("cookie", cookie.clone()), ("origin", own.clone())]).await);
    assert!(!ws(vec![("cookie", cookie.clone())]).await);
    assert!(!ws(vec![("cookie", cookie.clone()), ("origin", "https://app.example".into())]).await);
    let app: Value = bare()
        .post(s.api("/auth/login"))
        .json(&json!({"email": "admin@example.test", "password": PW, "device_name": "laptop"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = app["token"].as_str().unwrap();
    assert!(ws(vec![("authorization", format!("Bearer {token}"))]).await);
    // Bearer credentials are not cookies: an API key or an app token is
    // used without an `Origin`, as before.
    let (_, key) =
        new_key(&s, &admin, "k", &["notes:write"], json!([{"brain_id": b, "path": "", "level": "editor"}]))
            .await;
    assert_eq!(put_with(&s, &key, &b, "y.md", "y").await, StatusCode::OK);
    assert_eq!(put_with(&s, token, &b, "z.md", "z").await, StatusCode::OK);
}

/// Without `frame_ancestors` nothing of the above applies: the cookie is
/// `SameSite=Lax` and a request without an `Origin` is accepted, as
/// non-browser clients have always sent them.
#[tokio::test]
async fn an_instance_that_is_not_framed_keeps_its_headers_and_its_checks() {
    let s = server_with(on()).await;
    let c = client();
    let res = c
        .post(s.api("/auth/bootstrap"))
        .json(&json!({"key": s.key, "email": "admin@example.test", "name": "Admin", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        res.headers()["set-cookie"].to_str().unwrap().split_once(';').unwrap().1,
        " Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000"
    );
    let cookie = super::session_cookie_of(&s, &c).await;
    let b = s.brain(&c, "Agency").await;
    let put = |headers: Vec<(&'static str, &'static str)>| {
        let (s, cookie, b) = (&s, &cookie, &b);
        async move {
            let mut req =
                bare().put(s.api(&format!("/brains/{b}/files/x.md"))).header("cookie", cookie).body("x");
            for (name, value) in headers {
                req = req.header(name, value);
            }
            req.send().await.unwrap().status()
        }
    };
    assert_eq!(put(vec![]).await, StatusCode::OK);
    assert_eq!(put(vec![("sec-fetch-site", "cross-site")]).await, StatusCode::OK, "not looked at today");
    assert_eq!(put(vec![("origin", "https://evil.example")]).await, StatusCode::FORBIDDEN);
    for path in ["/", "/b/x", "/login", "/settings"] {
        let res = bare().get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(
            res.headers()["content-security-policy"],
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:; \
             connect-src 'self' ws: wss:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
             form-action 'self'; frame-ancestors 'none'"
        );
        assert_eq!(res.headers()["x-frame-options"], "DENY");
    }
}

// ----- F. Change feed and outgoing webhooks -------------------------------

type Received = Arc<std::sync::Mutex<Vec<(axum::http::HeaderMap, String)>>>;

/// A server that receives webhooks: keeps what it is sent and answers
/// with the statuses given, in order, then 200.
async fn receiver(statuses: Vec<u16>) -> (String, Received) {
    use axum::routing::post;
    let received: Received = Default::default();
    let (kept, queue) = (received.clone(), Arc::new(std::sync::Mutex::new(statuses)));
    let router = Router::new()
        .route(
            "/in",
            post(move |headers: axum::http::HeaderMap, body: String| async move {
                kept.lock().unwrap().push((headers, body));
                let mut queue = queue.lock().unwrap();
                let status = if queue.is_empty() { 200 } else { queue.remove(0) };
                let mut res = axum::response::Response::new(axum::body::Body::empty());
                *res.status_mut() = StatusCode::from_u16(status).unwrap();
                if status == 302 {
                    res.headers_mut().insert("location", "/elsewhere".parse().unwrap());
                }
                res
            }),
        )
        .route("/elsewhere", post(|| async { panic!("a redirect was followed") }));
    (format!("{}/in", serve_router(router).await), received)
}

/// Webhooks on, deliveries to this machine allowed (the receivers of the
/// tests are here), retries without pause.
fn hooks(retries: usize) -> ApiOptions {
    ApiOptions {
        integrations: Integrations {
            api_keys: true,
            webhooks: true,
            webhooks_allow_private: true,
            webhook_backoff: Some(vec![std::time::Duration::from_millis(20); retries]),
            ..Default::default()
        },
        ..Default::default()
    }
}

async fn new_hook(s: &Server, c: &Client, body: Value) -> reqwest::Response {
    c.post(s.api("/webhooks")).json(&body).send().await.unwrap()
}

/// Waits until the receiver holds `n` deliveries and nothing is on its
/// way, then returns their bodies.
async fn delivered(s: &Server, received: &Received, n: usize) -> Vec<Value> {
    for _ in 0..400 {
        if received.lock().unwrap().len() >= n && s.state.outbox.pending() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let got = received.lock().unwrap();
    assert_eq!(got.len(), n, "{:?}", got.iter().map(|(_, b)| b.clone()).collect::<Vec<_>>());
    got.iter().map(|(_, body)| serde_json::from_str(body).unwrap()).collect()
}

/// Waits until no delivery is on its way.
async fn settled(s: &Server) {
    // A change is planned off the request that made it.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    for _ in 0..400 {
        if s.state.outbox.pending() == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("deliveries still pending");
}

#[tokio::test]
async fn webhooks_are_off_unless_the_instance_turns_them_on() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    let (url, received) = receiver(vec![]).await;
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": b, "path": ""})).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-webhooks-disabled");
    // A webhook that exists in the database is not delivered to either.
    let hook = memex_store::Webhook {
        id: "w".into(),
        user_id: user_id(&s, &admin).await,
        key_id: None,
        brain_id: b.clone(),
        path: String::new(),
        url,
        secret: "0123456789abcdef".into(),
        created_at: 1,
        failures: 0,
        disabled_at: None,
        last_status: None,
        last_at: None,
    };
    s.state.svc.store.create_webhook(&hook).unwrap();
    s.put(&admin, &b, "a.md", "one").await;
    settled(&s).await;
    assert!(received.lock().unwrap().is_empty());
    // The list of changes answers as it always did when not asked `since`.
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/changes"))).send().await.unwrap().json().await.unwrap();
    let mut fields: Vec<&String> = v.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["changes", "now"]);
}

#[tokio::test]
async fn the_change_feed_resumes_from_a_cursor_and_waits_for_changes() {
    let s = server_with(on()).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    s.put(&admin, &b, "Clients/a.md", "one").await;
    s.put(&admin, &b, "Private/p.md", "hidden").await;
    let (key_id, key) = new_key(
        &s,
        &admin,
        "feed",
        &["notes:read"],
        json!([{"brain_id": b, "path": "Clients", "level": "read"}]),
    )
    .await;
    let feed = |since: i64, wait: u64| {
        let (s, key, b) = (&s, key.clone(), b.clone());
        async move { get_with(s, &key, &format!("/brains/{b}/changes?since={since}&wait={wait}")).await }
    };
    // From the start: what the key may see, oldest first, and a cursor.
    let v: Value = feed(0, 0).await.json().await.unwrap();
    let paths: Vec<&str> =
        v["changes"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Clients/a.md"]);
    let cursor = v["cursor"].as_i64().unwrap();
    assert!(cursor >= 2, "the cursor moved past what the key cannot see: {cursor}");
    // Nothing new: an empty answer, at once without `wait`, after the wait with it.
    let v: Value = feed(cursor, 0).await.json().await.unwrap();
    assert_eq!((v["changes"].as_array().unwrap().len(), v["cursor"].as_i64().unwrap()), (0, cursor));
    let started = std::time::Instant::now();
    let v: Value = feed(cursor, 1).await.json().await.unwrap();
    assert!(v["changes"].as_array().unwrap().is_empty() && started.elapsed().as_millis() >= 900);

    // A waiting request is answered when something it may see changes;
    // a change elsewhere does not end the wait with someone else's note.
    let waiting = {
        let (url, key) = (s.api(&format!("/brains/{b}/changes?since={cursor}&wait=20")), key.clone());
        tokio::spawn(async move {
            bare().get(url).bearer_auth(key).send().await.unwrap().json::<Value>().await.unwrap()
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    s.put(&admin, &b, "Private/q.md", "hidden too").await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(!waiting.is_finished());
    let started = std::time::Instant::now();
    s.put(&admin, &b, "Clients/b.md", "two").await;
    let v = waiting.await.unwrap();
    assert!(started.elapsed().as_secs() < 5);
    let changes = v["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["path"], "Clients/b.md");
    assert!(!v.to_string().contains("Private") && !v.to_string().contains("two"), "{v}");
    assert!(v["cursor"].as_i64().unwrap() > cursor);

    // Revoked while it waits: the next look answers as for any refused key.
    let waiting = {
        let (url, key) = (s.api(&format!("/brains/{b}/changes?since={}&wait=20", v["cursor"])), key.clone());
        tokio::spawn(async move { bare().get(url).bearer_auth(key).send().await.unwrap().status() })
    };
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        admin.delete(s.api(&format!("/api-keys/{key_id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    s.put(&admin, &b, "Clients/c.md", "three").await;
    let status = waiting.await.unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a revoked key learns of nothing more");
    assert_eq!(feed(0, 0).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_webhook_tells_what_changed_under_its_folder_signed_and_without_content() {
    let s = server_with(hooks(0)).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    let (url, received) = receiver(vec![]).await;
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": b, "path": "Clients"})).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let made: Value = res.json().await.unwrap();
    let secret = made["secret"].as_str().unwrap().to_string();
    assert!(secret.len() >= 43);
    // Listed without its secret.
    let v: Value = admin.get(s.api("/webhooks")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["webhooks"][0]["id"], made["id"]);
    assert!(!v.to_string().contains(&secret) && v["webhooks"][0].get("secret").is_none());

    s.put(&admin, &b, "Clients/a.md", "zebra one").await;
    s.put(&admin, &b, "Elsewhere/x.md", "not watched").await;
    let got = delivered(&s, &received, 1).await;
    assert_eq!(
        (got[0]["type"].as_str(), got[0]["path"].as_str()),
        (Some("note.created"), Some("Clients/a.md"))
    );
    assert_eq!(got[0]["brain_id"], json!(b));
    assert!(got[0]["seq"].as_i64().unwrap() >= 1 && got[0]["hash"].is_string());
    {
        // Signed over the time and the exact body, with the secret.
        let all = received.lock().unwrap();
        let (headers, body) = &all[0];
        let timestamp: i64 = headers["x-memex-timestamp"].to_str().unwrap().parse().unwrap();
        assert!((memex_core::now() - timestamp).abs() < 30);
        let expected = memex_notify::outgoing::signature(&secret, timestamp, body.as_bytes());
        assert_eq!(headers["x-memex-signature"].to_str().unwrap(), expected);
        assert_eq!(headers["x-memex-event"], "note.created");
        assert_eq!(headers["x-memex-delivery"].to_str().unwrap(), got[0]["id"].as_str().unwrap());
    }

    s.put(&admin, &b, "Clients/a.md", "zebra two").await;
    let res = admin
        .post(s.api(&format!("/brains/{b}/move")))
        .json(&json!({"from": "Clients/a.md", "to": "Clients/b.md"}))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    let res = admin.delete(s.api(&format!("/brains/{b}/files/Clients/b.md"))).send().await.unwrap();
    assert!(res.status().is_success());
    let got = delivered(&s, &received, 4).await;
    let mut kinds: Vec<(String, String)> = got
        .iter()
        .map(|d| (d["type"].as_str().unwrap().to_string(), d["path"].as_str().unwrap().to_string()))
        .collect();
    kinds.sort();
    let mut expected = vec![
        ("note.created".to_string(), "Clients/a.md".to_string()),
        ("note.modified".to_string(), "Clients/a.md".to_string()),
        ("note.moved".to_string(), "Clients/b.md".to_string()),
        ("note.deleted".to_string(), "Clients/b.md".to_string()),
    ];
    expected.sort();
    assert_eq!(kinds, expected);
    let moved = got.iter().find(|d| d["type"] == "note.moved").unwrap();
    assert_eq!(moved["moved_from"], "Clients/a.md");
    // Never what a note holds, nor who wrote it.
    let everything: String = received.lock().unwrap().iter().map(|(_, body)| body.clone()).collect();
    assert!(
        !everything.contains("zebra")
            && !everything.contains("Admin")
            && !everything.contains("example.test")
    );

    // Deleted: told of nothing more.
    let id = made["id"].as_str().unwrap();
    assert_eq!(
        admin.delete(s.api(&format!("/webhooks/{id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    s.put(&admin, &b, "Clients/c.md", "later").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn a_delivery_is_retried_then_given_up_on_and_the_webhook_disabled() {
    let s = server_with(hooks(2)).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    // Two failures, then accepted: one delivery, three requests, the same id.
    let (url, received) = receiver(vec![500, 302]).await;
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": b, "secret": "0123456789abcdef"})).await;
    let made: Value = res.json().await.unwrap();
    assert_eq!(made["secret"], "0123456789abcdef");
    s.put(&admin, &b, "a.md", "one").await;
    let got = delivered(&s, &received, 3).await;
    assert!(got.iter().all(|d| d["id"] == got[0]["id"]));
    let v: Value = admin.get(s.api("/webhooks")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (v["webhooks"][0]["failures"].as_i64(), v["webhooks"][0]["last_status"].as_str()),
        (Some(0), Some("200"))
    );

    // A receiver that always fails: after the limit of deliveries given
    // up on in a row the webhook is disabled and asked nothing more.
    let (url, failing) = receiver(vec![500; 1000]).await;
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": b, "path": "Bad"})).await;
    let bad: Value = res.json().await.unwrap();
    for n in 0..crate::webhooks::FAILURE_LIMIT {
        s.put(&admin, &b, &format!("Bad/{n}.md"), "x").await;
        settled(&s).await;
    }
    let expected = 3 * crate::webhooks::FAILURE_LIMIT as usize;
    for _ in 0..400 {
        if failing.lock().unwrap().len() >= expected && s.state.outbox.pending() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let asked = failing.lock().unwrap().len();
    assert_eq!(asked, expected);
    let v: Value = admin.get(s.api("/webhooks")).send().await.unwrap().json().await.unwrap();
    let listed = v["webhooks"].as_array().unwrap().iter().find(|w| w["id"] == bad["id"]).unwrap();
    assert!(listed["disabled_at"].is_i64() && listed["last_status"] == "500", "{listed}");
    s.put(&admin, &b, "Bad/more.md", "x").await;
    settled(&s).await;
    assert_eq!(failing.lock().unwrap().len(), asked);
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(audit.to_string().contains("webhook.disabled") && audit.to_string().contains("webhook.created"));
}

#[tokio::test]
async fn a_webhook_follows_the_rights_of_its_account_at_each_delivery() {
    let s = server_with(hooks(0)).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    s.put(&admin, &b, "Clients/a.md", "one").await;
    s.put(&admin, &b, "Private/p.md", "hidden").await;
    let grants = json!([{"brain_id": b, "path": "Clients", "level": "read"}]);
    let (lin, lin_id) = s.invite(&admin, "lin@example.test", "guest", grants.clone()).await;
    let (url, received) = receiver(vec![]).await;
    // Only on what the account can read.
    for path in ["Private", ""] {
        let res = new_hook(&s, &lin, json!({"url": url, "brain_id": b, "path": path})).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let res = new_hook(&s, &lin, json!({"url": url, "brain_id": b, "path": "Clients"})).await;
    assert_eq!(res.status(), StatusCode::OK);
    // Nobody else sees or deletes it, the administrator included.
    let hook: Value = res.json().await.unwrap();
    let id = hook["id"].as_str().unwrap();
    let v: Value = admin.get(s.api("/webhooks")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["webhooks"], json!([]));
    assert_eq!(
        admin.delete(s.api(&format!("/webhooks/{id}"))).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    s.put(&admin, &b, "Clients/b.md", "two").await;
    delivered(&s, &received, 1).await;
    // The folder is taken back: the webhook stays, and learns nothing.
    let res = admin
        .delete(s.api(&format!("/brains/{b}/grants?path=Clients&user_id={lin_id}")))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    s.put(&admin, &b, "Clients/c.md", "three").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), 1);
    // The account is disabled: the same.
    let res = admin
        .put(s.api(&format!("/brains/{b}/grants")))
        .json(&json!({"path": "Clients", "user_id": lin_id, "level": "read"}))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    s.put(&admin, &b, "Clients/d.md", "four").await;
    delivered(&s, &received, 2).await;
    let user = s.state.svc.store.get_user(&lin_id).unwrap().unwrap();
    s.state.svc.store.update_user(&memex_core::User { disabled: true, ..user }).unwrap();
    s.put(&admin, &b, "Clients/e.md", "five").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn webhooks_respect_keys_open_instances_and_encrypted_brains() {
    let s = server_with(hooks(0)).await;
    let admin = s.admin().await;
    s.state.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let b = s.brain(&admin, "Notes").await;
    let (url, received) = receiver(vec![]).await;
    // A key needs the scope, and stays within its folders.
    let grants = json!([{"brain_id": b, "path": "Clients", "level": "read"}]);
    let (_, reader) = new_key(&s, &admin, "reader", &["notes:read"], grants.clone()).await;
    let with = |key: String, body: Value| {
        let url = s.api("/webhooks");
        async move { bare().post(url).bearer_auth(key).json(&body).send().await.unwrap() }
    };
    let res = with(reader, json!({"url": url, "brain_id": b, "path": "Clients"})).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let (key_id, key) = new_key(&s, &admin, "hooks", &["notes:read", "webhooks:manage"], grants).await;
    let res = with(key.clone(), json!({"url": url, "brain_id": b, "path": ""})).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = with(key.clone(), json!({"url": url, "brain_id": b, "path": "Clients"})).await;
    assert_eq!(res.status(), StatusCode::OK);
    s.put(&admin, &b, "Clients/a.md", "one").await;
    delivered(&s, &received, 1).await;
    // Revoking the key ends its webhooks.
    assert_eq!(
        admin.delete(s.api(&format!("/api-keys/{key_id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    s.put(&admin, &b, "Clients/b.md", "two").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(
        admin.get(s.api("/webhooks")).send().await.unwrap().json::<Value>().await.unwrap()["webhooks"],
        json!([])
    );

    // Where anyone can sign up, an administrator's webhook hears nothing
    // of other people's brains: not a new one, not one made before.
    let (lin, _) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let journal = s.brain(&lin, "Journal").await;
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": journal})).await;
    assert_eq!(res.status(), StatusCode::OK, "a closed instance: the administrator reads every brain");
    s.state.svc.store.set_setting("registration", "open").unwrap();
    s.put(&lin, &journal, "secret.md", "zebra").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), 1);
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": journal})).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    s.state.svc.store.set_setting("registration", "closed").unwrap();
}

#[tokio::test]
async fn an_encrypted_brain_has_no_webhooks() {
    let s = server_with(hooks(0)).await;
    s.state.svc.store.set_setting(memex_core::BRAIN_ENCRYPTION, "optional").unwrap();
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    let (url, received) = receiver(vec![]).await;
    assert_eq!(new_hook(&s, &admin, json!({"url": url, "brain_id": b})).await.status(), StatusCode::OK);
    s.put(&admin, &b, "a.md", "one").await;
    delivered(&s, &received, 1).await;
    // Encrypting the brain ends its webhooks: not even a path leaves.
    let res = admin.post(s.api("/me/recovery-key")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    assert_eq!(
        admin.post(s.api("/me/recovery-key/confirm")).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let res = admin.post(s.api(&format!("/brains/{b}/encrypt"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    settled(&s).await;
    let before = received.lock().unwrap().len();
    assert_eq!(
        admin.get(s.api("/webhooks")).send().await.unwrap().json::<Value>().await.unwrap()["webhooks"],
        json!([])
    );
    s.put(&admin, &b, "b.md", "two").await;
    settled(&s).await;
    assert_eq!(received.lock().unwrap().len(), before);
    let res = new_hook(&s, &admin, json!({"url": url, "brain_id": b})).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(res).await, "error-webhook-encrypted");
}

#[tokio::test]
async fn a_webhook_cannot_reach_what_only_the_server_reaches() {
    // The default: deliveries to private addresses are refused.
    let options = ApiOptions {
        integrations: Integrations { webhooks: true, webhook_backoff: Some(vec![]), ..Default::default() },
        ..Default::default()
    };
    let s = server_with(options).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    let (url, received) = receiver(vec![]).await;
    let port = url.rsplit(':').next().unwrap().split('/').next().unwrap().to_string();
    for bad in [
        url.clone(),
        format!("https://127.0.0.1:{port}/in"),
        "https://[::1]/in".to_string(),
        "https://10.1.2.3/in".to_string(),
        "https://192.168.1.1/in".to_string(),
        "https://172.16.0.1/in".to_string(),
        "https://169.254.169.254/latest/meta-data/".to_string(),
        "https://100.64.0.1/in".to_string(),
        "https://224.0.0.1/in".to_string(),
        "https://[fd00::1]/in".to_string(),
        "https://[fe80::1]/in".to_string(),
        "https://[::ffff:127.0.0.1]/in".to_string(),
        "https://0.0.0.0/in".to_string(),
        "https://user:pw@hooks.example/in".to_string(),
        "http://hooks.example/in".to_string(),
        "file:///etc/passwd".to_string(),
        "gopher://hooks.example/".to_string(),
    ] {
        let res = new_hook(&s, &admin, json!({"url": bad, "brain_id": b})).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(code_of(res).await, "error-webhook-url", "{bad}");
    }
    // A name says nothing until it is resolved, so one is accepted; when a
    // delivery leaves, the name resolves to this machine and nothing is sent.
    let res =
        new_hook(&s, &admin, json!({"url": format!("https://localhost:{port}/in"), "brain_id": b})).await;
    assert_eq!(res.status(), StatusCode::OK);
    s.put(&admin, &b, "a.md", "one").await;
    settled(&s).await;
    assert!(received.lock().unwrap().is_empty());
    let v: Value = admin.get(s.api("/webhooks")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["webhooks"][0]["last_status"], "the host resolves to a private address");
    assert_eq!(v["webhooks"][0]["failures"], 1);
    // The secret has its bounds too.
    let res =
        new_hook(&s, &admin, json!({"url": "https://hooks.example/in", "brain_id": b, "secret": "short"}))
            .await;
    assert_eq!(code_of(res).await, "error-webhook-secret");
}

// ----- G. Description of the API -------------------------------------------

#[tokio::test]
async fn the_description_of_the_api_is_served_to_anyone_and_is_the_same_everywhere() {
    let plain = server().await;
    let res = bare().get(plain.api("/openapi.json")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let doc: Value = res.json().await.unwrap();
    assert!(doc["paths"]["/api/v1/brains/{brain}/files/{path}"]["put"].is_object());
    // Nothing about the instance: one that turned everything on says the same.
    let other = server_with(hooks(0)).await;
    let same: Value = bare().get(other.api("/openapi.json")).send().await.unwrap().json().await.unwrap();
    assert_eq!(doc, same);
    assert!(!doc.to_string().contains("127.0.0.1"));

    let res = bare().get(plain.api("/docs")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
    let csp = res.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(csp.starts_with("default-src 'none'") && !csp.contains("script-src"), "{csp}");
    assert_eq!(res.headers()["x-frame-options"], "DENY");
    let page = res.text().await.unwrap();
    // Self-contained: no script, and nothing loaded from anywhere.
    assert!(page.contains("/api/v1/login-links") && !page.contains("<script") && !page.contains("http://"));
    assert!(!page.contains("https://") && !page.contains("src="), "the page fetches nothing");
}
