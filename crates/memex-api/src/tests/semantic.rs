//! Semantic search over HTTP: administration, search modes, permissions.

use super::*;
use memex_embed::testing::HashEmbedder;
use memex_embed::Embedder;
use std::time::{Duration, Instant};

/// Makes the deterministic test embedder the installed model.
fn install_test_embedder(s: &Server) -> Arc<HashEmbedder> {
    let embedder = Arc::new(HashEmbedder::new("hash-v1", 256));
    let shared: Arc<dyn Embedder> = embedder.clone();
    s.state.svc.semantic_configure(|c| {
        c.embedder = Some(shared);
        c.debounce = Duration::from_millis(50);
    });
    embedder
}

async fn get(s: &Server, c: &Client, path: &str) -> Value {
    let res = c.get(s.api(path)).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "GET {path}");
    res.json().await.unwrap()
}

async fn post(s: &Server, c: &Client, path: &str, body: Value) -> Value {
    let res = c.post(s.api(path)).json(&body).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "POST {path}");
    res.json().await.unwrap()
}

async fn wait_for_status(s: &Server, c: &Client, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = get(s, c, "/admin/semantic").await;
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {status}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn hit_paths(v: &Value) -> Vec<String> {
    v["hits"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap().to_string()).collect()
}

fn sorted_keys(v: &Value) -> Vec<String> {
    let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn administration_and_search_modes() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agency").await;
    s.put(&admin, &b, "Animals/zebra.md", "# Zebra facts\n\nZebras live in a herd on the savanna grassland.")
        .await;
    s.put(&admin, &b, "Animals/herd.md", "# Herd animals\n\nAntelopes form a herd on the savanna grassland.")
        .await;
    s.put(&admin, &b, "Finance/budget.md", "# Budget\n\nThe secret budget for the savanna trip.").await;

    // Before anything is enabled: keyword search with the two new fields.
    let before = get(&s, &admin, &format!("/brains/{b}/search?q=savanna")).await;
    assert_eq!(sorted_keys(&before), ["hits", "mode", "semantic_available"]);
    assert_eq!((&before["mode"], &before["semantic_available"]), (&json!("keyword"), &json!(false)));
    assert_eq!(before["hits"].as_array().unwrap().len(), 3);
    assert_eq!(sorted_keys(&before["hits"][0]), ["match", "path", "score", "snippet", "title"]);
    assert!(before["hits"].as_array().unwrap().iter().all(|h| h["match"] == "keyword"));
    assert!(before["hits"][0]["snippet"].as_str().unwrap().contains("<mark>savanna</mark>"));
    // Asking for more than is available falls back and says so.
    for mode in ["semantic", "hybrid", "keyword", ""] {
        let v = get(&s, &admin, &format!("/brains/{b}/search?q=savanna&mode={mode}")).await;
        assert_eq!(v["mode"], "keyword", "{mode}");
        assert_eq!(v["hits"], before["hits"], "{mode}");
    }
    let res = admin.get(s.api(&format!("/brains/{b}/search?q=savanna&mode=fuzzy"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Status before enabling: the model that would be installed is described.
    let status = get(&s, &admin, "/admin/semantic").await;
    assert_eq!(sorted_keys(&status), ["enabled", "index", "install", "installed", "model"]);
    assert_eq!((&status["enabled"], &status["installed"]), (&json!(false), &json!(false)));
    assert_eq!(sorted_keys(&status["model"]), ["dimensions", "id", "license", "name", "size_bytes"]);
    assert_eq!(status["model"]["id"], "potion-multilingual-128M");
    assert_eq!(status["model"]["license"], "MIT");
    assert!(status["model"]["size_bytes"].as_u64().unwrap() > 500_000_000);
    assert_eq!(status["install"], json!({"state": "idle", "progress": null, "error": null}));
    assert_eq!(status["index"], json!({"state": "idle", "notes_indexed": 0, "notes_total": 3, "chunks": 0}));

    // Enabling without a model and without a download source fails cleanly.
    let status = post(&s, &admin, "/admin/semantic", json!({"enabled": true})).await;
    assert_eq!((&status["enabled"], &status["installed"]), (&json!(true), &json!(false)));
    assert_eq!(status["install"]["state"], "failed");
    assert!(status["install"]["error"].as_str().unwrap().contains("memex model install"));
    assert_eq!(get(&s, &admin, &format!("/brains/{b}/search?q=savanna")).await["mode"], "keyword");
    post(&s, &admin, "/admin/semantic", json!({"enabled": false})).await;

    // With a model: enabling starts indexing in the background.
    let embedder = install_test_embedder(&s);
    let status = post(&s, &admin, "/admin/semantic", json!({"enabled": true})).await;
    assert_eq!((&status["enabled"], &status["installed"]), (&json!(true), &json!(true)));
    assert_eq!(status["model"]["id"], "hash-v1");
    let status = wait_for_status(&s, &admin, "indexing", |v| v["index"]["notes_indexed"] == 3).await;
    assert_eq!(status["index"], json!({"state": "idle", "notes_indexed": 3, "notes_total": 3, "chunks": 3}));
    assert_eq!(embedder.texts_embedded(), 3);

    // Default mode is now hybrid.
    let query = "antelopes herd savanna grassland";
    let hybrid = get(&s, &admin, &format!("/brains/{b}/search?q={query}")).await;
    assert_eq!((&hybrid["mode"], &hybrid["semantic_available"]), (&json!("hybrid"), &json!(true)));
    let by_path =
        |v: &Value, path: &str| v["hits"].as_array().unwrap().iter().find(|h| h["path"] == path).cloned();
    assert_eq!(hybrid["hits"][0]["path"], "Animals/herd.md");
    assert_eq!(hybrid["hits"][0]["match"], "both");
    assert!(hybrid["hits"][0]["snippet"].as_str().unwrap().contains("<mark>"));
    let zebra = by_path(&hybrid, "Animals/zebra.md").unwrap();
    assert_eq!(zebra["match"], "semantic");
    assert_eq!(zebra["title"], "Zebra facts");
    assert_eq!(zebra["snippet"], "Zebras live in a herd on the savanna grassland.");
    assert_eq!(get(&s, &admin, &format!("/brains/{b}/search?q={query}&mode=hybrid")).await, hybrid);
    // The other modes on request.
    let keyword = get(&s, &admin, &format!("/brains/{b}/search?q={query}&mode=keyword")).await;
    assert_eq!(
        (keyword["mode"].clone(), hit_paths(&keyword)),
        (json!("keyword"), vec!["Animals/herd.md".to_string()])
    );
    assert_eq!(keyword["semantic_available"], true);
    let semantic = get(&s, &admin, &format!("/brains/{b}/search?q={query}&mode=semantic&limit=2")).await;
    assert_eq!(semantic["mode"], "semantic");
    assert_eq!(hit_paths(&semantic), ["Animals/herd.md", "Animals/zebra.md"]);
    assert!(semantic["hits"].as_array().unwrap().iter().all(|h| h["match"] == "semantic"));

    // New notes are picked up without any call.
    s.put(&admin, &b, "Animals/heron.md", "# Heron\n\nA heron fishes in the marsh.").await;
    wait_for_status(&s, &admin, "the new note", |v| v["index"]["notes_indexed"] == 4).await;
    let v = get(&s, &admin, &format!("/brains/{b}/search?q=marsh heron fishing&mode=semantic")).await;
    assert_eq!(hit_paths(&v), ["Animals/heron.md"]);

    // Reindex embeds everything again.
    let status = post(&s, &admin, "/admin/semantic/reindex", json!({})).await;
    assert_eq!(status["enabled"], true);
    wait_for_status(&s, &admin, "the reindex", |v| {
        v["index"]["notes_indexed"] == 4 && v["index"]["chunks"] == 4
    })
    .await;
    assert_eq!(embedder.texts_embedded(), 8);

    // Disabling keeps the vectors and falls back; purge drops them.
    let status = post(&s, &admin, "/admin/semantic", json!({"enabled": false})).await;
    assert_eq!((&status["enabled"], &status["index"]["chunks"]), (&json!(false), &json!(4)));
    let v = get(&s, &admin, &format!("/brains/{b}/search?q={query}&mode=semantic")).await;
    assert_eq!((v["mode"].clone(), v["semantic_available"].clone()), (json!("keyword"), json!(false)));
    assert_eq!(hit_paths(&v), hit_paths(&keyword));
    assert!(v["hits"].as_array().unwrap().iter().all(|h| h["match"] == "keyword"));
    let status = post(&s, &admin, "/admin/semantic/purge", json!({})).await;
    assert_eq!(status["index"]["chunks"], 0);

    // Everything was recorded in the audit log.
    let audit = get(&s, &admin, "/admin/audit").await;
    let actions: Vec<&str> =
        audit["entries"].as_array().unwrap().iter().filter_map(|e| e["action"].as_str()).collect();
    for action in ["semantic.enabled", "semantic.disabled", "semantic.reindex", "semantic.purge"] {
        assert!(actions.contains(&action), "{action} missing from {actions:?}");
    }
    // A malformed body is refused.
    let res = admin.post(s.api("/admin/semantic")).json(&json!({"enabled": "yes"})).send().await.unwrap();
    assert!(res.status().is_client_error());
}

#[tokio::test]
async fn semantic_results_follow_the_callers_rights() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agency").await;
    s.put(&admin, &b, "Clients/Martin/a.md", "# A\n\nzebra zebra zebra migration report").await;
    s.put(&admin, &b, "Finance/secret1.md", "# S1\n\nzebra zebra migration report budget").await;
    s.put(&admin, &b, "Clients/Martin/b.md", "# B\n\nzebra migration notes with several other words").await;
    s.put(&admin, &b, "Finance/secret2.md", "# S2\n\nzebra migration").await;
    s.put(&admin, &b, "Clients/Leroux/c.md", "# C\n\nzebra migration report for Leroux").await;
    install_test_embedder(&s);
    post(&s, &admin, "/admin/semantic", json!({"enabled": true})).await;
    wait_for_status(&s, &admin, "indexing", |v| v["index"]["notes_indexed"] == 5).await;

    let (guest, _) = s
        .invite(
            &admin,
            "guest@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Clients/Martin", "level": "read"}]),
        )
        .await;
    let (member, _) = s.invite(&admin, "member@example.test", "member", json!([])).await;
    let token =
        oauth_access_token(&s, &admin, json!([{"brain_id": b, "path": "Clients/Martin", "level": "read"}]))
            .await;
    let ai = Client::new();

    let search = |c: &Client, bearer: Option<&str>, mode: &str, q: &str| {
        let mut request = c.get(s.api(&format!("/brains/{b}/search?q={q}&mode={mode}")));
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        async move {
            let res = request.send().await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            res.json::<Value>().await.unwrap()
        }
    };

    let query = "zebra migration report";
    let everything = search(&admin, None, "semantic", query).await;
    let all_paths = hit_paths(&everything);
    assert_eq!(all_paths.len(), 5);
    assert!(all_paths.iter().any(|p| p.starts_with("Finance/")));
    let visible: Vec<String> =
        all_paths.iter().filter(|p| p.starts_with("Clients/Martin/")).cloned().collect();
    assert_eq!(visible.len(), 2);
    let score_of = |v: &Value, path: &str| {
        v["hits"].as_array().unwrap().iter().find(|h| h["path"] == path).map(|h| h["score"].clone())
    };

    for (who, client, bearer) in [("guest", &guest, None), ("capped OAuth client", &ai, Some(token.as_str()))]
    {
        // Same notes, in the same order and with the same scores as the
        // administrator sees them, minus the hidden ones.
        let semantic = search(client, bearer, "semantic", query).await;
        assert_eq!(hit_paths(&semantic), visible, "{who}");
        for path in &visible {
            assert_eq!(score_of(&semantic, path), score_of(&everything, path), "{who}: {path}");
        }
        for mode in ["hybrid", "keyword", ""] {
            let v = search(client, bearer, mode, query).await;
            assert!(hit_paths(&v).iter().all(|p| p.starts_with("Clients/Martin/")), "{who} {mode}: {v}");
            assert!(!v.to_string().contains("secret") && !v.to_string().contains("Finance"), "{who} {mode}");
        }
        // A query only hidden notes answer.
        for mode in ["semantic", "hybrid"] {
            assert_eq!(search(client, bearer, mode, "budget").await["hits"], json!([]), "{who} {mode}");
        }
    }
    // No right on the brain at all: it does not exist.
    let res = member.get(s.api(&format!("/brains/{b}/search?q=zebra&mode=semantic"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // The administration endpoints are for administrators using the app.
    for (who, client, bearer) in
        [("guest", &guest, None), ("member", &member, None), ("OAuth client", &ai, Some(token.as_str()))]
    {
        let with_auth = |request: reqwest::RequestBuilder| match bearer {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        let res = with_auth(client.get(s.api("/admin/semantic"))).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{who}");
        for path in ["/admin/semantic", "/admin/semantic/reindex", "/admin/semantic/purge"] {
            let res =
                with_auth(client.post(s.api(path))).json(&json!({"enabled": false})).send().await.unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{who} {path}");
        }
    }
    let res = Client::new().get(s.api("/admin/semantic")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // None of those attempts changed anything.
    let status = get(&s, &admin, "/admin/semantic").await;
    assert_eq!((&status["enabled"], &status["index"]["chunks"]), (&json!(true), &json!(5)));
}

/// `folder` restricts the search to one folder: its notes are returned
/// even when more notes than any answer holds match better elsewhere.
#[tokio::test]
async fn search_is_limited_to_a_folder_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    for i in 0..110 {
        s.put(&admin, &b, &format!("Archive/{i:03}.md"), "# Zanzibar\n\nzanzibar zanzibar zanzibar\n").await;
    }
    let filler = "Minutes of a meeting about invoices, suppliers, deadlines and holidays.";
    for path in ["Clients/Martin/one.md", "Clients/Martin/Sub/two.md", "Clients/Martin & Co/three.md"] {
        s.put(&admin, &b, path, &format!("# Call\n\n{filler} Zanzibar came up once.\n")).await;
    }
    s.put(&admin, &b, "Clients/Martinez/four.md", "# Zanzibar\n\nzanzibar\n").await;
    let search = |c: &Client, query: &str| {
        let url = s.api(&format!("/brains/{b}/search?q=zanzibar&{query}"));
        let c = c.clone();
        async move {
            let res = c.get(url).send().await.unwrap();
            (res.status(), res.json::<Value>().await.unwrap())
        }
    };
    let found = |v: &Value| {
        let mut paths = hit_paths(v);
        paths.sort();
        paths
    };

    let (status, everywhere) = search(&admin, "limit=100").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(everywhere["hits"].as_array().unwrap().len(), 100);
    assert!(!hit_paths(&everywhere).iter().any(|p| p.starts_with("Clients/Martin/")));

    let (_, inside) = search(&admin, "folder=Clients/Martin").await;
    assert_eq!(found(&inside), ["Clients/Martin/Sub/two.md", "Clients/Martin/one.md"]);
    assert_eq!(sorted_keys(&inside), sorted_keys(&everywhere));
    let (_, one) = search(&admin, "folder=Clients%2FMartin&limit=1").await;
    assert_eq!(one["hits"].as_array().unwrap().len(), 1);
    assert!(hit_paths(&one)[0].starts_with("Clients/Martin/"));
    // Encoded as any path is; slashes around it and an empty value are fine.
    let (_, encoded) = search(&admin, "folder=Clients%2FMartin%20%26%20Co").await;
    assert_eq!(found(&encoded), ["Clients/Martin & Co/three.md"]);
    let (_, slashes) = search(&admin, "folder=/Clients/Martin/Sub/").await;
    assert_eq!(found(&slashes), ["Clients/Martin/Sub/two.md"]);
    let (_, empty) = search(&admin, "folder=&limit=100").await;
    assert_eq!(empty["hits"].as_array().unwrap().len(), 100);
    // With the other parameters.
    let (_, keyword) = search(&admin, "folder=Clients/Martin&mode=keyword&include_archived=true").await;
    assert_eq!(found(&keyword), found(&inside));
    for folder in ["Clients/Mart", "clients/martin", "Clients/Martin/one.md", "Nowhere"] {
        let (status, none) = search(&admin, &format!("folder={folder}")).await;
        assert_eq!((status, &none["hits"]), (StatusCode::OK, &json!([])), "{folder}");
    }
    let (status, refused) = search(&admin, "folder=../Agence").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["error"]["code"], "error-path-invalid", "{refused}");

    // A guest of one folder: a folder above it shows that folder only, and
    // a folder it cannot see answers exactly like one that does not exist.
    let (guest, _) = s
        .invite(
            &admin,
            "guest@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Clients/Martin/Sub", "level": "read"}]),
        )
        .await;
    let (_, above) = search(&guest, "folder=Clients").await;
    assert_eq!(found(&above), ["Clients/Martin/Sub/two.md"]);
    let (hidden_status, hidden) = search(&guest, "folder=Archive").await;
    let (missing_status, missing) = search(&guest, "folder=Nowhere").await;
    assert_eq!((hidden_status, &hidden), (missing_status, &missing));
    assert_eq!((hidden_status, &hidden["hits"]), (StatusCode::OK, &json!([])));
}
