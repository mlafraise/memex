//! End-to-end tests: a real server on a local port, driven over HTTP.

use crate::{app, ApiOptions, AppState};
use axum::Router;
use futures_util::StreamExt;
use memex_auth::accounts;
use memex_service::Service;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

mod archive;
mod encryption;
mod events;
mod hardening;
mod hosted;
mod import;
mod integrations;
mod login;
mod semantic;

const PW: &str = "a-long-password";

struct Server {
    _dir: tempfile::TempDir,
    url: String,
    state: AppState,
    key: String,
}

async fn serve_router(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    format!("http://{addr}")
}

async fn server() -> Server {
    server_with(ApiOptions::default()).await
}

/// An instance whose operator allowed notification channels to send to
/// private addresses: the provider stand-ins of the tests are on this
/// machine.
fn local_sinks() -> ApiOptions {
    ApiOptions { notify_allow_private: true, ..Default::default() }
}

async fn server_with(options: ApiOptions) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let key = accounts::create_admin_key(&svc.store).unwrap();
    let state = AppState::new(svc, options);
    let url = serve_router(app(state.clone())).await;
    // What `memex serve` does when no public URL is configured.
    state.set_public_url(&url);
    Server { _dir: dir, url, state, key }
}

fn client() -> Client {
    Client::builder().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

impl Server {
    fn api(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.url)
    }

    /// Bootstraps the instance and returns a signed-in admin client.
    async fn admin(&self) -> Client {
        let c = client();
        let res = c
            .post(self.api("/auth/bootstrap"))
            .json(&json!({"key": self.key, "email": "admin@example.test", "name": "Admin", "password": PW}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
        c
    }

    async fn brain(&self, c: &Client, name: &str) -> String {
        let v: Value = c
            .post(self.api("/brains"))
            .json(&json!({"name": name}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["brain"]["id"].as_str().unwrap().to_string()
    }

    /// Id of the brain called `name` among those `c` sees.
    async fn brain_id(&self, c: &Client, name: &str) -> String {
        let v: Value = c.get(self.api("/brains")).send().await.unwrap().json().await.unwrap();
        let brains = v["brains"].as_array().unwrap();
        let found = brains.iter().find(|b| b["name"] == name).expect("brain");
        found["id"].as_str().unwrap().to_string()
    }

    async fn put(&self, c: &Client, brain: &str, path: &str, body: &str) -> Value {
        let res = c
            .put(self.api(&format!("/brains/{brain}/files/{path}")))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "PUT {path}");
        res.json().await.unwrap()
    }

    /// Invites a user and returns their signed-in client and id.
    async fn invite(&self, admin: &Client, email: &str, role: &str, grants: Value) -> (Client, String) {
        let v: Value = admin
            .post(self.api("/invitations"))
            .json(&json!({"role": role, "grants": grants}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
        let c = client();
        let res = c
            .post(self.api(&format!("/invite/{token}")))
            .json(&json!({"email": email, "name": email.split('@').next().unwrap(), "password": PW, "locale": "fr"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        (c, v["user"]["id"].as_str().unwrap().to_string())
    }
}

async fn tree_paths(s: &Server, c: &Client, brain: &str) -> Vec<String> {
    let v: Value = c.get(s.api(&format!("/brains/{brain}/tree"))).send().await.unwrap().json().await.unwrap();
    v["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn bootstrap_login_and_profile() {
    let s = server().await;
    let v: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["setup_required"], true);
    assert_eq!(v["languages"].as_array().unwrap().len(), 2);

    // Wrong key, then the right one; a second bootstrap is refused.
    let bad = client()
        .post(s.api("/auth/bootstrap"))
        .json(&json!({"key": "nope", "email": "a@b.io", "name": "A", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);
    let admin = s.admin().await;
    let again = client()
        .post(s.api("/auth/bootstrap"))
        .json(&json!({"key": s.key, "email": "x@b.io", "name": "X", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), StatusCode::CONFLICT);

    let me: Value = admin.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(me["can_create_brain"], true);
    assert_eq!(client().get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // Profile and password.
    let v: Value = admin
        .patch(s.api("/me"))
        .json(&json!({"locale": "fr-FR", "name": "Ada"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!((v["user"]["locale"].as_str(), v["user"]["name"].as_str()), (Some("fr"), Some("Ada")));
    let res = admin
        .post(s.api("/me/password"))
        .json(&json!({"current": PW, "new": "another-long-one"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(admin.get(s.api("/me")).send().await.unwrap().status(), StatusCode::OK, "stays signed in");

    // Login, error code, logout.
    let c = client();
    let res = c
        .post(s.api("/auth/login"))
        .json(&json!({"email": "admin@example.test", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["error"]["code"], "error-credentials");
    let res = c
        .post(s.api("/auth/login"))
        .json(&json!({"email": "ADMIN@example.test", "password": "another-long-one"}))
        .send()
        .await
        .unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"), "{cookie}");
    assert_eq!(c.post(s.api("/auth/logout")).send().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(c.get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // App clients get a bearer token instead of a cookie.
    let v: Value = client()
        .post(s.api("/auth/login"))
        .json(
            &json!({"email": "admin@example.test", "password": "another-long-one", "device_name": "laptop"}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = v["token"].as_str().unwrap();
    assert!(token.starts_with("mxs_"));
    let res = Client::new().get(s.api("/me")).bearer_auth(token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn login_is_rate_limited() {
    let s = server().await;
    s.admin().await;
    let c = client();
    let mut last = StatusCode::OK;
    for _ in 0..12 {
        last = c
            .post(s.api("/auth/login"))
            .json(&json!({"email": "admin@example.test", "password": "wrong-wrong-wrong"}))
            .send()
            .await
            .unwrap()
            .status();
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn files_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Mon agence").await;
    let v = s.put(&admin, &b, "Clients/Boulangerie Martin/brief.md", "# Brief\n\none\n\ntwo\n").await;
    assert_eq!(v["outcome"], "written");
    let h0 = v["meta"]["hash"].as_str().unwrap().to_string();

    let res = admin
        .get(s.api(&format!("/brains/{b}/files/Clients/Boulangerie%20Martin/brief.md")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["x-memex-hash"], h0.as_str());
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));
    assert!(res.headers()["content-security-policy"].to_str().unwrap().contains("sandbox"));
    assert_eq!(res.text().await.unwrap(), "# Brief\n\none\n\ntwo\n");

    // Concurrent edit merged through the API.
    s.put(&admin, &b, "Clients/Boulangerie Martin/brief.md", "# Brief\n\none\n\ntwo (server)\n").await;
    let res = admin
        .put(s.api(&format!("/brains/{b}/files/Clients/Boulangerie Martin/brief.md?mode=merge&base={h0}")))
        .body("# Brief\n\none (mine)\n\ntwo\n")
        .send()
        .await
        .unwrap();
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["outcome"], "merged");
    assert_eq!(v["content"], "# Brief\n\none (mine)\n\ntwo (server)\n");

    // If-Match conflict and create mode.
    let res =
        admin.put(s.api(&format!("/brains/{b}/files/x.md?if_match=stale"))).body("x").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    s.put(&admin, &b, "x.md", "x").await;
    let res =
        admin.put(s.api(&format!("/brains/{b}/files/x.md?mode=create"))).body("y").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);

    // Attachments that could run script are never served inline.
    s.put(&admin, &b, "evil.html", "<script>alert(1)</script>").await;
    let res = admin.get(s.api(&format!("/brains/{b}/files/evil.html"))).send().await.unwrap();
    assert_eq!(res.headers()["content-disposition"], "attachment");
    assert_eq!(res.headers()["content-type"], "application/octet-stream");

    // Path traversal.
    let res = admin.get(s.api(&format!("/brains/{b}/files/..%2F..%2Fmemex.db"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Move, folder, history, search, links, graph, changes, delete.
    let res = admin
        .post(s.api(&format!("/brains/{b}/move")))
        .json(&json!({"from": "x.md", "to": "Notes/x.md"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    admin.post(s.api(&format!("/brains/{b}/folders"))).json(&json!({"path": "Empty"})).send().await.unwrap();
    s.put(&admin, &b, "Notes/y.md", "see [[x]] and [[brief]]").await;
    assert!(tree_paths(&s, &admin, &b).await.contains(&"Empty".to_string()));
    let v: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Clients/Boulangerie Martin/brief.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let changes = v["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    let old = changes[2]["seq"].as_i64().unwrap();
    let res = admin
        .get(s.api(&format!("/brains/{b}/files/Clients/Boulangerie Martin/brief.md?seq={old}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "# Brief\n\none\n\ntwo\n");
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/search?q=boul"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 1);
    let v: Value = admin
        .get(s.api(&format!("/brains/{b}/links/Notes/x.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["incoming"], json!(["Notes/y.md"]));
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/graph"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["edges"].as_array().unwrap().len(), 2);
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/changes?limit=3"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["changes"].as_array().unwrap().len(), 3);
    let v: Value =
        admin.delete(s.api(&format!("/brains/{b}/files/Notes"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["deleted"], 2);

    // Oversized upload is refused.
    let big = vec![b'a'; 51 * 1024 * 1024];
    let res = admin.put(s.api(&format!("/brains/{b}/files/big.bin"))).body(big).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn invited_guest_sees_only_its_folder() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/Martin/brief.md", "brief").await;
    s.put(&admin, &b, "Finance/budget.md", "secret").await;
    let (guest, guest_id) = s
        .invite(
            &admin,
            "guest@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Clients/Martin", "level": "read"}]),
        )
        .await;

    assert_eq!(
        tree_paths(&s, &guest, &b).await,
        vec!["Clients", "Clients/Martin", "Clients/Martin/brief.md"]
    );
    let res = guest.get(s.api(&format!("/brains/{b}/files/Finance/budget.md"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = guest
        .put(s.api(&format!("/brains/{b}/files/Clients/Martin/brief.md")))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value =
        guest.get(s.api(&format!("/brains/{b}/search?q=secret"))).send().await.unwrap().json().await.unwrap();
    assert!(v["hits"].as_array().unwrap().is_empty());

    // No admin surface, no brain creation, no sharing.
    for path in ["/admin/settings", "/admin/audit", "/admin/notify/channels", "/admin/update"] {
        assert_eq!(guest.get(s.api(path)).send().await.unwrap().status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        guest.post(s.api("/brains")).json(&json!({"name": "X"})).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let res =
        guest.post(s.api("/invitations")).json(&json!({"role": "guest", "grants": []})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = guest
        .put(s.api(&format!("/brains/{b}/grants")))
        .json(&json!({"path": "Clients/Martin", "user_id": guest_id, "level": "owner"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value = guest.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["users"].as_array().unwrap().len(), 1, "a guest only sees itself");

    // The admin upgrades the guest; the change is effective immediately.
    let res = admin
        .put(s.api(&format!("/brains/{b}/grants")))
        .json(&json!({"path": "Clients/Martin", "user_id": guest_id, "level": "editor"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = guest
        .put(s.api(&format!("/brains/{b}/files/Clients/Martin/brief.md")))
        .body("edited")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/grants"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["grants"].as_array().unwrap().len(), 2);

    // Disabling the account closes its sessions.
    let res = admin
        .patch(s.api(&format!("/users/{guest_id}")))
        .json(&json!({"disabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(guest.get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // A member may only invite into folders it owns.
    let (member, _) = s
        .invite(
            &admin,
            "member@example.test",
            "member",
            json!([{"brain_id": b, "path": "Clients", "level": "editor"}]),
        )
        .await;
    let res = member
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "grants": [{"brain_id": b, "path": "Clients", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = member
        .post(s.api("/invitations"))
        .json(&json!({"role": "admin", "grants": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cross_site_requests_are_refused() {
    let s = server().await;
    let admin = s.admin().await;
    let post = |origin: String, name: &str| {
        admin.post(s.api("/brains")).header("origin", origin).json(&json!({"name": name})).send()
    };
    assert_eq!(post("https://evil.test".into(), "X").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(post(s.url.clone(), "X").await.unwrap().status(), StatusCode::OK);
    // Same host, wrong scheme: not our origin.
    assert_eq!(
        post(s.url.replace("http://", "https://"), "Y").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // Changing the e-mail address needs the password.
    let res = admin.patch(s.api("/me")).json(&json!({"email": "new@example.test"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = admin
        .patch(s.api("/me"))
        .json(&json!({"email": "new@example.test", "current_password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_reset_link_and_settings() {
    let s = server().await;
    let admin = s.admin().await;
    let (_, guest_id) = s.invite(&admin, "g@example.test", "guest", json!([])).await;
    let v: Value = admin
        .post(s.api(&format!("/users/{guest_id}/reset-link")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let v: Value =
        client().get(s.api(&format!("/password-reset/{token}"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["email"], "g@example.test");
    let c = client();
    let res = c
        .post(s.api(&format!("/password-reset/{token}")))
        .json(&json!({"password": "brand-new-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(c.get(s.api("/me")).send().await.unwrap().status(), StatusCode::OK);
    let res = client()
        .post(s.api(&format!("/password-reset/{token}")))
        .json(&json!({"password": "brand-new-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // Asking for a reset never reveals whether the account exists.
    for email in ["g@example.test", "ghost@example.test"] {
        let res =
            client().post(s.api("/password-reset")).json(&json!({"email": email})).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
    }

    let v: Value = admin
        .patch(s.api("/admin/settings"))
        .json(&json!({"instance_name": "Mon agence", "allow_member_brains": true, "update_mode": "auto"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!((v["instance_name"].as_str(), v["update_mode"].as_str()), (Some("Mon agence"), Some("auto")));
    let res =
        admin.patch(s.api("/admin/settings")).json(&json!({"update_mode": "yolo"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(v["entries"].as_array().unwrap().iter().any(|e| e["action"] == "settings.updated"));
    let v: Value = admin.get(s.api("/admin/update")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["current"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn notification_channels_and_test_button() {
    use axum::routing::post;
    let received: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
    let sink = received.clone();
    let hook = serve_router(Router::new().route(
        "/hook",
        post(move |axum::Json(v): axum::Json<Value>| {
            let sink = sink.clone();
            async move {
                sink.lock().unwrap().push(v);
            }
        }),
    ))
    .await;

    let s = server_with(local_sinks()).await;
    let admin = s.admin().await;
    let v: Value = admin.get(s.api("/admin/notify/providers")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["providers"].as_array().unwrap().len(), 6);

    let res = admin
        .post(s.api("/admin/notify/channels"))
        .json(&json!({"kind": "webhook", "config": {}}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST, "missing url");
    let v: Value = admin
        .post(s.api("/admin/notify/channels"))
        .json(&json!({"kind": "webhook", "name": "Team", "config": {"url": format!("{hook}/hook"), "secret": "s3cret"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = v["channel"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["channel"]["config"]["secret"], "", "secrets are never sent back");
    assert_eq!(v["channel"]["config"]["secret_set"], true);

    let v: Value = admin
        .post(s.api(&format!("/admin/notify/channels/{id}/test")))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(received.lock().unwrap().len(), 1);

    // Editing without re-typing the secret keeps it.
    let v: Value = admin
        .patch(s.api(&format!("/admin/notify/channels/{id}")))
        .json(&json!({"name": "Renamed", "config": {"url": format!("{hook}/hook"), "secret": ""}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (v["channel"]["name"].as_str(), v["channel"]["config"]["secret_set"].as_bool()),
        (Some("Renamed"), Some(true))
    );

    // Preferences: the user opts in to the shared webhook for one event.
    let v: Value = admin.get(s.api("/me/notifications")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["channels"][0]["address_kind"], "none");
    assert!(v["events"].as_array().unwrap().iter().all(|e| e["event"] != "test"));
    let res = admin
        .put(s.api("/me/notifications"))
        .json(&json!({"contacts": {"telegram": "12345"}, "prefs": [{"event": "ai_connected", "channel_id": id}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = admin
        .put(s.api("/me/notifications"))
        .json(&json!({"contacts": {"phone": "not a number"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let me = s.state.svc.store.get_user_by_email("admin@example.test").unwrap().unwrap().0;
    let p = crate::notifier::params(&[("client", "Claude"), ("url", "https://x.test")]);
    assert_eq!(s.state.notify_user(&me, memex_notify::Event::AiConnected, p.clone()).await, 1);
    // A secret-bearing event never goes to a shared destination.
    assert_eq!(s.state.notify_user(&me, memex_notify::Event::PasswordReset, p).await, 0);
    assert_eq!(received.lock().unwrap().len(), 2);

    assert_eq!(
        admin.delete(s.api(&format!("/admin/notify/channels/{id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
}

fn query_param(url: &str, key: &str) -> Option<String> {
    url::Url::parse(url).unwrap().query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.to_string())
}

#[tokio::test]
async fn oauth_flow_end_to_end() {
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/a.md", "a").await;
    s.put(&admin, &b, "Process/p.md", "p").await;
    s.put(&admin, &b, "Finance/f.md", "f").await;
    let anon = Client::new();

    // Discovery.
    let meta: Value = anon
        .get(format!("{}/.well-known/oauth-authorization-server", s.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["issuer"], s.url.as_str());
    assert_eq!(meta["token_endpoint"], format!("{}/oauth/token", s.url));
    let res = anon
        .get(format!("{}/.well-known/oauth-protected-resource/mcp", s.url))
        .header("origin", "https://app.test")
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["access-control-allow-origin"], "*");
    let prm: Value = res.json().await.unwrap();
    assert_eq!(prm["resource"], format!("{}/mcp", s.url));

    // Dynamic registration.
    let res = anon
        .post(format!("{}/oauth/register", s.url))
        .json(&json!({"client_name": "Claude", "redirect_uris": [CALLBACK]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let reg: Value = res.json().await.unwrap();
    let client_id = reg["client_id"].as_str().unwrap().to_string();

    // Consent screen data requires a session.
    let params = json!({
        "response_type": "code", "client_id": client_id, "redirect_uri": CALLBACK, "state": "xyz",
        "code_challenge": memex_auth::crypto::pkce_challenge(VERIFIER), "code_challenge_method": "S256",
        "resource": format!("{}/mcp", s.url),
    });
    let query: Vec<(String, String)> = params
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect();
    let res = anon.get(s.api("/oauth/consent")).query(&query).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let info: Value =
        admin.get(s.api("/oauth/consent")).query(&query).send().await.unwrap().json().await.unwrap();
    assert_eq!(info["client"]["name"], "Claude");
    assert_eq!(info["client"]["redirect_host"], "claude.ai");
    let folders: Vec<&str> = info["brains"][0]["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(folders, vec!["Clients", "Finance", "Process"]);

    // A tampered redirect URI is reported on the page, never redirected to.
    let mut evil = query.clone();
    evil.iter_mut().find(|(k, _)| k == "redirect_uri").unwrap().1 = "https://evil.test/cb".into();
    let v: Value =
        admin.get(s.api("/oauth/consent")).query(&evil).send().await.unwrap().json().await.unwrap();
    assert!(v["error"].is_object() && v.get("redirect").is_none() && v.get("return_url").is_none());
    // A protocol error is shown too; the page never navigates by itself.
    let mut bad = query.clone();
    bad.iter_mut().find(|(k, _)| k == "code_challenge_method").unwrap().1 = "plain".into();
    let v: Value = admin.get(s.api("/oauth/consent")).query(&bad).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["error"]["code"], "invalid_request");
    assert!(v["return_url"].as_str().unwrap().starts_with(CALLBACK) && v.get("redirect").is_none());

    // Refusal.
    let v: Value = admin
        .post(s.api("/oauth/consent"))
        .json(&json!({"params": params, "approve": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(v["redirect"].as_str().unwrap().contains("error=access_denied"));

    // Approval: Clients read/write, Process read-only, Finance not shared.
    let v: Value = admin
        .post(s.api("/oauth/consent"))
        .json(&json!({"params": params, "approve": true, "restrictions": [
            {"brain_id": b, "path": "Clients", "level": "editor"},
            {"brain_id": b, "path": "Process", "level": "read"},
        ]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let redirect = v["redirect"].as_str().unwrap();
    assert!(redirect.starts_with(CALLBACK));
    assert_eq!(query_param(redirect, "state").as_deref(), Some("xyz"));
    let code = query_param(redirect, "code").unwrap();

    // Token exchange (CORS-open, never cached).
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", CALLBACK),
        ("client_id", &client_id),
        ("code_verifier", VERIFIER),
    ];
    let res = anon
        .post(format!("{}/oauth/token", s.url))
        .header("origin", "https://app.test")
        .form(&form)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["cache-control"], "no-store");
    assert_eq!(res.headers()["access-control-allow-origin"], "*");
    let tokens: Value = res.json().await.unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let res = anon.post(format!("{}/oauth/token", s.url)).form(&form).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST, "codes are single use");
    // …and replaying the code killed the token obtained with it.
    assert_eq!(
        anon.get(s.api("/brains")).bearer_auth(&access).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    // Do it again cleanly.
    let v: Value = admin
        .post(s.api("/oauth/consent"))
        .json(&json!({"params": params, "approve": true, "restrictions": [
            {"brain_id": b, "path": "Clients", "level": "editor"},
            {"brain_id": b, "path": "Process", "level": "read"},
            {"brain_id": "unknown", "path": "", "level": "editor"},
        ]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = query_param(v["redirect"].as_str().unwrap(), "code").unwrap();
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", CALLBACK),
        ("client_id", &client_id),
        ("code_verifier", VERIFIER),
    ];
    let tokens: Value =
        anon.post(format!("{}/oauth/token", s.url)).form(&form).send().await.unwrap().json().await.unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let ai = |path: &str| anon.get(s.api(path)).bearer_auth(&access);

    // The token sees exactly what was ticked.
    let v: Value = ai(&format!("/brains/{b}/tree")).send().await.unwrap().json().await.unwrap();
    let seen: Vec<&str> =
        v["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!(seen, vec!["Clients", "Clients/a.md", "Process", "Process/p.md"]);
    assert_eq!(
        ai(&format!("/brains/{b}/files/Finance/f.md")).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let put = |path: &str| {
        anon.put(s.api(&format!("/brains/{b}/files/{path}"))).bearer_auth(&access).body("by claude")
    };
    assert_eq!(put("Clients/a.md").send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(put("Process/p.md").send().await.unwrap().status(), StatusCode::FORBIDDEN);
    // A delegated client cannot manage the account or the instance.
    for path in ["/me/authorizations", "/admin/settings", "/users", &format!("/brains/{b}/grants")] {
        assert_eq!(ai(path).send().await.unwrap().status(), StatusCode::FORBIDDEN, "{path}");
    }
    let v: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Clients/a.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (v["changes"][0]["client"].as_str(), v["changes"][0]["author_name"].as_str()),
        (Some("Claude"), Some("Admin"))
    );

    // Refresh, then revoke from "Connected AIs".
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
        ("client_id", client_id.as_str()),
    ];
    let fresh: Value =
        anon.post(format!("{}/oauth/token", s.url)).form(&form).send().await.unwrap().json().await.unwrap();
    let access2 = fresh["access_token"].as_str().unwrap();
    assert_eq!(
        anon.get(s.api("/brains")).bearer_auth(&access).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        anon.get(s.api("/brains")).bearer_auth(access2).send().await.unwrap().status(),
        StatusCode::OK
    );
    let v: Value = admin.get(s.api("/me/authorizations")).send().await.unwrap().json().await.unwrap();
    let list = v["authorizations"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["restrictions"].as_array().unwrap().len(), 2);
    let id = list[0]["id"].as_str().unwrap();
    assert_eq!(
        admin.delete(s.api(&format!("/me/authorizations/{id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        anon.get(s.api("/brains")).bearer_auth(access2).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

async fn open_ws(
    s: &Server,
    c: &Client,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    // Borrow the session cookie from the reqwest client through a login round trip.
    let res =
        c.post(s.api("/auth/login")).json(&json!({"email": "x", "password": "x"})).send().await.unwrap();
    drop(res);
    let cookie = session_cookie_of(s, c).await;
    let mut req =
        format!("{}/api/v1/events", s.url.replace("http://", "ws://")).into_client_request().unwrap();
    req.headers_mut().insert("cookie", cookie.parse().unwrap());
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

/// Opens a fresh session for the user behind `c` and returns it as a Cookie header.
async fn session_cookie_of(s: &Server, c: &Client) -> String {
    let me: Value = c.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    let user = s.state.svc.store.get_user(me["user"]["id"].as_str().unwrap()).unwrap().unwrap();
    let token = accounts::open_session(&s.state.svc.store, &user, "ws").unwrap();
    format!("{}={token}", crate::extract::SESSION_COOKIE)
}

async fn next_event(
    ws: &mut (impl StreamExt<
        Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
    > + Unpin),
) -> Option<Value> {
    loop {
        let msg = tokio::time::timeout(std::time::Duration::from_millis(700), ws.next()).await.ok()??.ok()?;
        if let tokio_tungstenite::tungstenite::Message::Text(t) = msg {
            return serde_json::from_str(t.as_str()).ok();
        }
    }
}

#[tokio::test]
async fn events_are_filtered_by_rights() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/a.md", "a").await;
    let (guest, _) = s
        .invite(
            &admin,
            "g@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Clients", "level": "read"}]),
        )
        .await;
    let mut admin_ws = open_ws(&s, &admin).await;
    let mut guest_ws = open_ws(&s, &guest).await;

    s.put(&admin, &b, "Finance/secret.md", "s").await;
    s.put(&admin, &b, "Clients/a.md", "a2").await;
    let first = next_event(&mut admin_ws).await.unwrap();
    assert_eq!(
        (first["type"].as_str(), first["change"]["path"].as_str()),
        (Some("changed"), Some("Finance/secret.md"))
    );
    assert_eq!(next_event(&mut admin_ws).await.unwrap()["change"]["path"], "Clients/a.md");
    // The guest only hears about the folder it can read.
    let ev = next_event(&mut guest_ws).await.unwrap();
    assert_eq!(ev["change"]["path"], "Clients/a.md");
    assert!(next_event(&mut guest_ws).await.is_none());

    // Public URL changes are broadcast to everyone.
    s.state.set_public_url("https://random-words.trycloudflare.com/");
    let ev = next_event(&mut guest_ws).await.unwrap();
    assert_eq!(
        (ev["type"].as_str(), ev["url"].as_str()),
        (Some("public_url"), Some("https://random-words.trycloudflare.com"))
    );
    let v: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["public_url"], "https://random-words.trycloudflare.com");

    // A stream ends with its session: once the guest is disabled it hears nothing more.
    let v: Value = guest.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    let guest_id = v["user"]["id"].as_str().unwrap().to_string();
    admin.patch(s.api(&format!("/users/{guest_id}"))).json(&json!({"disabled": true})).send().await.unwrap();
    while next_event(&mut guest_ws).await.is_some() {}
    s.put(&admin, &b, "Clients/a.md", "a3").await;
    assert!(next_event(&mut guest_ws).await.is_none());

    // No cookie, or a foreign Origin: no stream.
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let url = format!("{}/api/v1/events", s.url.replace("http://", "ws://"));
    assert!(tokio_tungstenite::connect_async(url.clone().into_client_request().unwrap()).await.is_err());
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("cookie", session_cookie_of(&s, &admin).await.parse().unwrap());
    req.headers_mut().insert("origin", "https://evil.test".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(req).await.is_err());
}

#[tokio::test]
async fn ui_shell_and_fallbacks() {
    let s = server().await;
    let c = client();
    for path in ["/", "/b/agence/Clients/brief.md", "/oauth/authorize?client_id=x", "/invite/abc"] {
        let res = c.get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
        assert!(res.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
        assert_eq!(res.headers()["referrer-policy"], "no-referrer");
        assert_eq!(res.headers()["x-frame-options"], "DENY");
    }
    let res = c.get(s.api("/nope")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "error-not-found");
    assert_eq!(c.get(format!("{}/missing.js", s.url)).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let v: Value = c.get(format!("{}/health", s.url)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["status"], "ok");
}

/// Runs the whole OAuth dance for `user` and returns an access token.
async fn oauth_access_token(s: &Server, user: &Client, restrictions: Value) -> String {
    oauth_access_token_with(s, user, restrictions, false).await
}

/// Same, choosing whether the client may create brains.
async fn oauth_access_token_with(
    s: &Server,
    user: &Client,
    restrictions: Value,
    create_brains: bool,
) -> String {
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CALLBACK: &str = "http://127.0.0.1:7777/callback";
    let anon = Client::new();
    let reg: Value = anon
        .post(format!("{}/oauth/register", s.url))
        .json(&json!({"client_name": "Claude", "redirect_uris": [CALLBACK]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let client_id = reg["client_id"].as_str().unwrap();
    let params = json!({
        "response_type": "code", "client_id": client_id, "redirect_uri": CALLBACK,
        "code_challenge": memex_auth::crypto::pkce_challenge(VERIFIER), "code_challenge_method": "S256",
    });
    let v: Value = user
        .post(s.api("/oauth/consent"))
        .json(&json!({
            "params": params, "approve": true, "restrictions": restrictions, "create_brains": create_brains,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = query_param(v["redirect"].as_str().unwrap(), "code").unwrap();
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", client_id),
        ("code_verifier", VERIFIER),
    ];
    let tokens: Value =
        anon.post(format!("{}/oauth/token", s.url)).form(&form).send().await.unwrap().json().await.unwrap();
    tokens["access_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn mcp_through_the_full_stack() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/brief.md", "# Brief\n\nhello").await;
    s.put(&admin, &b, "Finance/budget.md", "secret").await;
    let anon = Client::new();
    let rpc =
        |method: &str, params: Value| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});

    // No token: the client is told where to find the authorization server.
    for path in ["/mcp", "/mcp/"] {
        let res =
            anon.post(format!("{}{path}", s.url)).json(&rpc("tools/list", json!({}))).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
        let challenge = res.headers()["www-authenticate"].to_str().unwrap().to_string();
        assert_eq!(
            challenge,
            format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"", s.url)
        );
    }
    // A session cookie is not a way in.
    let res = admin.post(format!("{}/mcp", s.url)).json(&rpc("tools/list", json!({}))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let token =
        oauth_access_token(&s, &admin, json!([{"brain_id": b, "path": "Clients", "level": "editor"}])).await;
    let call = |body: Value| anon.post(format!("{}/mcp", s.url)).bearer_auth(&token).json(&body);

    let res = call(rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()["content-type"].to_str().unwrap().starts_with("application/json"),
        "must not be SSE"
    );
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["result"]["serverInfo"]["name"], "memex");

    let v: Value = call(rpc("tools/list", json!({}))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["result"]["tools"].as_array().unwrap().len(), 14);

    let tool = |name: &str, args: Value| call(rpc("tools/call", json!({"name": name, "arguments": args})));
    let v: Value = tool("list_directory", json!({"brain": b, "recursive": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Clients/brief.md") && !text.contains("Finance"), "{text}");
    let v: Value = tool("read_note", json!({"brain": b, "path": "Finance/budget.md"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["result"]["isError"], true);
    let v: Value =
        tool("append_note", json!({"brain": b, "path": "Clients/brief.md", "content": "added by AI"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_ne!(v["result"]["isError"], true, "{v}");
    let v: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Clients/brief.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (v["changes"][0]["via"].as_str(), v["changes"][0]["client"].as_str()),
        (Some("mcp"), Some("Claude"))
    );

    // Creating a brain was not part of this consent.
    let v: Value =
        tool("create_brain", json!({"name": "Research"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["result"]["isError"], true, "{v}");

    // GET would be an SSE stream: not offered.
    let res = anon.get(format!("{}/mcp", s.url)).bearer_auth(&token).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ai_creates_a_brain_when_the_consent_allows_it() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let anon = Client::new();
    // Nothing shared, only the right to create brains.
    let token = oauth_access_token_with(&s, &admin, json!([]), true).await;
    let tool = |name: &str, args: Value| {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args},
        });
        let req = anon.post(format!("{}/mcp", s.url)).bearer_auth(&token).json(&body);
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let text = |v: &Value| v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();

    let v = tool("create_brain", json!({"name": "Research"})).await;
    assert_ne!(v["result"]["isError"], true, "{v}");
    assert!(text(&v).contains("research"), "{v}");

    // The AI works in the brain it created, and still sees nothing else.
    let listed = text(&tool("list_brains", json!({})).await);
    assert!(listed.contains("research") && !listed.contains(&b), "{listed}");
    let v = tool("write_note", json!({"brain": "research", "path": "note.md", "content": "# Hi"})).await;
    assert_ne!(v["result"]["isError"], true, "{v}");
    let v = tool("list_directory", json!({"brain": b})).await;
    assert_eq!(v["result"]["isError"], true, "{v}");

    // The person owns the brain and sees what the consent covers.
    let v: Value = admin.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
    assert!(v.to_string().contains("research"), "{v}");
    let v: Value = admin.get(s.api("/me/authorizations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["authorizations"][0]["create_brains"], true);
    assert_eq!(v["authorizations"][0]["restrictions"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_over_http() {
    use memex_sync::client::SyncClient;
    use memex_sync::http::HttpTransport;
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/brief.md", "v1").await;
    let v: Value = client()
        .post(s.api("/auth/login"))
        .json(&json!({"email": "admin@example.test", "password": PW, "device_name": "laptop"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = v["token"].as_str().unwrap().to_string();
    let dir = tempfile::tempdir().unwrap();
    let (url, brain, root) = (s.url.clone(), b.clone(), dir.path().to_path_buf());
    let local = root.join("local");
    let report = tokio::task::spawn_blocking(move || {
        let t = HttpTransport::new(&url, &brain, &token).unwrap();
        let mut c = SyncClient::new(t, &root.join("local"), &root.join("state.json")).unwrap();
        c.device_id = "laptop-1".into();
        let first = c.sync_once().unwrap();
        assert_eq!(first.downloaded, vec!["Clients/brief.md"]);
        std::fs::write(root.join("local/Clients/brief.md"), "v2 from laptop").unwrap();
        std::fs::write(root.join("local/new.md"), "new").unwrap();
        c.sync_once().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(report.uploaded, vec!["Clients/brief.md", "new.md"]);
    assert!(local.join("new.md").exists());
    let res = admin.get(s.api(&format!("/brains/{b}/files/Clients/brief.md"))).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), "v2 from laptop");
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/history/new.md"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["changes"][0]["via"], "sync");
    // Unauthenticated sync is refused.
    assert_eq!(
        Client::new().get(s.api(&format!("/sync/{b}/snapshot"))).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_user_deletes_their_own_account() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let grants = json!([{"brain_id": b, "path": "", "level": "editor"}]);
    let (lin, lin_id) = s.invite(&admin, "lin@example.test", "member", grants).await;
    s.put(&lin, &b, "by-lin.md", "written by lin").await;
    let token = oauth_access_token(&s, &lin, json!([{"brain_id": b, "path": "", "level": "read"}])).await;
    let delete = |c: &Client, password: &str| {
        let req = c.delete(s.api("/me")).json(&json!({"password": password}));
        async move { req.send().await.unwrap() }
    };

    // The password is required, and checked.
    assert!(lin.delete(s.api("/me")).send().await.unwrap().status().is_client_error());
    let wrong = delete(&lin, "not-my-password").await;
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    let v: Value = wrong.json().await.unwrap();
    assert_eq!(v["error"]["code"], "error-credentials");
    // An AI client acting for the user cannot do it.
    let delegated = client()
        .delete(s.api("/me"))
        .bearer_auth(&token)
        .json(&json!({"password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(delegated.status(), StatusCode::FORBIDDEN);
    // The only administrator cannot leave.
    let last = delete(&admin, PW).await;
    assert_eq!(last.status(), StatusCode::CONFLICT);
    let v: Value = last.json().await.unwrap();
    assert_eq!(v["error"]["code"], "error-last-admin");

    let gone = delete(&lin, PW).await;
    assert_eq!(gone.status(), StatusCode::NO_CONTENT);
    // The session, the AI connection and the login are gone with the account…
    assert_eq!(lin.get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let ai = client().get(s.api("/brains")).bearer_auth(&token).send().await.unwrap();
    assert_eq!(ai.status(), StatusCode::UNAUTHORIZED);
    let login = client()
        .post(s.api("/auth/login"))
        .json(&json!({"email": "lin@example.test", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::UNAUTHORIZED);
    let users: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert!(users["users"].as_array().unwrap().iter().all(|u| u["id"] != lin_id));
    let grants: Value =
        admin.get(s.api(&format!("/brains/{b}/grants"))).send().await.unwrap().json().await.unwrap();
    assert!(grants["grants"].as_array().unwrap().iter().all(|g| g["user_id"] != lin_id));
    // …while what they wrote stays, under their name.
    let history: Value = admin
        .get(s.api(&format!("/brains/{b}/history/by-lin.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["changes"][0]["author_name"], "lin");
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(audit.to_string().contains("user.deleted_own_account"));
}

#[tokio::test]
async fn renames_show_as_moves_in_history_and_change_feeds() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Clients/draft.md", "text").await;
    s.put(&admin, &b, "Secret/plan.md", "hidden").await;
    let grants = json!([{"brain_id": b, "path": "Clients", "level": "read"}]);
    let (guest, _) = s.invite(&admin, "guest@example.test", "guest", grants).await;
    let mv = |from: &str, to: &str| {
        let req = admin.post(s.api(&format!("/brains/{b}/move"))).json(&json!({"from": from, "to": to}));
        async move { assert_eq!(req.send().await.unwrap().status(), StatusCode::NO_CONTENT) }
    };
    mv("Clients/draft.md", "Clients/final.md").await;
    mv("Secret/plan.md", "Clients/plan.md").await;
    let get = |c: &Client, path: String| {
        let req = c.get(s.api(&path));
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };

    let history = get(&admin, format!("/brains/{b}/history/Clients/final.md")).await;
    assert_eq!(history["changes"][0]["moved_from"], "Clients/draft.md");
    assert_eq!(history["changes"][0]["moved_to"], Value::Null);
    let feed = get(&admin, format!("/brains/{b}/changes")).await;
    let entry = |feed: &Value, path: &str, op: &str| {
        feed["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["path"] == path && c["op"] == op)
            .cloned()
            .unwrap()
    };
    assert_eq!(entry(&feed, "Clients/draft.md", "delete")["moved_to"], "Clients/final.md");
    assert_eq!(entry(&feed, "Clients/plan.md", "put")["moved_from"], "Secret/plan.md");
    // The sync feed says the same.
    let sync = get(&admin, format!("/sync/{b}/changes?since=0")).await;
    assert_eq!(entry(&sync, "Clients/final.md", "put")["moved_from"], "Clients/draft.md");
    assert_eq!(entry(&sync, "Clients/final.md", "put")["author_name"], "Admin");
    assert_eq!(entry(&sync, "Clients/final.md", "put")["via"], "web");

    // Someone who cannot read where a file came from is not told.
    let feed = get(&guest, format!("/brains/{b}/changes")).await;
    assert_eq!(entry(&feed, "Clients/final.md", "put")["moved_from"], "Clients/draft.md");
    assert_eq!(entry(&feed, "Clients/plan.md", "put")["moved_from"], Value::Null);
    let history = get(&guest, format!("/brains/{b}/history/Clients/plan.md")).await;
    assert_eq!(history["changes"][0]["moved_from"], Value::Null);
    let sync = get(&guest, format!("/sync/{b}/changes?since=0")).await;
    assert!(!sync.to_string().contains("Secret"));
}

/// The editor marks its saves (`autosave=1`): they make one entry of the
/// history, where the same writes without the mark make one each.
#[tokio::test]
async fn saves_of_the_editor_make_one_history_entry() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    let entries = |path: &'static str| {
        let (s, admin, b) = (&s, &admin, &b);
        async move {
            let v: Value = admin
                .get(s.api(&format!("/brains/{b}/history/{path}")))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            v["changes"].as_array().unwrap().len()
        }
    };
    for (path, mark) in [("typed.md", "&autosave=1"), ("written.md", "")] {
        let created: Value = admin
            .put(s.api(&format!("/brains/{b}/files/{path}?mode=create")))
            .body("")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let mut base = created["meta"]["hash"].as_str().unwrap().to_string();
        let mut seq = created["meta"]["seq"].as_i64().unwrap();
        for text in ["a", "a b", "a b c"] {
            let v: Value = admin
                .put(s.api(&format!("/brains/{b}/files/{path}?mode=merge&base={base}{mark}")))
                .body(text)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(v["outcome"], "written");
            // Either way, each save has its own place in the change log.
            assert!(v["meta"]["seq"].as_i64().unwrap() > seq);
            seq = v["meta"]["seq"].as_i64().unwrap();
            base = v["meta"]["hash"].as_str().unwrap().to_string();
        }
    }
    assert_eq!(entries("typed.md").await, 2);
    assert_eq!(entries("written.md").await, 4);
}
