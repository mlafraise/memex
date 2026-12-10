//! What a response says about transport and caching, where notification
//! channels may send, and how much mail leaves for strangers.

use super::hosted::{join, open_instance, share};
use super::*;
use axum::routing::post;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A server whose state is built from `options` as they are (the usual
/// helper then overwrites the public URL with the local one).
async fn instance(options: ApiOptions) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let key = accounts::create_admin_key(&svc.store).unwrap();
    let state = AppState::new(svc, options);
    let url = serve_router(app(state.clone())).await;
    Server { _dir: dir, url, state, key }
}

/// Stands in for a destination: counts what it receives and answers with
/// a fixed status and body.
async fn sink(status: u16, body: &'static str) -> (String, Arc<AtomicUsize>) {
    let hits: Arc<AtomicUsize> = Default::default();
    let counter = hits.clone();
    let url = serve_router(Router::new().route(
        "/in",
        post(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async move { (StatusCode::from_u16(status).unwrap(), body) }
        }),
    ))
    .await;
    (format!("{url}/in"), hits)
}

async fn create_channel(s: &Server, admin: &Client, body: Value) -> reqwest::Response {
    admin.post(s.api("/admin/notify/channels")).json(&body).send().await.unwrap()
}

async fn test_channel(s: &Server, admin: &Client, id: &str) -> Value {
    let res = admin
        .post(s.api(&format!("/admin/notify/channels/{id}/test")))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.json().await.unwrap()
}

#[tokio::test]
async fn hsts_is_sent_by_an_https_instance_and_by_no_other() {
    let hsts = |res: &reqwest::Response| {
        res.headers().get("strict-transport-security").map(|v| v.to_str().unwrap().to_string())
    };
    let https = || ApiOptions { public_url: "https://brain.example.test".into(), ..Default::default() };

    // Reached over HTTPS: on every response, pages and errors included.
    let s = instance(https()).await;
    for path in ["/health", "/", "/api/v1/me", "/api/v1/nothing-here", "/oauth/token", "/mcp"] {
        let res = client().get(format!("{}{path}", s.url)).send().await.unwrap();
        assert_eq!(hsts(&res).as_deref(), Some("max-age=31536000"), "{path}");
    }

    // Plain HTTP, the default: never, whatever a client claims.
    let s = server().await;
    for path in ["/health", "/", "/api/v1/me"] {
        let res = client()
            .get(format!("{}{path}", s.url))
            .header("x-forwarded-proto", "https")
            .send()
            .await
            .unwrap();
        assert_eq!(hsts(&res), None, "{path}");
    }

    // Behind a proxy that says the request came in clear text: not there.
    let s = instance(ApiOptions { trusted_proxy: true, ..https() }).await;
    let get =
        |proto: &'static str| client().get(format!("{}/health", s.url)).header("x-forwarded-proto", proto);
    assert_eq!(hsts(&get("https").send().await.unwrap()).as_deref(), Some("max-age=31536000"));
    assert_eq!(hsts(&get("http").send().await.unwrap()), None);

    // The local server of the desktop app has no certificate to hold to.
    let s = instance(ApiOptions { desktop: Some(Default::default()), ..https() }).await;
    assert_eq!(hsts(&client().get(format!("{}/health", s.url)).send().await.unwrap()), None);
}

#[tokio::test]
async fn api_answers_are_not_stored_unless_they_say_otherwise() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Notes").await;
    s.put(&admin, &b, "a.md", "hello").await;
    let cache =
        |res: &reqwest::Response| res.headers().get("cache-control").map(|v| v.to_str().unwrap().to_string());

    // What depends on who asks, errors included.
    for path in ["/me", "/brains", "/admin/settings", "/nothing-here"] {
        let res = admin.get(s.api(path)).send().await.unwrap();
        assert_eq!(cache(&res).as_deref(), Some("no-store"), "{path}");
    }
    let res = client().get(s.api("/me")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(cache(&res).as_deref(), Some("no-store"));
    let res = client().post(format!("{}/oauth/register", s.url)).json(&json!({})).send().await.unwrap();
    assert_eq!(cache(&res).as_deref(), Some("no-store"), "/oauth/register");
    let res = client().post(format!("{}/mcp", s.url)).json(&json!({})).send().await.unwrap();
    assert_eq!(cache(&res).as_deref(), Some("no-store"), "/mcp");

    // Handlers that chose a policy keep it.
    let res = admin.get(s.api(&format!("/brains/{b}/files/a.md"))).send().await.unwrap();
    assert_eq!(cache(&res).as_deref(), Some("private, no-cache"));
    let res = client().get(s.api("/openapi.json")).send().await.unwrap();
    assert_eq!(cache(&res).as_deref(), Some("public, max-age=300"));
    // Outside the API nothing is added: the pages and assets of the app
    // say what they want themselves.
    let res = client().get(format!("{}/health", s.url)).send().await.unwrap();
    assert_eq!(cache(&res), None);
    assert!(!crate::answers_are_personal("/apiary") && !crate::answers_are_personal("/mcpx"));
    assert!(crate::answers_are_personal("/mcp") && crate::answers_are_personal("/oauth/token"));
}

#[tokio::test]
async fn a_channel_is_not_moved_with_its_secret() {
    let s = server_with(local_sinks()).await;
    let admin = s.admin().await;
    let (first, first_hits) = sink(200, "ok").await;
    let (second, second_hits) = sink(200, "ok").await;
    let res = create_channel(
        &s,
        &admin,
        json!({"kind": "resend", "name": "Mail", "config": {
            "api_key": "re_secret", "from": "memex@example.test", "api_base": first.trim_end_matches("/in"),
        }}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let v: Value = res.json().await.unwrap();
    let id = v["channel"]["id"].as_str().unwrap().to_string();
    let edit = |config: Value| {
        admin.patch(s.api(&format!("/admin/notify/channels/{id}"))).json(&json!({"config": config})).send()
    };

    // Another destination, the key left as stored: refused, nothing kept.
    let moved =
        json!({"from": "memex@example.test", "api_base": second.trim_end_matches("/in"), "api_key": ""});
    let res = edit(moved.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["error"]["code"], "error-channel-secrets-required");
    assert!(!v.to_string().contains("re_secret"), "{v}");
    let stored = s.state.svc.store.get_notify_channel(&id).unwrap().unwrap().config;
    assert_eq!(stored["api_base"], first.trim_end_matches("/in"));

    // The same edit with the key typed again goes through.
    let mut typed = moved;
    typed["api_key"] = json!("re_secret");
    assert_eq!(edit(typed).await.unwrap().status(), StatusCode::OK);
    assert_eq!((first_hits.load(Ordering::SeqCst), second_hits.load(Ordering::SeqCst)), (0, 0));
}

#[tokio::test]
async fn the_test_button_gives_the_status_and_never_the_answer() {
    let s = server_with(local_sinks()).await;
    let admin = s.admin().await;
    let (url, hits) = sink(500, "MARKER: what only the server can read").await;
    let res = create_channel(&s, &admin, json!({"kind": "webhook", "config": {"url": url}})).await;
    let v: Value = res.json().await.unwrap();
    let id = v["channel"]["id"].as_str().unwrap().to_string();

    let v = test_channel(&s, &admin, &id).await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(v["ok"], false);
    let shown = v.to_string();
    assert!(shown.contains("500"), "{shown}");
    assert!(!shown.contains("MARKER") && !shown.contains("only the server"), "{shown}");
}

#[tokio::test]
async fn channels_do_not_reach_private_addresses_by_default() {
    let s = server().await;
    let admin = s.admin().await;
    let (url, hits) = sink(200, "ok").await;
    let port = url::Url::parse(&url).unwrap().port().unwrap();

    // Said in the URL: refused when the channel is saved.
    for (kind, config) in [
        ("webhook", json!({"url": url})),
        ("webhook", json!({"url": format!("https://127.0.0.1:{port}/in")})),
        ("webhook", json!({"url": "http://hooks.example.test/in"})),
        ("telegram", json!({"bot_token": "1:a", "api_base": format!("http://127.0.0.1:{port}")})),
        ("resend", json!({"api_key": "k", "from": "memex@example.test", "api_base": "https://[::1]"})),
    ] {
        let res = create_channel(&s, &admin, json!({"kind": kind, "config": config})).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{kind} {config}");
    }

    // Behind a name: found when the name is resolved, before connecting.
    let named = json!({"kind": "webhook", "config": {"url": format!("https://localhost:{port}/in")}});
    let res = create_channel(&s, &admin, named).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let v: Value = res.json().await.unwrap();
    let v = test_channel(&s, &admin, v["channel"]["id"].as_str().unwrap()).await;
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("private address"), "{v}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "nothing was sent");
}

#[tokio::test]
async fn mail_to_addresses_without_an_account_is_capped_per_client_address() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let clients = s.brain(&zoe, "Clients").await;
    let cap = crate::state::STRANGER_MAILS_PER_ADDRESS;

    // Every share is recorded and answered alike; past the cap the
    // message simply does not leave.
    for i in 0..cap + 3 {
        let res = share(&s, &zoe, &clients, "", &format!("stranger{i}@example.test"), "read").await;
        assert_eq!(res.status(), StatusCode::NO_CONTENT, "share {i}");
    }
    mailbox.settled().await;
    let invited = |mailbox: &super::hosted::Mailbox| {
        let sent = mailbox.0.lock().unwrap();
        sent.iter().filter(|m| m["to"][0].as_str().unwrap().starts_with("stranger")).count()
    };
    assert_eq!(invited(&mailbox), cap);
    let v: Value =
        zoe.get(s.api(&format!("/brains/{clients}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"].as_array().unwrap().len(), cap + 3, "the shares wait all the same");

    // Someone with an account is still told: the cap is on strangers.
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let seen = mailbox.count();
    assert_eq!(
        share(&s, &zoe, &clients, "", "yan@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );
    mailbox.next(seen, "yan@example.test").await;
    drop(yan);
}

#[tokio::test]
async fn failed_sign_ins_from_one_ipv6_network_share_a_limit() {
    let s = instance(ApiOptions { trusted_proxy: true, ..Default::default() }).await;
    s.state.set_public_url(&s.url);
    let admin = s.admin().await;
    let res = admin.patch(s.api("/admin/settings")).json(&json!({"login_attempts": 3})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let attempt = |address: String| {
        Client::new()
            .post(s.api("/auth/login"))
            .header("x-forwarded-for", address)
            .json(&json!({"email": "nobody@example.test", "password": "not-the-password"}))
            .send()
    };

    // Each failure comes from another address of the same /64.
    for i in 0..3 {
        let res = attempt(format!("2001:db8:1:2::{:x}", i + 1)).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "failure {i}");
    }
    let res = attempt("2001:db8:1:2:aaaa:bbbb:cccc:dddd".into()).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    // The network next to it is someone else.
    assert_eq!(attempt("2001:db8:1:3::1".into()).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    // An IPv4 address written as IPv6 is that IPv4 address.
    for i in 0..3 {
        let from = if i % 2 == 0 { "::ffff:198.51.100.9" } else { "198.51.100.9" };
        assert_eq!(attempt(from.into()).await.unwrap().status(), StatusCode::UNAUTHORIZED, "failure {i}");
    }
    assert_eq!(attempt("198.51.100.9".into()).await.unwrap().status(), StatusCode::TOO_MANY_REQUESTS);
}

/// Another site cannot sign a visitor out: a sign-out it sends clears no
/// cookie, the application's own does.
#[tokio::test]
async fn only_the_application_clears_the_session_cookie() {
    let s = server().await;
    let res = Client::new()
        .post(s.api("/auth/logout"))
        .header("origin", "https://elsewhere.example")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(res.headers().get("set-cookie").is_none());
    let res = Client::new().post(s.api("/auth/logout")).header("origin", &s.url).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(res.headers().get("set-cookie").is_some());
}
