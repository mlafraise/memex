//! The event stream: who hears what, and how fast a change of rights or
//! the end of a session is obeyed.

use super::*;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_with(s: &Server, token: &str) -> Ws {
    let mut req =
        format!("{}/api/v1/events", s.url.replace("http://", "ws://")).into_client_request().unwrap();
    req.headers_mut()
        .insert("cookie", format!("{}={token}", crate::extract::SESSION_COOKIE).parse().unwrap());
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

/// A stream for the user behind `c`, on a session of its own: the token
/// is returned so that the test can end that session.
async fn ws_of(s: &Server, c: &Client) -> (Ws, String) {
    let cookie = session_cookie_of(s, c).await;
    let token = cookie.split_once('=').unwrap().1.to_string();
    (ws_with(s, &token).await, token)
}

async fn user_id(s: &Server, c: &Client) -> String {
    let me: Value = c.get(s.api("/me")).send().await.unwrap().json().await.unwrap();
    me["user"]["id"].as_str().unwrap().to_string()
}

/// Reads what is left to read; true when the server closed the stream.
async fn closed(ws: &mut Ws) -> bool {
    loop {
        match tokio::time::timeout(std::time::Duration::from_millis(700), ws.next()).await {
            Err(_) => return false,
            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
            Ok(Some(Ok(_))) => {}
        }
    }
}

async fn drain(ws: &mut Ws) {
    while next_event(ws).await.is_some() {}
}

async fn set_grant(s: &Server, c: &Client, brain: &str, path: &str, user: &str, level: &str) {
    let res = c
        .put(s.api(&format!("/brains/{brain}/grants")))
        .json(&json!({"path": path, "user_id": user, "level": level}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

/// The first event a socket judges fills what it remembers; everything
/// below happens after that, so a stream that trusted its memory instead
/// of noticing the change would deliver the event that must not be.
#[tokio::test]
async fn a_change_of_rights_is_obeyed_by_the_very_next_event() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let grants = json!([{"brain_id": b, "path": "Clients", "level": "read"}]);
    let (guest, guest_id) = s.invite(&admin, "g@example.test", "guest", grants).await;
    let (mut ws, _) = ws_of(&s, &guest).await;
    drain(&mut ws).await;

    s.put(&admin, &b, "Clients/a.md", "1").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "Clients/a.md");
    s.put(&admin, &b, "Clients/a.md", "2").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "Clients/a.md");

    // Revoked: told so, and the next save is not for them.
    let res = admin
        .delete(s.api(&format!("/brains/{b}/grants?path=Clients&user_id={guest_id}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    s.put(&admin, &b, "Clients/a.md", "3").await;
    let ev = next_event(&mut ws).await.unwrap();
    assert_eq!(
        (ev["type"].as_str(), ev["user_id"].as_str()),
        (Some("scope_changed"), Some(guest_id.as_str()))
    );
    assert!(next_event(&mut ws).await.is_none(), "a revoked grant still delivered an event");

    // Granted elsewhere: heard from the next save on, there and only there.
    set_grant(&s, &admin, &b, "Finance", &guest_id, "read").await;
    s.put(&admin, &b, "Clients/a.md", "4").await;
    s.put(&admin, &b, "Finance/f.md", "1").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["type"], "scope_changed");
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "Finance/f.md");
    assert!(next_event(&mut ws).await.is_none());

    // A rename out of what they read does not say where the file went.
    let res = admin
        .post(s.api(&format!("/brains/{b}/move")))
        .json(&json!({"from": "Finance/f.md", "to": "Clients/f.md"}))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.text().await.unwrap());
    let mut seen = Vec::new();
    while let Some(ev) = next_event(&mut ws).await {
        assert!(!ev.to_string().contains("Clients"), "{ev}");
        seen.push(ev["change"]["path"].as_str().unwrap_or_default().to_string());
    }
    assert_eq!(seen, ["Finance/f.md"]);

    // The brain is deleted, then one of the same name is made by someone
    // else: nothing of the new one is theirs.
    s.put(&admin, &b, "Finance/g.md", "1").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "Finance/g.md");
    assert_eq!(
        admin.delete(s.api(&format!("/brains/{b}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(next_event(&mut ws).await.unwrap()["type"], "brains_changed");
    let b2 = s.brain(&admin, "Agence").await;
    s.put(&admin, &b2, "Finance/g.md", "1").await;
    assert!(next_event(&mut ws).await.is_none());
}

#[tokio::test]
async fn a_role_change_is_obeyed_by_the_very_next_event() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    // A second administrator reads every brain by role alone.
    let (second, second_id) = s.invite(&admin, "second@example.test", "admin", json!([])).await;
    let (mut ws, _) = ws_of(&s, &second).await;
    drain(&mut ws).await;
    s.put(&admin, &b, "a.md", "1").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "a.md");

    let res = admin
        .patch(s.api(&format!("/users/{second_id}")))
        .json(&json!({"role": "member"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    s.put(&admin, &b, "a.md", "2").await;
    let mut heard = Vec::new();
    while let Some(ev) = next_event(&mut ws).await {
        heard.push(ev["type"].as_str().unwrap().to_string());
    }
    assert_eq!(heard, ["brains_changed"], "a former administrator still hears the brain");

    // Opening registration takes every brain from the role, at once.
    s.state.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let (mut admin_ws, _) = ws_of(&s, &admin).await;
    drain(&mut admin_ws).await;
    let b2 = s.brain(&second, "Second").await;
    drain(&mut admin_ws).await;
    s.put(&second, &b2, "s.md", "1").await;
    assert_eq!(next_event(&mut admin_ws).await.unwrap()["change"]["path"], "s.md");
    s.state.svc.store.set_setting("registration", "open").unwrap();
    s.put(&second, &b2, "s.md", "2").await;
    assert!(next_event(&mut admin_ws).await.is_none());
}

#[tokio::test]
async fn a_session_that_ends_hears_nothing_more() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let (member, member_id) = s
        .invite(&admin, "m@example.test", "member", json!([{"brain_id": b, "path": "", "level": "read"}]))
        .await;
    let store = &s.state.svc.store;

    // Signed out.
    let (mut ws, token) = ws_of(&s, &member).await;
    drain(&mut ws).await;
    s.put(&admin, &b, "a.md", "1").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "a.md");
    accounts::logout(store, &token).unwrap();
    s.put(&admin, &b, "a.md", "2").await;
    assert!(next_event(&mut ws).await.is_none(), "a closed session still delivered an event");
    assert!(closed(&mut ws).await);

    // The password changes: every other session of the account is closed.
    let (mut ws, _) = ws_of(&s, &member).await;
    drain(&mut ws).await;
    s.put(&admin, &b, "a.md", "3").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "a.md");
    let res = member
        .post(s.api("/me/password"))
        .json(&json!({"current": PW, "new": "another-long-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    s.put(&admin, &b, "a.md", "4").await;
    assert!(next_event(&mut ws).await.is_none());
    assert!(closed(&mut ws).await);

    // The session reaches its end by itself, between two pings.
    let user = store.get_user(&member_id).unwrap().unwrap();
    let token = "short-lived-session-token";
    store
        .create_session(&memex_auth::crypto::hash_token(token), &user.id, memex_core::now() + 2, "ws")
        .unwrap();
    let mut ws = ws_with(&s, token).await;
    drain(&mut ws).await;
    s.put(&admin, &b, "a.md", "5").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "a.md");
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    s.put(&admin, &b, "a.md", "6").await;
    assert!(next_event(&mut ws).await.is_none(), "an expired session still delivered an event");
    assert!(closed(&mut ws).await);

    // The account is deleted.
    let (mut ws, _) = ws_of(&s, &member).await;
    drain(&mut ws).await;
    s.put(&admin, &b, "a.md", "7").await;
    assert_eq!(next_event(&mut ws).await.unwrap()["change"]["path"], "a.md");
    let res = admin.delete(s.api(&format!("/users/{member_id}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    s.put(&admin, &b, "a.md", "8").await;
    assert!(next_event(&mut ws).await.is_none());
    assert!(closed(&mut ws).await);
}

#[tokio::test]
async fn events_reach_only_the_people_concerned() {
    let s = server().await;
    s.state.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let admin = s.admin().await;
    let (one, one_id) = s.invite(&admin, "one@example.test", "member", json!([])).await;
    let (two, two_id) = s.invite(&admin, "two@example.test", "member", json!([])).await;
    let (mut admin_ws, _) = ws_of(&s, &admin).await;
    let (mut one_ws, _) = ws_of(&s, &one).await;
    let (mut two_ws, _) = ws_of(&s, &two).await;
    for ws in [&mut admin_ws, &mut one_ws, &mut two_ws] {
        drain(ws).await;
    }
    assert_eq!(s.state.events.len(), 3);

    // A new brain: its creator and the administrators (who read every
    // brain here) list theirs again; nobody else is disturbed.
    let b = s.brain(&one, "Carnet").await;
    assert_eq!(next_event(&mut one_ws).await.unwrap()["type"], "brains_changed");
    assert_eq!(next_event(&mut admin_ws).await.unwrap()["type"], "brains_changed");
    assert!(next_event(&mut two_ws).await.is_none());
    s.put(&one, &b, "a.md", "1").await;
    assert_eq!(next_event(&mut one_ws).await.unwrap()["change"]["path"], "a.md");
    assert_eq!(next_event(&mut admin_ws).await.unwrap()["change"]["path"], "a.md");
    assert!(next_event(&mut two_ws).await.is_none());

    // Shared: the other member hears of it from then on.
    set_grant(&s, &one, &b, "", &two_id, "read").await;
    let ev = next_event(&mut two_ws).await.unwrap();
    assert_eq!((ev["type"].as_str(), ev["user_id"].as_str()), (Some("scope_changed"), Some(two_id.as_str())));
    s.put(&one, &b, "a.md", "2").await;
    assert_eq!(next_event(&mut two_ws).await.unwrap()["change"]["path"], "a.md");
    drain(&mut one_ws).await;
    drain(&mut admin_ws).await;

    // Renamed, then deleted: everyone who could see it is told, the
    // deletion included (asked before the grants went).
    let res =
        one.patch(s.api(&format!("/brains/{b}"))).json(&json!({"name": "Cahier"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    for ws in [&mut admin_ws, &mut one_ws, &mut two_ws] {
        assert_eq!(next_event(ws).await.unwrap()["type"], "brains_changed");
    }
    assert_eq!(
        one.delete(s.api(&format!("/brains/{b}"))).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    for ws in [&mut admin_ws, &mut one_ws, &mut two_ws] {
        assert_eq!(next_event(ws).await.unwrap()["type"], "brains_changed");
        assert!(next_event(ws).await.is_none());
    }

    // An account changes: the people around it, not everyone.
    let res =
        admin.patch(s.api(&format!("/users/{one_id}"))).json(&json!({"role": "guest"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(next_event(&mut one_ws).await.unwrap()["type"], "brains_changed");
    assert_eq!(next_event(&mut admin_ws).await.unwrap()["type"], "brains_changed");
    assert!(next_event(&mut two_ws).await.is_none());

    // A closed stream leaves nothing behind.
    drop((admin_ws, one_ws, two_ws));
    for _ in 0..50 {
        if s.state.events.len() == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("{} sockets still subscribed", s.state.events.len());
}

/// Events of an encrypted brain go to the sessions that can open it, while
/// it is open: neither a grant nor an earlier event is enough.
#[tokio::test]
async fn events_of_an_encrypted_brain_need_its_key_each_time() {
    let s = server().await;
    s.state.svc.store.set_setting("brain_encryption", "optional").unwrap();
    let admin = s.admin().await;
    let res = admin.post(s.api("/me/recovery-key")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        admin.post(s.api("/me/recovery-key/confirm")).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let v: Value = admin
        .post(s.api("/brains"))
        .json(&json!({"name": "Secret", "encrypted": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let b = v["brain"]["id"].as_str().unwrap().to_string();

    // One session opened with the password (it carries the keys), one
    // without.
    let user = s.state.svc.store.get_user(&user_id(&s, &admin).await).unwrap().unwrap();
    let keyed = accounts::open_session_with_password(&s.state.svc.store, &user, PW, "ws").unwrap();
    let mut with_key = ws_with(&s, &keyed).await;
    let (mut without_key, _) = ws_of(&s, &admin).await;
    drain(&mut with_key).await;
    drain(&mut without_key).await;

    for round in ["1", "2"] {
        s.put(&admin, &b, "a.md", round).await;
        assert_eq!(next_event(&mut with_key).await.unwrap()["change"]["path"], "a.md");
        assert!(next_event(&mut without_key).await.is_none());
    }

    // Locked: a change announced while the brain is closed is for nobody.
    s.state.svc.close_brain(&b);
    let change: memex_core::Change = serde_json::from_value(json!({
        "seq": 9, "path": "a.md", "op": "put", "hash": null, "prev_hash": null, "size": 1,
        "author_id": null, "author_name": "x", "via": "web", "client": null, "commit_oid": null, "at": 0,
    }))
    .unwrap();
    s.state.svc.emit(memex_service::Event::Changed { brain_id: b.clone(), change });
    assert!(next_event(&mut with_key).await.is_none(), "a locked brain still delivered an event");
    assert!(next_event(&mut without_key).await.is_none());

    // Opened again by a request: heard again.
    s.put(&admin, &b, "a.md", "3").await;
    assert_eq!(next_event(&mut with_key).await.unwrap()["change"]["path"], "a.md");
    assert!(next_event(&mut without_key).await.is_none());
}

/// What a socket remembers is only worth something if everyday traffic
/// leaves the counters alone: a save, a read or a search that moved one
/// would send every socket back to the database for every event.
#[tokio::test]
async fn everyday_traffic_moves_no_counter() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "a.md", "zebre").await;
    let token = oauth_access_token(&s, &admin, json!([{"brain_id": b, "path": "", "level": "editor"}])).await;
    let before = s.state.svc.store.epochs();
    for round in 0..3 {
        s.put(&admin, &b, "a.md", &format!("zebre {round}")).await;
        s.put(&admin, &b, &format!("Notes/n{round}.md"), "zebre").await;
        for path in ["tree", "files/a.md", "search?q=zebre", "graph", "changes"] {
            let res = admin.get(s.api(&format!("/brains/{b}/{path}"))).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{path}");
        }
        assert_eq!(admin.get(s.api("/brains")).send().await.unwrap().status(), StatusCode::OK);
        assert_eq!(admin.get(s.api("/me")).send().await.unwrap().status(), StatusCode::OK);
        // An AI client at work, too.
        let res = Client::new()
            .post(format!("{}/mcp", s.url))
            .bearer_auth(&token)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                "name": "write_note", "arguments": {"brain": b, "path": format!("ai{round}.md"), "content": "zebre"},
            }}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        assert_ne!(v["result"]["isError"], true, "{v}");
    }
    let res = admin.delete(s.api(&format!("/brains/{b}/files/a.md"))).send().await.unwrap();
    assert!(res.status().is_success());
    assert_eq!(s.state.svc.store.epochs(), before);
}

/// One account cannot hold event streams without end: past the bound the
/// newest is refused at the handshake, with a status a client backs off
/// on, and the streams in place keep working.
#[tokio::test]
async fn event_streams_are_bounded_per_user() {
    use crate::hub::MAX_SOCKETS_PER_USER;
    use tokio_tungstenite::tungstenite::Error as WsError;
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let (guest, _) = s.invite(&admin, "g@example.test", "member", json!([])).await;
    let cookie = session_cookie_of(&s, &admin).await;
    let token = cookie.split_once('=').unwrap().1.to_string();

    let mut held = Vec::new();
    for _ in 0..MAX_SOCKETS_PER_USER {
        held.push(ws_with(&s, &token).await);
    }
    let one_more = || async {
        let mut req =
            format!("{}/api/v1/events", s.url.replace("http://", "ws://")).into_client_request().unwrap();
        req.headers_mut()
            .insert("cookie", format!("{}={token}", crate::extract::SESSION_COOKIE).parse().unwrap());
        tokio_tungstenite::connect_async(req).await
    };
    match one_more().await {
        Err(WsError::Http(response)) => {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            let body: Value = serde_json::from_slice(response.body().as_deref().unwrap_or_default()).unwrap();
            assert_eq!(body["error"]["code"], "error-too-many-streams");
        }
        other => panic!("the stream over the bound was not refused: {:?}", other.map(|_| ())),
    }
    assert_eq!(s.state.events.len(), MAX_SOCKETS_PER_USER);

    // Another account is not concerned, and the first streams still hear.
    let (mut theirs, _) = ws_of(&s, &guest).await;
    s.put(&admin, &b, "a.md", "1").await;
    let mut first = held.remove(0);
    let mut heard = false;
    while let Some(ev) = next_event(&mut first).await {
        heard |= ev["change"]["path"] == "a.md";
    }
    assert!(heard);
    assert!(!closed(&mut theirs).await);

    // A stream that ends frees its place.
    first.close(None).await.unwrap();
    drop(first);
    let mut again = None;
    for _ in 0..40 {
        if let Ok((ws, _)) = one_more().await {
            again = Some(ws);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(again.is_some(), "the place of a closed stream was not given back");
}

/// A connection lost without a goodbye stops answering pings: its stream
/// is closed and its place given back, where it would otherwise be held
/// until the network stack gives up on it, many minutes later.
#[tokio::test]
async fn a_stream_that_stops_answering_is_closed() {
    use axum::extract::ws::WebSocketUpgrade;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use std::time::Duration;
    let s = server().await;
    let admin = s.admin().await;
    let cookie = session_cookie_of(&s, &admin).await;
    let admin_id = user_id(&s, &admin).await;

    // The event stream with short delays: a ping every 100 ms, gone after
    // 350 ms of silence.
    let route = axum::routing::get(
        |State(state): State<AppState>, headers: HeaderMap, ws: WebSocketUpgrade| async move {
            let user = headers.get("x-test-user").unwrap().to_str().unwrap().to_string();
            let seat = state.events.seat(&user).unwrap();
            ws.on_upgrade(move |socket| {
                crate::routes::events::stream_with(
                    state,
                    headers,
                    seat,
                    socket,
                    Duration::from_millis(100),
                    Duration::from_millis(350),
                )
            })
        },
    );
    let url = serve_router(Router::new().route("/events", route).with_state(s.state.clone())).await;
    let connect = || async {
        let mut req = format!("{}/events", url.replace("http://", "ws://")).into_client_request().unwrap();
        req.headers_mut().insert("cookie", cookie.parse().unwrap());
        req.headers_mut().insert("x-test-user", admin_id.parse().unwrap());
        tokio_tungstenite::connect_async(req).await.unwrap().0
    };

    // Read from: every ping is answered, the stream stays.
    let mut answering = connect().await;
    // Never read from: the pings pile up unanswered, as on a dead line.
    let silent = connect().await;
    let reader = tokio::spawn(async move {
        let mut frames = 0;
        while let Ok(Some(Ok(_))) = tokio::time::timeout(Duration::from_millis(1500), answering.next()).await
        {
            frames += 1;
            if frames == 12 {
                break;
            }
        }
        (frames, answering)
    });
    let mut left = usize::MAX;
    for _ in 0..40 {
        left = s.state.events.len();
        if left == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(left, 1, "the silent stream kept its place");
    // Twelve pings is well past the delay: the one that answers was kept.
    let (frames, _answering) = reader.await.unwrap();
    assert_eq!(frames, 12);
    assert_eq!(s.state.events.len(), 1);
    drop(silent);
}
