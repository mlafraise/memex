//! Hosted mode: open registration, quotas, privacy between strangers,
//! sharing by e-mail, and leaving.

use super::*;
use axum::routing::post;
use std::sync::Mutex;
use std::time::Duration;

/// Stands in for the e-mail provider and keeps what it was asked to send.
#[derive(Clone, Default)]
pub(super) struct Mailbox(pub(super) Arc<Mutex<Vec<Value>>>);

impl Mailbox {
    async fn serve(&self) -> String {
        let sink = self.0.clone();
        serve_router(Router::new().route(
            "/emails",
            post(move |axum::Json(mail): axum::Json<Value>| {
                let sink = sink.clone();
                async move {
                    sink.lock().unwrap().push(mail);
                    axum::Json(json!({"id": "sent"}))
                }
            }),
        ))
        .await
    }

    pub(super) fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// Text of the next message for `to` after the first `seen` messages.
    /// Messages leave in the background, so this waits for it.
    pub(super) async fn next(&self, seen: usize, to: &str) -> String {
        for _ in 0..200 {
            let found = self.0.lock().unwrap().iter().skip(seen).find(|m| m["to"][0] == to).cloned();
            if let Some(mail) = found {
                return mail["text"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no message for {to}: {:?}", self.0.lock().unwrap());
    }

    /// Lets background sends finish, then tells how many messages exist.
    pub(super) async fn settled(&self) -> usize {
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.count()
    }
}

/// The token at the end of the link `…/<page>/<token>` found in a message.
fn token_in(text: &str, page: &str) -> String {
    let marker = format!("/{page}/");
    let start = text.find(&marker).unwrap_or_else(|| panic!("no {page} link in: {text}")) + marker.len();
    text[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect()
}

async fn patch_settings(s: &Server, admin: &Client, body: Value) -> reqwest::Response {
    admin.patch(s.api("/admin/settings")).json(&body).send().await.unwrap()
}

/// An instance that anyone can join, with its administrator and mailbox.
pub(super) async fn open_instance() -> (Server, Client, Mailbox) {
    let s = server_with(local_sinks()).await;
    let admin = s.admin().await;
    let mailbox = Mailbox::default();
    let api_base = mailbox.serve().await;
    let res = admin
        .post(s.api("/admin/notify/channels"))
        .json(&json!({
            "kind": "resend", "name": "Mail",
            "config": {"api_key": "re_test", "from": "Memex <memex@example.test>", "api_base": api_base},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let res = patch_settings(&s, &admin, json!({"registration": "open"})).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    (s, admin, mailbox)
}

async fn register(s: &Server, body: Value) -> reqwest::Response {
    client().post(s.api("/auth/register")).json(&body).send().await.unwrap()
}

async fn login(s: &Server, email: &str, password: &str) -> (Client, reqwest::Response) {
    let c = client();
    let res = c
        .post(s.api("/auth/login"))
        .json(&json!({"email": email, "password": password}))
        .send()
        .await
        .unwrap();
    (c, res)
}

/// Sends the form of the page a confirmation link leads to.
async fn confirm(s: &Server, token: &str, password: &str) -> reqwest::Response {
    let body = json!({"password": password});
    client().post(s.api(&format!("/auth/verify/{token}"))).json(&body).send().await.unwrap()
}

/// Signs up, opens the confirmation link and signs in.
pub(super) async fn join(s: &Server, mailbox: &Mailbox, email: &str) -> Client {
    let seen = mailbox.count();
    let name = email.split('@').next().unwrap();
    let res = register(s, json!({"email": email, "name": name, "password": PW})).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED, "{}", res.text().await.unwrap());
    let token = token_in(&mailbox.next(seen, email).await, "verify-email");
    let res = confirm(s, &token, PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    let (c, res) = login(s, email, PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    c
}

async fn code_of(res: reqwest::Response) -> String {
    let v: Value = res.json().await.unwrap();
    v["error"]["code"].as_str().unwrap_or_default().to_string()
}

async fn brain_names(s: &Server, c: &Client) -> Vec<String> {
    let v: Value = c.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
    v["brains"].as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap().to_string()).collect()
}

pub(super) async fn share(
    s: &Server,
    c: &Client,
    brain: &str,
    path: &str,
    email: &str,
    level: &str,
) -> reqwest::Response {
    c.put(s.api(&format!("/brains/{brain}/grants")))
        .json(&json!({"path": path, "email": email, "level": level}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn registration_is_closed_until_an_administrator_opens_it() {
    let s = server().await;
    let admin = s.admin().await;
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert!(status.get("registration").is_none(), "{status}");
    assert_eq!(status["repository_url"], memex_core::REPOSITORY_URL);
    let body = json!({"email": "zoe@example.test", "name": "Zoe", "password": PW});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-registration-closed");

    // Nobody could confirm their address without a way to send e-mail.
    let res = patch_settings(&s, &admin, json!({"registration": "open"})).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-no-email");
    let v: Value = admin.get(s.api("/admin/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["registration"].as_str(), v["email_channel"].as_bool()), (Some("closed"), Some(false)));
    assert_eq!(v["allow_member_brains"], false, "a self-hosted instance keeps its defaults");

    // Open, then the channel goes away: sign-ups stop instead of creating
    // accounts that could never be confirmed.
    s.state.svc.store.set_setting("registration", "open").unwrap();
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert!(status.get("registration").is_none(), "{status}");
    let res = register(&s, body).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-no-email");
    assert!(s.state.svc.store.get_user_by_email("zoe@example.test").unwrap().is_none());
}

#[tokio::test]
async fn signing_up_takes_a_confirmed_address() {
    let (s, admin, mailbox) = open_instance().await;
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(status["registration"], true);
    let v: Value = admin.get(s.api("/admin/settings")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["allow_member_brains"], true, "opening lets members own brains");

    let body = json!({"email": "Zoe@Example.test", "name": "Zoe", "password": PW, "locale": "fr"});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert!(res.headers().get("set-cookie").is_none(), "signing up signs nobody in");
    let first = token_in(&mailbox.next(0, "zoe@example.test").await, "verify-email");

    // The password alone does not open the account, and only the right
    // password is told why.
    let (_, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-email-unverified");
    let (_, res) = login(&s, "zoe@example.test", "not-the-password").await;
    assert_eq!(code_of(res).await, "error-credentials");

    // "Send the link again": a new link, and the earlier one is dead.
    let seen = mailbox.count();
    let resend = |email: &str| {
        let req = client().post(s.api("/auth/verify/resend")).json(&json!({"email": email}));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(resend("zoe@example.test").await, StatusCode::NO_CONTENT);
    let second = token_in(&mailbox.next(seen, "zoe@example.test").await, "verify-email");
    assert_ne!(first, second);
    let verify = |token: String| {
        let s = &s;
        async move { confirm(s, &token, PW).await }
    };
    assert_eq!(verify(first).await.status(), StatusCode::NOT_FOUND);
    // The same answer for an address nobody signed up with, and no message.
    let seen = mailbox.count();
    assert_eq!(resend("nobody@example.test").await, StatusCode::NO_CONTENT);
    assert_eq!(mailbox.settled().await, seen);
    // A mailbox cannot be flooded: the sign-up itself counted as a
    // message, like each "send it again", and so does signing up again.
    assert_eq!(resend("zoe@example.test").await, StatusCode::NO_CONTENT);
    let third = token_in(&mailbox.next(seen, "zoe@example.test").await, "verify-email");
    assert_eq!(resend("zoe@example.test").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(register(&s, body.clone()).await.status(), StatusCode::TOO_MANY_REQUESTS);
    let _ = (second, third);
    let seen = mailbox.settled().await;
    let last = {
        let all = mailbox.0.lock().unwrap();
        token_in(all[seen - 1]["text"].as_str().unwrap(), "verify-email")
    };

    // The link alone confirms nothing: it takes the password typed at
    // sign-up, and a wrong one leaves the link as it was.
    let res = confirm(&s, &last, "not-the-password").await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-credentials");
    let res = client().post(s.api(&format!("/auth/verify/{last}"))).json(&json!({})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "no password is a wrong password");
    let (_, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(code_of(res).await, "error-email-unverified");
    let res = verify(last.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("set-cookie").is_none(), "the link signs nobody in");
    assert_eq!(verify(last).await.status(), StatusCode::NOT_FOUND, "a link works once");
    let (zoe, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!((me["user"]["role"].as_str(), me["user"]["locale"].as_str()), (Some("member"), Some("fr")));
    assert_eq!(me["can_create_brain"], true);

    // Signing up again with that address answers the same and changes
    // nothing; only the address itself is told.
    let seen = mailbox.count();
    // (An hour later: the mailbox may be written to again.)
    s.state.verify_limiter.reset("zoe@example.test");
    let again = json!({"email": "zoe@example.test", "name": "Mallory", "password": "another-password"});
    assert_eq!(register(&s, again).await.status(), StatusCode::ACCEPTED);
    let told = mailbox.next(seen, "zoe@example.test").await;
    assert!(told.contains("/login") && !told.contains("/verify-email/"), "{told}");
    let (_, res) = login(&s, "zoe@example.test", "another-password").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let (_, res) = login(&s, "zoe@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);

    // A program that fills in the hidden field gets the usual answer and
    // no account.
    let seen = mailbox.count();
    let bot =
        json!({"email": "bot@example.test", "name": "Bot", "password": PW, "website": "https://spam.test"});
    assert_eq!(register(&s, bot).await.status(), StatusCode::ACCEPTED);
    assert_eq!(mailbox.settled().await, seen);
    assert!(s.state.svc.store.get_user_by_email("bot@example.test").unwrap().is_none());

    // The administrator sees who has not confirmed yet.
    assert_eq!(
        register(&s, json!({"email": "late@example.test", "name": "Late", "password": PW})).await.status(),
        StatusCode::ACCEPTED
    );
    let users: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    let verified = |email: &str| {
        users["users"].as_array().unwrap().iter().find(|u| u["email"] == email).unwrap()["verified"].clone()
    };
    assert_eq!((verified("zoe@example.test"), verified("late@example.test")), (json!(true), json!(false)));
}

#[tokio::test]
async fn sign_ups_honour_the_terms_and_the_account_cap() {
    let (s, admin, mailbox) = open_instance().await;
    let res = patch_settings(&s, &admin, json!({"terms_url": "javascript:alert(1)"})).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = patch_settings(
        &s,
        &admin,
        json!({"terms_url": "https://example.test/terms", "privacy_url": "https://example.test/privacy"}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let status: Value = client().get(s.api("/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(status["terms_url"], "https://example.test/terms");
    assert_eq!(status["privacy_url"], "https://example.test/privacy");

    let body = json!({"email": "zoe@example.test", "name": "Zoe", "password": PW});
    let res = register(&s, body.clone()).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code_of(res).await, "error-terms-required");
    let mut accepted = body.clone();
    accepted["accept_terms"] = json!(true);
    assert_eq!(register(&s, accepted).await.status(), StatusCode::ACCEPTED);
    mailbox.next(0, "zoe@example.test").await;

    // Two accounts exist (the administrator and Zoe): the instance is full.
    assert_eq!(patch_settings(&s, &admin, json!({"max_accounts": 2})).await.status(), StatusCode::OK);
    let res = register(
        &s,
        json!({"email": "yan@example.test", "name": "Yan", "password": PW, "accept_terms": true}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(code_of(res).await, "error-registration-full");
    assert_eq!(
        patch_settings(&s, &admin, json!({"max_accounts": -1})).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn quotas_are_enforced_over_http() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let mine = s.brain(&zoe, "Notes").await;

    let res = zoe.post(s.api("/brains")).json(&json!({"name": "Second"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-quota-brains");

    let put = |c: &Client, brain: &str, path: &str, size: usize| {
        let req = c.put(s.api(&format!("/brains/{brain}/files/{path}"))).body("x".repeat(size));
        async move { req.send().await.unwrap() }
    };
    assert_eq!(put(&zoe, &mine, "big.md", 700 * 1024).await.status(), StatusCode::OK);
    let res = put(&zoe, &mine, "more.md", 400 * 1024).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code_of(res).await, "error-quota-storage");
    assert_eq!(tree_paths(&s, &zoe, &mine).await, vec!["big.md"], "nothing was written");

    let v: Value = zoe.get(s.api("/me/usage")).send().await.unwrap().json().await.unwrap();
    let usage = &v["usage"];
    assert_eq!((usage["brains"].as_i64(), usage["max_brains"].as_i64()), (Some(1), Some(1)));
    assert_eq!(usage["storage_bytes"], 700 * 1024);
    assert_eq!(usage["max_storage_bytes"], 1024 * 1024);
    assert_eq!(usage["owned"][0]["name"], "Notes");

    // Making room is always possible, and then the write goes through.
    assert_eq!(put(&zoe, &mine, "big.md", 10).await.status(), StatusCode::OK);
    assert_eq!(put(&zoe, &mine, "more.md", 400 * 1024).await.status(), StatusCode::OK);

    // Administrators are not limited.
    let a = s.brain(&admin, "One").await;
    s.brain(&admin, "Two").await;
    assert_eq!(put(&admin, &a, "huge.md", 2 * 1024 * 1024).await.status(), StatusCode::OK);
    let v: Value = admin.get(s.api("/me/usage")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (v["usage"]["max_brains"].as_i64(), v["usage"]["max_storage_bytes"].as_i64()),
        (Some(0), Some(0))
    );
}

#[tokio::test]
async fn strangers_cannot_find_each_other() {
    let (s, admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let yan_id = s.state.svc.store.get_user_by_email("yan@example.test").unwrap().unwrap().0.id;
    let brain = s.brain(&zoe, "Notes").await;
    s.brain(&yan, "Notes").await;

    // No directory: a member sees their own line and nothing else.
    let v: Value = zoe.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["directory"], false);
    let listed: Vec<&str> =
        v["users"].as_array().unwrap().iter().map(|u| u["email"].as_str().unwrap()).collect();
    assert_eq!(listed, vec!["zoe@example.test"]);
    let v: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["directory"].as_bool(), v["users"].as_array().unwrap().len()), (Some(true), 3));

    // What administrators read stays theirs.
    for path in ["/admin/audit", "/admin/settings", "/admin/notify/channels"] {
        let status = zoe.get(s.api(path)).send().await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let guest = admin
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "email": "guest@example.test"}))
        .send()
        .await
        .unwrap();
    assert_eq!(guest.status(), StatusCode::OK);
    let v: Value = zoe.get(s.api("/invitations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["invitations"], json!([]), "invitations sent by others are theirs");
    // Each sees their own brain only, and its address says nothing about
    // the other one of the same name.
    assert_eq!(brain_names(&s, &zoe).await, vec!["Notes"]);
    let v: Value = yan.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
    let slug = v["brains"][0]["slug"].as_str().unwrap();
    assert!(slug.starts_with("notes-") && slug.len() > "notes-".len(), "{slug}");
    assert_eq!(
        zoe.get(s.api(&format!("/brains/{slug}"))).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // An account id is not a way in: it only names someone already there.
    let res = zoe
        .put(s.api(&format!("/brains/{brain}/grants")))
        .json(&json!({"path": "", "user_id": yan_id, "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(brain_names(&s, &yan).await, vec!["Notes"]);

    // Members invite guests into a folder, not members past the sign-up.
    let invite = |role: &str| {
        let grants = json!([{"brain_id": brain, "path": "", "level": "read"}]);
        let req = zoe.post(s.api("/invitations")).json(&json!({"role": role, "grants": grants}));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(invite("member").await, StatusCode::FORBIDDEN);
    assert_eq!(invite("guest").await, StatusCode::OK);

    // Taking an address that has an account answers like any other
    // change: the new address must open its link first.
    let change = |email: &str| {
        let req = zoe.patch(s.api("/me")).json(&json!({"email": email, "current_password": PW}));
        async move { req.send().await.unwrap() }
    };
    let seen = mailbox.settled().await;
    let res = change("yan@example.test").await;
    assert_eq!(res.status(), StatusCode::OK);
    let taken: Value = res.json().await.unwrap();
    assert_eq!(taken["pending_email"], "yan@example.test");
    assert_eq!(taken["user"]["email"], "zoe@example.test");
    // The address the account still has is told that a change was asked
    // for, in case its owner is not the one who asked.
    let told = mailbox.next(seen, "zoe@example.test").await;
    assert!(told.contains("yan@example.test") && !told.contains("/verify-email/"), "{told}");
    assert_eq!(mailbox.settled().await, seen + 1, "the owner of the address is not bothered");
    let seen = seen + 1;

    let res = change("zoe.new@example.test").await;
    let free: Value = res.json().await.unwrap();
    assert_eq!(free["pending_email"], "zoe.new@example.test");
    assert_eq!(free["user"]["email"], "zoe@example.test");
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["pending_email"], "zoe.new@example.test");
    let token = token_in(&mailbox.next(seen, "zoe.new@example.test").await, "verify-email");
    // Whoever reads the new address needs the password of the account.
    let res = confirm(&s, &token, "not-the-password").await;
    assert_eq!(code_of(res).await, "error-credentials");
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["user"]["email"], "zoe@example.test");
    let res = confirm(&s, &token, PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["user"]["email"], "zoe.new@example.test");
    assert!(me["pending_email"].is_null());
    // Without the password, nothing is asked at all.
    let res = zoe.patch(s.api("/me")).json(&json!({"email": "other@example.test"})).send().await.unwrap();
    assert!(res.status().is_client_error());
}

#[tokio::test]
async fn a_closed_instance_keeps_its_directory() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let (lin, _) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let (_, sam_id) = s.invite(&admin, "sam@example.test", "member", json!([])).await;
    let v: Value = lin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    assert_eq!((v["directory"].as_bool(), v["users"].as_array().unwrap().len()), (Some(true), 3));
    // Sharing by account, as before, and by address when it has an account.
    let res = admin
        .put(s.api(&format!("/brains/{b}/grants")))
        .json(&json!({"path": "", "user_id": sam_id, "level": "read"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        share(&s, &admin, &b, "", "lin@example.test", "editor").await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(brain_names(&s, &lin).await, vec!["Agence"]);
    // Nobody can sign up here, so there is nothing to wait for.
    assert_eq!(
        share(&s, &admin, &b, "", "nobody@example.test", "read").await.status(),
        StatusCode::NOT_FOUND
    );
    let v: Value =
        admin.get(s.api(&format!("/brains/{b}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"], json!([]));
}

#[tokio::test]
async fn a_folder_is_shared_by_typing_an_address() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let clients = s.brain(&zoe, "Clients").await;
    s.put(&zoe, &clients, "acme/brief.md", "brief").await;
    s.put(&zoe, &clients, "private.md", "private").await;

    // An address with an account: the brain appears for that person, who
    // is told by the usual message.
    let seen = mailbox.count();
    let with_account = share(&s, &zoe, &clients, "", "Yan@Example.test", "editor").await;
    assert_eq!(with_account.status(), StatusCode::NO_CONTENT);
    assert_eq!(brain_names(&s, &yan).await, vec!["Clients"]);
    let told = mailbox.next(seen, "yan@example.test").await;
    assert!(told.contains("Clients") && !told.contains("/signup"), "{told}");

    // An address without one: the same answer; the share waits and the
    // address is invited to sign up.
    let seen = mailbox.count();
    let without = share(&s, &zoe, &clients, "acme", "Kim@Example.test", "read").await;
    assert_eq!(without.status(), StatusCode::NO_CONTENT);
    assert_eq!(without.headers().len(), with_account.headers().len(), "no telling header");
    let invitation = mailbox.next(seen, "kim@example.test").await;
    assert!(invitation.contains("/signup?email=kim%40example.test"), "{invitation}");
    assert!(invitation.contains("Clients"), "{invitation}");

    // The owner sees who was invited and who is waiting; a collaborator
    // sees neither.
    let shares = |c: &Client| {
        let req = c.get(s.api(&format!("/brains/{clients}/shares")));
        async move { req.send().await.unwrap() }
    };
    let v: Value = shares(&zoe).await.json().await.unwrap();
    let waiting = v["shares"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{v}");
    assert_eq!(
        (waiting[0]["email"].as_str(), waiting[0]["path"].as_str(), waiting[0]["level"].as_str()),
        (Some("kim@example.test"), Some("acme"), Some("read"))
    );
    let lifetime = waiting[0]["expires_at"].as_i64().unwrap() - waiting[0]["created_at"].as_i64().unwrap();
    assert_eq!(lifetime, memex_service::PENDING_SHARE_TTL);
    let v: Value = shares(&yan).await.json().await.unwrap();
    assert_eq!(v["shares"], json!([]));
    let v: Value =
        yan.get(s.api(&format!("/brains/{clients}/grants"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["grants"], json!([]));
    let v: Value =
        zoe.get(s.api(&format!("/brains/{clients}/grants"))).send().await.unwrap().json().await.unwrap();
    assert!(v.to_string().contains("yan@example.test"), "{v}");
    // Only the owner shares, and only as reader or editor.
    assert_eq!(
        share(&s, &yan, &clients, "", "ally@example.test", "read").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        share(&s, &zoe, &clients, "", "ally@example.test", "owner").await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        share(&s, &zoe, &clients, "", "not an address", "read").await.status(),
        StatusCode::BAD_REQUEST
    );

    // A second share that is then cancelled never applies.
    assert_eq!(
        share(&s, &zoe, &clients, "", "kim@example.test", "editor").await.status(),
        StatusCode::NO_CONTENT
    );
    let v: Value = shares(&zoe).await.json().await.unwrap();
    let whole =
        v["shares"].as_array().unwrap().iter().find(|w| w["path"] == "").unwrap()["id"].as_str().unwrap();
    let cancel = |c: &Client, id: &str| {
        let req = c.delete(s.api(&format!("/brains/{clients}/shares/{id}")));
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(cancel(&yan, whole).await, StatusCode::NOT_FOUND);
    assert_eq!(cancel(&zoe, whole).await, StatusCode::NO_CONTENT);

    // Kim signs up with that address and confirms it: the folder is there.
    let kim = join(&s, &mailbox, "kim@example.test").await;
    assert_eq!(brain_names(&s, &kim).await, vec!["Clients"]);
    assert_eq!(tree_paths(&s, &kim, &clients).await, vec!["acme", "acme/brief.md"]);
    let res =
        kim.put(s.api(&format!("/brains/{clients}/files/acme/brief.md"))).body("x").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "a reader");
    let v: Value = shares(&zoe).await.json().await.unwrap();
    assert_eq!(v["shares"], json!([]), "nothing waits any more");

    // A shared brain weighs on its owner only. Yan owns nothing, still has
    // room for a brain of his own, and what he writes into Clients counts
    // for Zoe.
    let usage = |c: &Client| {
        let req = c.get(s.api("/me/usage"));
        async move { req.send().await.unwrap().json::<Value>().await.unwrap()["usage"].clone() }
    };
    assert_eq!(usage(&yan).await["brains"], 0);
    let res = yan
        .put(s.api(&format!("/brains/{clients}/files/from-yan.md")))
        .body("y".repeat(600 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(usage(&yan).await["storage_bytes"], 0);
    assert!(usage(&zoe).await["storage_bytes"].as_i64().unwrap() >= 600 * 1024);
    let res = yan
        .put(s.api(&format!("/brains/{clients}/files/more.md")))
        .body("y".repeat(600 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code_of(res).await, "error-quota-storage");
    s.brain(&yan, "Mine").await;
    s.put(&yan, &s.brain_id(&yan, "Mine").await, "note.md", &"z".repeat(600 * 1024)).await;
}

#[tokio::test]
async fn a_share_waits_only_for_the_address_it_names() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let clients = s.brain(&zoe, "Clients").await;
    assert_eq!(
        share(&s, &zoe, &clients, "", "kim@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );

    // Someone signs up with the address but never opens the link: they
    // have not shown that they read it, and get nothing.
    let seen = mailbox.count();
    let body = json!({"email": "kim@example.test", "name": "Not Kim", "password": PW});
    assert_eq!(register(&s, body).await.status(), StatusCode::ACCEPTED);
    mailbox.next(seen, "kim@example.test").await;
    let (_, res) = login(&s, "kim@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value =
        zoe.get(s.api(&format!("/brains/{clients}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"].as_array().unwrap().len(), 1, "still waiting");

    // Sharing is limited per person: each call may send a message.
    let mut refused = 0;
    for i in 0..40 {
        let res = share(&s, &zoe, &clients, "", &format!("p{i}@example.test"), "read").await;
        refused += usize::from(res.status() == StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(refused > 0);
}

#[tokio::test]
async fn leaving_takes_an_archive_and_trashes_the_brains() {
    let (s, admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let notes = s.brain(&zoe, "Notes").await;
    s.put(&zoe, &notes, "plans/2027.md", "next year").await;
    s.put(&zoe, &notes, "shared/readme.md", "hello").await;
    assert_eq!(
        share(&s, &zoe, &notes, "shared", "yan@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );

    let export = |c: &Client| {
        let req = c.get(s.api(&format!("/brains/{notes}/export")));
        async move { req.send().await.unwrap() }
    };
    let res = export(&zoe).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "application/gzip");
    let disposition = res.headers()["content-disposition"].to_str().unwrap().to_string();
    assert!(disposition.starts_with("attachment; filename=\"notes-") && disposition.ends_with(".tar.gz\""));
    let files = |bytes: Vec<u8>| -> Vec<(String, String)> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
        let mut files: Vec<(String, String)> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let path = entry.path().unwrap().to_string_lossy().into_owned();
                let mut text = String::new();
                std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
                (path.split_once('/').unwrap().1.to_string(), text)
            })
            .collect();
        files.sort();
        files
    };
    assert_eq!(
        files(res.bytes().await.unwrap().to_vec()),
        vec![("plans/2027.md".into(), "next year".into()), ("shared/readme.md".into(), "hello".into())]
    );
    // An archive holds what its reader may read, and nothing for others.
    assert_eq!(
        files(export(&yan).await.bytes().await.unwrap().to_vec()),
        vec![("shared/readme.md".into(), "hello".into())]
    );
    assert_eq!(
        export(&admin).await.status(),
        StatusCode::NOT_FOUND,
        "where anyone can sign up, an administrator does not open other people's brains"
    );
    assert_eq!(export(&client()).await.status(), StatusCode::UNAUTHORIZED);

    // Leaving: the password, then the brains they created go to the trash
    // and nobody keeps a way in.
    let res = zoe.delete(s.api("/me")).json(&json!({"password": "wrong-password"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(brain_names(&s, &zoe).await, vec!["Notes"], "a refusal removes nothing");
    let res = zoe.delete(s.api("/me")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(zoe.get(s.api("/me")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert!(brain_names(&s, &yan).await.is_empty());
    assert!(brain_names(&s, &admin).await.is_empty());
    let trash: Vec<_> = std::fs::read_dir(s.state.svc.data_dir().join("trash"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(trash.len(), 1);
    assert_eq!(std::fs::read_to_string(trash[0].join("files/plans/2027.md")).unwrap(), "next year");
    // The address is free again.
    let res = register(&s, json!({"email": "zoe@example.test", "name": "Zoe", "password": PW})).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn quotas_hold_for_an_ai_client() {
    let (s, admin, mailbox) = open_instance().await;
    let res =
        patch_settings(&s, &admin, json!({"max_brains_per_member": 1, "max_storage_mb_per_member": 1})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let token = oauth_access_token_with(&s, &zoe, json!([]), true).await;
    let anon = Client::new();
    let tool = |name: &str, args: Value| {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args},
        });
        let req = anon.post(format!("{}/mcp", s.url)).bearer_auth(&token).json(&body);
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };

    let v = tool("create_brain", json!({"name": "Research"})).await;
    assert_ne!(v["result"]["isError"], true, "{v}");
    let v = tool("create_brain", json!({"name": "Second"})).await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(brain_names(&s, &zoe).await, vec!["Research"]);

    let research = s.brain_id(&zoe, "Research").await;
    let write = |path: &str, size: usize| {
        tool("write_note", json!({"brain": research, "path": path, "content": "x".repeat(size)}))
    };
    assert_ne!(write("a.md", 700 * 1024).await["result"]["isError"], true);
    let v = write("b.md", 400 * 1024).await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(tree_paths(&s, &zoe, &research).await, vec!["a.md"]);
}

/// What `c` gets for a GET on a path of the API.
async fn status_of(s: &Server, c: &Client, path: &str) -> StatusCode {
    c.get(s.api(path)).send().await.unwrap().status()
}

/// On an instance anyone can join, an administrator runs the instance
/// without reading it: another person's brain is not found, whatever the
/// door, until that person shares it. Closing registration restores the
/// role's reach.
#[tokio::test]
async fn an_administrator_of_an_open_instance_does_not_see_other_brains() {
    let (s, admin, mailbox) = open_instance().await;
    let lin = join(&s, &mailbox, "lin@example.test").await;
    let b = s.brain(&lin, "Journal").await;
    let put = s.put(&lin, &b, "Private/secret.md", "# Secret\n\nzebra [[plan]]").await;
    let hash = put["meta"]["hash"].as_str().unwrap().to_string();
    s.put(&lin, &b, "Shared/plan.md", "# Plan\n\nzebra").await;
    let own = s.brain(&admin, "Operations").await;

    let me: Value = admin.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["brains_private"], true);
    assert_eq!(brain_names(&s, &admin).await, vec!["Operations"]);
    let slug = {
        let v: Value = lin.get(s.api(&format!("/brains/{b}"))).send().await.unwrap().json().await.unwrap();
        v["brain"]["slug"].as_str().unwrap().to_string()
    };
    // Every way of reading: the owner gets it, the administrator gets
    // "not found", by id and by address alike.
    let reads = [
        String::new(),
        "/tree".into(),
        "/files/Private/secret.md".into(),
        "/files/Private/secret.md?seq=1".into(),
        "/history/Private/secret.md".into(),
        "/links/Private/secret.md".into(),
        "/search?q=zebra".into(),
        "/graph".into(),
        "/changes".into(),
        "/grants".into(),
        "/shares".into(),
        "/export".into(),
    ];
    for path in &reads {
        assert_eq!(status_of(&s, &lin, &format!("/brains/{b}{path}")).await, StatusCode::OK, "{path}");
        for name in [&b, &slug] {
            let res = admin.get(s.api(&format!("/brains/{name}{path}"))).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(code_of(res).await, "error-not-found", "{path}");
        }
    }
    let sync = [
        "/snapshot".to_string(),
        "/changes?since=0".into(),
        format!("/blob?path=Private/secret.md&hash={hash}"),
    ];
    for path in &sync {
        assert_eq!(status_of(&s, &lin, &format!("/sync/{b}{path}")).await, StatusCode::OK, "{path}");
        assert_eq!(status_of(&s, &admin, &format!("/sync/{b}{path}")).await, StatusCode::NOT_FOUND, "{path}");
    }
    // Writing, in every form.
    let brain_url = s.api(&format!("/brains/{b}"));
    let attempts = [
        admin.put(format!("{brain_url}/files/Private/secret.md")).body("mine now"),
        admin.put(format!("{brain_url}/files/new.md")).body("new"),
        admin.delete(format!("{brain_url}/files/Private/secret.md")),
        admin.post(format!("{brain_url}/move")).json(&json!({"from": "Private", "to": "Public"})),
        admin.post(format!("{brain_url}/folders")).json(&json!({"path": "Dir"})),
        admin.patch(brain_url.clone()).json(&json!({"name": "Seen"})),
        admin.put(format!("{brain_url}/grants")).json(&json!({
            "path": "", "email": "admin@example.test", "level": "editor",
        })),
        admin.post(s.api(&format!("/sync/{b}/push"))).json(&json!({"ops": []})),
    ];
    for attempt in attempts {
        let res = attempt.send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{}", res.url());
    }
    let text =
        lin.get(format!("{brain_url}/files/Private/secret.md")).send().await.unwrap().text().await.unwrap();
    assert!(text.starts_with("# Secret"));
    // No invitation into a folder they do not own.
    let res = admin
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "grants": [{"brain_id": b, "path": "", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // The consent screen offers an AI client the administrator's own
    // brains only, and a consent naming another brain keeps nothing of it.
    let reg: Value = Client::new()
        .post(format!("{}/oauth/register", s.url))
        .json(&json!({"client_name": "Claude", "redirect_uris": ["http://127.0.0.1:7777/callback"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let query = [
        ("response_type", "code"),
        ("client_id", reg["client_id"].as_str().unwrap()),
        ("redirect_uri", "http://127.0.0.1:7777/callback"),
        ("code_challenge", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"),
        ("code_challenge_method", "S256"),
    ];
    let v: Value =
        admin.get(s.api("/oauth/consent")).query(&query).send().await.unwrap().json().await.unwrap();
    let offered: Vec<&str> =
        v["brains"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(offered, vec!["Operations"]);
    let rpc =
        |method: &str, params: Value| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mcp = |token: String, name: &'static str, args: Value| {
        let url = format!("{}/mcp", s.url);
        let body = rpc("tools/call", json!({"name": name, "arguments": args}));
        async move {
            let v: Value = Client::new()
                .post(url)
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            v["result"].clone()
        }
    };
    let token = oauth_access_token(&s, &admin, json!([{"brain_id": b, "path": "", "level": "editor"}])).await;
    let listed = mcp(token.clone(), "list_brains", json!({})).await;
    assert!(!listed.to_string().contains("Journal"), "{listed}");
    for (tool, args) in [
        ("read_note", json!({"brain": b, "path": "Private/secret.md"})),
        ("list_directory", json!({"brain": b, "recursive": true})),
        ("search", json!({"brain": b, "query": "zebra"})),
        ("write_note", json!({"brain": b, "path": "x.md", "content": "x"})),
    ] {
        let result = mcp(token.clone(), tool, args).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        assert!(!result.to_string().contains("zebra"), "{tool}: {result}");
    }

    // Real-time events: the administrator hears nothing of that brain.
    let mut admin_ws = open_ws(&s, &admin).await;
    let mut lin_ws = open_ws(&s, &lin).await;
    s.put(&lin, &b, "Private/secret.md", "# Secret\n\nzebra, again").await;
    assert_eq!(next_event(&mut lin_ws).await.unwrap()["change"]["path"], "Private/secret.md");
    assert!(next_event(&mut admin_ws).await.is_none());

    // The audit log says that something happened, not where.
    let guest_invite = lin
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "grants": [{"brain_id": b, "path": "Private", "level": "read"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(guest_invite.status(), StatusCode::OK);
    share(&s, &lin, &b, "Shared", "nobody@example.test", "read").await;
    let v: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    let entries = v["entries"].as_array().unwrap();
    let of = |action: &str, actor: &str| -> Vec<&Value> {
        entries.iter().filter(|e| e["action"] == action && e["actor"] == actor).collect()
    };
    assert_eq!(of("brain.created", "lin")[0]["target"], "");
    assert_eq!(of("share.pending", "lin")[0]["target"], "");
    assert_eq!(of("share.pending", "lin")[0]["detail"], "");
    assert_eq!(of("brain.created", "Admin")[0]["target"], "operations");
    assert!(!v.to_string().contains(&slug) && !v.to_string().contains("nobody@example.test"), "{v}");
    // Nor do the invitations of other people say into which folders.
    let v: Value = admin.get(s.api("/invitations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["invitations"].as_array().unwrap().len(), 1);
    assert!(!v.to_string().contains("Private") && !v.to_string().contains(&b), "{v}");
    let v: Value = lin.get(s.api("/invitations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["invitations"][0]["grants"][0]["path"], "Private");

    // What it takes to run the instance stays: accounts with their usage
    // in numbers, and no way into an account through a reset link.
    let v: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    let account = v["users"].as_array().unwrap().iter().find(|u| u["email"] == "lin@example.test").unwrap();
    assert_eq!(account["brains"], 1);
    assert!(account["storage_bytes"].as_i64().unwrap() > 0);
    let lin_id = account["id"].as_str().unwrap().to_string();
    let res = admin.post(s.api(&format!("/users/{lin_id}/reset-link"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-reset-link-private");
    let admin_id = me["user"]["id"].as_str().unwrap();
    assert_eq!(
        admin.post(s.api(&format!("/users/{admin_id}/reset-link"))).send().await.unwrap().status(),
        StatusCode::OK
    );

    // Shared with the administrator, a folder is theirs like anyone's.
    assert_eq!(
        share(&s, &lin, &b, "Shared", "admin@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(brain_names(&s, &admin).await, vec!["Journal", "Operations"]);
    assert_eq!(tree_paths(&s, &admin, &b).await, vec!["Shared", "Shared/plan.md"]);
    assert_eq!(
        status_of(&s, &admin, &format!("/brains/{b}/files/Private/secret.md")).await,
        StatusCode::NOT_FOUND
    );
    let res = admin.put(format!("{brain_url}/files/Shared/plan.md")).body("x").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let v: Value =
        admin.get(format!("{brain_url}/search?q=zebra")).send().await.unwrap().json().await.unwrap();
    assert!(v.to_string().contains("Shared/plan.md") && !v.to_string().contains("secret"), "{v}");
    let listed = mcp(token.clone(), "read_note", json!({"brain": b, "path": "Private/secret.md"})).await;
    assert_eq!(listed["isError"], true);
    let res = lin
        .delete(format!("{brain_url}/grants"))
        .query(&[("path", "Shared"), ("user_id", admin_id)])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(brain_names(&s, &admin).await, vec!["Operations"]);

    // Closing registration gives nothing back: the brain was created
    // while anyone could sign up, and stays out of the role's reach.
    let res = patch_settings(&s, &admin, json!({"registration": "closed"})).await;
    assert_eq!(res.status(), StatusCode::OK);
    // Open pages are told to read their lists again.
    let mut told = false;
    while let Some(event) = next_event(&mut admin_ws).await {
        told |= event["type"] == "brains_changed";
    }
    assert!(told);
    assert_eq!(brain_names(&s, &admin).await, vec!["Operations"]);
    for path in &reads {
        assert_eq!(status_of(&s, &lin, &format!("/brains/{b}{path}")).await, StatusCode::OK, "{path}");
        for name in [&b, &slug] {
            let res = admin.get(s.api(&format!("/brains/{name}{path}"))).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
    for path in &sync {
        assert_eq!(status_of(&s, &admin, &format!("/sync/{b}{path}")).await, StatusCode::NOT_FOUND, "{path}");
    }
    let res = admin.put(format!("{brain_url}/files/new.md")).body("new").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let result = mcp(token.clone(), "read_note", json!({"brain": b, "path": "Private/secret.md"})).await;
    assert_eq!(result["isError"], true);
    s.put(&lin, &b, "Private/secret.md", "# Secret\n\nzebra, once more").await;
    assert!(next_event(&mut admin_ws).await.is_none());
    // The audit log keeps saying that something happened, not where.
    let v: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(!v.to_string().contains(&slug) && !v.to_string().contains("nobody@example.test"), "{v}");
    assert!(v["entries"].as_array().unwrap().iter().any(|e| e["detail"] == "registration=closed"));
    let me: Value = admin.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["brains_private"], false);
    // Nor is the account that owns it handed over: a reset link would
    // open the brain all the same.
    let res = admin.post(s.api(&format!("/users/{lin_id}/reset-link"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(code_of(res).await, "error-reset-link-private");

    // What the role shows of such a brain: its name and whose it is.
    let v: Value = admin.get(s.api("/admin/brains")).send().await.unwrap().json().await.unwrap();
    let listed = v["brains"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{v}");
    let journal = listed.iter().find(|x| x["name"] == "Journal").unwrap();
    assert_eq!(journal["private"], true);
    assert_eq!(journal["id"], b.as_str());
    assert_eq!(journal["owners"].as_array().unwrap().len(), 1);
    assert_eq!(journal["owners"][0]["email"], "lin@example.test");
    let mut keys: Vec<&String> = journal.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["id", "name", "owners", "private"]);
    assert!(!v.to_string().contains("secret") && !v.to_string().contains(&slug), "{v}");
    assert_eq!(status_of(&s, &lin, "/admin/brains").await, StatusCode::FORBIDDEN);

    // Opening it again changes nothing either.
    let res = patch_settings(&s, &admin, json!({"registration": "open"})).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(brain_names(&s, &admin).await, vec!["Operations"]);
    assert_eq!(status_of(&s, &admin, &format!("/brains/{b}/tree")).await, StatusCode::NOT_FOUND);
    let _ = own;
}

/// An administrator of an open instance handles abuse without reading:
/// a brain is deleted by its address, an account with the brains it made.
#[tokio::test]
async fn an_administrator_deletes_brains_and_accounts_unseen() {
    let (s, admin, mailbox) = open_instance().await;
    let lin = join(&s, &mailbox, "lin@example.test").await;
    let mona = join(&s, &mailbox, "mona@example.test").await;
    let first = s.brain(&lin, "First").await;
    let second = s.brain(&lin, "Second").await;
    s.put(&lin, &second, "a.md", "a").await;
    share(&s, &lin, &second, "", "mona@example.test", "editor").await;

    // A member who is not its owner cannot, and learns nothing.
    assert_eq!(
        mona.delete(s.api(&format!("/brains/{first}"))).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(status_of(&s, &admin, &format!("/brains/{first}")).await, StatusCode::NOT_FOUND);
    let res = admin.delete(s.api(&format!("/brains/{first}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(brain_names(&s, &lin).await, vec!["Second"]);
    let res = admin.delete(s.api("/brains/no-such-brain")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let v: Value = admin.get(s.api("/users")).send().await.unwrap().json().await.unwrap();
    let lin_id = v["users"].as_array().unwrap().iter().find(|u| u["email"] == "lin@example.test").unwrap()
        ["id"]
        .as_str()
        .unwrap()
        .to_string();
    let res = admin.delete(s.api(&format!("/users/{lin_id}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    // The brains the account made left with it, for everyone…
    assert_eq!(brain_names(&s, &mona).await, Vec::<String>::new());
    assert!(s.state.svc.store.list_brains().unwrap().is_empty());
    // …to the trash, and the log does not name them to the administrator.
    assert_eq!(std::fs::read_dir(s.state.svc.data_dir().join("trash")).unwrap().count(), 2);
    let v: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    let deleted: Vec<&Value> =
        v["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "brain.deleted").collect();
    assert_eq!(deleted.len(), 2);
    assert!(deleted.iter().any(|e| e["target"] == "" && e["detail"] == ""), "{deleted:?}");
    assert!(!v.to_string().contains("second-"), "{v}");
}

/// On an instance whose accounts come from invitations, deleting an
/// account leaves its brains with the administrators, as before.
#[tokio::test]
async fn a_closed_instance_keeps_the_brains_of_a_deleted_account() {
    let s = server().await;
    let admin = s.admin().await;
    let res = patch_settings(&s, &admin, json!({"allow_member_brains": true})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let (lin, lin_id) = s.invite(&admin, "lin@example.test", "member", json!([])).await;
    let b = s.brain(&lin, "Journal").await;
    s.put(&lin, &b, "note.md", "kept").await;
    let me: Value = admin.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["brains_private"], false);
    assert_eq!(brain_names(&s, &admin).await, vec!["Journal"]);
    assert_eq!(status_of(&s, &admin, &format!("/brains/{b}/files/note.md")).await, StatusCode::OK);
    assert_eq!(status_of(&s, &admin, &format!("/sync/{b}/snapshot")).await, StatusCode::OK);
    let v: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(v["entries"].as_array().unwrap().iter().any(|e| e["target"] == "journal"), "{v}");
    assert_eq!(
        admin.post(s.api(&format!("/users/{lin_id}/reset-link"))).send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        admin.delete(s.api(&format!("/users/{lin_id}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(brain_names(&s, &admin).await, vec!["Journal"]);
    assert_eq!(status_of(&s, &admin, &format!("/brains/{b}/files/note.md")).await, StatusCode::OK);
}

/// M1: someone signs up with an address they do not read, after its owner
/// did. The owner's link still confirms what the owner typed, and what the
/// other person typed never reaches the account.
#[tokio::test]
async fn signing_up_again_does_not_replace_a_pending_password() {
    let (s, _admin, mailbox) = open_instance().await;
    let ada = json!({"email": "ada@example.test", "name": "Ada", "password": PW});
    assert_eq!(register(&s, ada).await.status(), StatusCode::ACCEPTED);
    let own = token_in(&mailbox.next(0, "ada@example.test").await, "verify-email");
    let seen = mailbox.count();
    let mallory = json!({"email": "ada@example.test", "name": "Mallory", "password": "mallory-s-password"});
    assert_eq!(register(&s, mallory).await.status(), StatusCode::ACCEPTED);
    let other = token_in(&mailbox.next(seen, "ada@example.test").await, "verify-email");
    assert_ne!(own, other);

    let verify = |token: String, password: &'static str| {
        let s = &s;
        async move { confirm(s, &token, password).await.status() }
    };
    // The link is a page with a button: fetching it confirms nothing.
    let page = client().get(format!("{}/verify-email/{own}", s.url)).send().await.unwrap();
    assert_ne!(page.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let (_, res) = login(&s, "ada@example.test", PW).await;
    assert_ne!(res.status(), StatusCode::OK, "still waiting for the button");
    let (_, res) = login(&s, "ada@example.test", "mallory-s-password").await;
    assert_eq!(code_of(res).await, "error-email-unverified", "no password opens a pending account");

    // Ada picks the wrong message of the two: her password does not
    // confirm what Mallory typed, and Mallory's does not confirm hers.
    assert_eq!(verify(other.clone(), PW).await, StatusCode::FORBIDDEN);
    assert_eq!(verify(own.clone(), "mallory-s-password").await, StatusCode::FORBIDDEN);
    let (_, res) = login(&s, "ada@example.test", "mallory-s-password").await;
    assert_eq!(code_of(res).await, "error-email-unverified", "nothing was confirmed");

    assert_eq!(verify(own, PW).await, StatusCode::OK);
    let (_, res) = login(&s, "ada@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);
    let (_, res) = login(&s, "ada@example.test", "mallory-s-password").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(verify(other, "mallory-s-password").await, StatusCode::NOT_FOUND, "the other link died");
    let (_, res) = login(&s, "ada@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);
}

/// A confirmation link is not a place to guess a password from: wrong
/// passwords are counted with the budget of failed sign-ins, and the link
/// still works once the window has passed.
#[tokio::test]
async fn wrong_passwords_on_a_confirmation_link_are_counted() {
    let (s, admin, mailbox) = open_instance().await;
    let res = admin
        .patch(s.api("/admin/settings"))
        .json(&json!({"login_account_attempts": 3}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ada = json!({"email": "ada@example.test", "name": "Ada", "password": PW});
    assert_eq!(register(&s, ada).await.status(), StatusCode::ACCEPTED);
    let link = token_in(&mailbox.next(0, "ada@example.test").await, "verify-email");

    for _ in 0..3 {
        let res = confirm(&s, &link, "not-the-password").await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    // The budget is spent: the right password is not even looked at.
    let res = confirm(&s, &link, PW).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(res).await, "error-rate-limited");
    // A link that does not exist answers as before, counted or not.
    assert_eq!(confirm(&s, "no-such-link", PW).await.status(), StatusCode::NOT_FOUND);
    let (_, res) = login(&s, "ada@example.test", PW).await;
    assert_eq!(code_of(res).await, "error-email-unverified");

    // (Later: the window has passed.) The link was not used up, and a
    // confirmation that succeeds is not counted.
    let id = s.state.svc.store.get_user_by_email("ada@example.test").unwrap().unwrap().0.id;
    s.state.login_limiter.reset(&format!("verify:{id}"));
    assert_eq!(confirm(&s, &link, "not-the-password").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(confirm(&s, &link, PW).await.status(), StatusCode::OK);
    let (_, res) = login(&s, "ada@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK);
}

/// H1: a member of an open instance invites "a guest" and accepts the
/// invitation themself with someone else's address.
#[tokio::test]
async fn an_invitation_does_not_vouch_for_an_address_on_an_open_instance() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let yan = join(&s, &mailbox, "yan@example.test").await;
    let bait = s.brain(&zoe, "Bait").await;
    let board = s.brain(&yan, "Board").await;
    let v: Value = zoe
        .post(s.api("/invitations"))
        .json(&json!({
            "role": "guest", "max_uses": 5,
            "grants": [{"brain_id": bait, "path": "", "level": "read"}],
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let accept = |email: &str| {
        let body = json!({"email": email, "name": "Not The Ceo", "password": "zoe-s-other-password"});
        let req = client().post(s.api(&format!("/invite/{token}"))).json(&body);
        async move { req.send().await.unwrap() }
    };

    let seen = mailbox.count();
    let fresh = accept("ceo@example.test").await;
    assert_eq!(fresh.status(), StatusCode::ACCEPTED);
    assert!(fresh.headers().get("set-cookie").is_none(), "nobody is signed in");
    let fresh_headers = fresh.headers().len();
    let fresh: Value = fresh.json().await.unwrap();
    assert_eq!(fresh, json!({"pending_email": "ceo@example.test"}));
    let link = token_in(&mailbox.next(seen, "ceo@example.test").await, "verify-email");

    // An address that has an account: the same answer, where there used
    // to be "409 already used". Only that address is told.
    let seen = mailbox.count();
    let known = accept("yan@example.test").await;
    assert_eq!((known.status(), known.headers().len()), (StatusCode::ACCEPTED, fresh_headers));
    assert!(known.headers().get("set-cookie").is_none());
    let known: Value = known.json().await.unwrap();
    assert_eq!(known, json!({"pending_email": "yan@example.test"}));
    let told = mailbox.next(seen, "yan@example.test").await;
    assert!(told.contains("/login") && !told.contains("/verify-email/"), "{told}");
    let (_, res) = login(&s, "yan@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::OK, "nothing changed for that account");

    // What the author of the invitation can see does not tell either: a
    // use was counted both times, and nobody joined her brain.
    let v: Value = zoe.get(s.api("/invitations")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["invitations"][0]["uses"], 2, "{v}");
    let v: Value =
        zoe.get(s.api(&format!("/brains/{bait}/grants"))).send().await.unwrap().json().await.unwrap();
    assert!(!v.to_string().contains("ceo@example.test"), "{v}");

    // The account cannot be used, and a folder shared with the address by
    // someone else does not reach it: the share waits for a confirmation.
    let (_, res) = login(&s, "ceo@example.test", "zoe-s-other-password").await;
    assert_eq!(code_of(res).await, "error-email-unverified");
    assert_eq!(
        share(&s, &yan, &board, "", "ceo@example.test", "read").await.status(),
        StatusCode::NO_CONTENT
    );
    let v: Value =
        yan.get(s.api(&format!("/brains/{board}/shares"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["shares"].as_array().unwrap().len(), 1, "{v}");
    let v: Value =
        yan.get(s.api(&format!("/brains/{board}/grants"))).send().await.unwrap().json().await.unwrap();
    assert!(!v.to_string().contains("ceo@example.test"), "{v}");
    let ceo = s.state.svc.store.get_user_by_email("ceo@example.test").unwrap().unwrap().0;
    assert!(s.state.svc.store.user_grants(&board, &ceo.id).unwrap().is_empty());
    assert!(s.state.svc.store.user_grants(&bait, &ceo.id).unwrap().is_empty());

    // The person who reads the mailbox cannot make real an account whose
    // password someone else chose; it takes the mailbox and that password.
    // The grants of the invitation and the waiting share arrive then.
    let res = confirm(&s, &link, PW).await;
    assert_eq!(code_of(res).await, "error-credentials");
    let (_, res) = login(&s, "ceo@example.test", "zoe-s-other-password").await;
    assert_eq!(code_of(res).await, "error-email-unverified");
    let res = confirm(&s, &link, "zoe-s-other-password").await;
    assert_eq!(res.status(), StatusCode::OK);
    let (ceo, res) = login(&s, "ceo@example.test", "zoe-s-other-password").await;
    assert_eq!(res.status(), StatusCode::OK);
    let mut names = brain_names(&s, &ceo).await;
    names.sort();
    assert_eq!(names, vec!["Bait", "Board"]);
}

/// The link the server sends to the address of an invitation is not the
/// one its author is shown, and only that one proves the address.
#[tokio::test]
async fn the_mailed_invitation_link_proves_its_address() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let seen = mailbox.count();
    let v: Value = zoe
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "email": "Lin@Example.test", "send": true, "max_uses": 3}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["sent"], true, "{v}");
    let shown = v["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let mailed = token_in(&mailbox.next(seen, "lin@example.test").await, "invite");
    assert_ne!(shown, mailed, "the author never sees the link that proves the address");
    assert!(!v.to_string().contains(&mailed), "{v}");
    let peek: Value =
        client().get(s.api(&format!("/invite/{mailed}"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(peek["email"], "lin@example.test");

    let accept = |token: &str, email: &str| {
        let body = json!({"email": email, "name": "Lin", "password": PW});
        let req = client().post(s.api(&format!("/invite/{token}"))).json(&body);
        async move { req.send().await.unwrap() }
    };
    // The author's own link and the right address: not a proof.
    let seen = mailbox.count();
    assert_eq!(accept(&shown, "lin@example.test").await.status(), StatusCode::ACCEPTED);
    let pending = token_in(&mailbox.next(seen, "lin@example.test").await, "verify-email");
    let (_, res) = login(&s, "lin@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // The mailed link with another address: no proof for that address.
    assert_eq!(accept(&mailed, "ceo@example.test").await.status(), StatusCode::ACCEPTED);
    let (_, res) = login(&s, "ceo@example.test", PW).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // Lin confirms, then the mailed link would find the address taken.
    let res = confirm(&s, &pending, PW).await;
    assert_eq!(res.status(), StatusCode::OK);

    // A second invitation, accepted with the link from the mailbox and
    // the address it was sent to: signed in at once.
    let seen = mailbox.count();
    let res = zoe
        .post(s.api("/invitations"))
        .json(&json!({"role": "guest", "email": "kim@example.test", "send": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mailed = token_in(&mailbox.next(seen, "kim@example.test").await, "invite");
    let kim = client();
    let res = kim
        .post(s.api(&format!("/invite/{mailed}")))
        .json(&json!({"email": "kim@example.test", "name": "Kim", "password": PW}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let me: Value = kim.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (me["user"]["email"].as_str(), me["user"]["role"].as_str()),
        (Some("kim@example.test"), Some("guest"))
    );
}

/// M2: the address an account has is told when a change is asked for and
/// when it happens, and a new password cancels a change that was pending.
#[tokio::test]
async fn the_old_address_hears_of_a_change_and_a_new_password_cancels_it() {
    let (s, _admin, mailbox) = open_instance().await;
    let zoe = join(&s, &mailbox, "zoe@example.test").await;
    let change = |c: &Client, email: &str, password: &str| {
        let req = c.patch(s.api("/me")).json(&json!({"email": email, "current_password": password}));
        async move { req.send().await.unwrap().status() }
    };
    // Someone who knows the password asks for the address to change.
    let seen = mailbox.count();
    assert_eq!(change(&zoe, "mallory@example.test", PW).await, StatusCode::OK);
    let warned = mailbox.next(seen, "zoe@example.test").await;
    assert!(warned.contains("mallory@example.test") && !warned.contains("/verify-email/"), "{warned}");
    let link = token_in(&mailbox.next(seen, "mallory@example.test").await, "verify-email");

    // Zoe resets her password from the link sent to her address.
    let seen = mailbox.count();
    let res = client()
        .post(s.api("/password-reset"))
        .json(&json!({"email": "zoe@example.test"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let reset = token_in(&mailbox.next(seen, "zoe@example.test").await, "reset-password");
    let zoe = client();
    let res = zoe
        .post(s.api(&format!("/password-reset/{reset}")))
        .json(&json!({"password": "zoe-s-new-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // The change asked with the old password is dead.
    let res = confirm(&s, &link, "zoe-s-new-password").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let me: Value = zoe.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["user"]["email"], "zoe@example.test");
    assert!(me["pending_email"].is_null(), "{me}");

    // A change she makes herself: the old address hears of it twice, when
    // it is asked for and when it is done.
    let seen = mailbox.count();
    assert_eq!(change(&zoe, "zoe.new@example.test", "zoe-s-new-password").await, StatusCode::OK);
    let asked = mailbox.next(seen, "zoe@example.test").await;
    let link = token_in(&mailbox.next(seen, "zoe.new@example.test").await, "verify-email");
    let seen = mailbox.settled().await;
    let res = confirm(&s, &link, "zoe-s-new-password").await;
    assert_eq!(res.status(), StatusCode::OK);
    let done = mailbox.next(seen, "zoe@example.test").await;
    assert!(done.contains("zoe.new@example.test") && done != asked, "{done}");
}
