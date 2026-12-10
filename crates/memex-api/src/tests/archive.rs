//! Soft forgetting over HTTP: archiving, "superseded by", passages, the
//! notes to sort.

use super::*;

async fn get(s: &Server, c: &Client, path: &str) -> Value {
    let res = c.get(s.api(path)).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "GET {path}");
    res.json().await.unwrap()
}

async fn post(s: &Server, c: &Client, path: &str, body: Value) -> (StatusCode, Value) {
    let res = c.post(s.api(path)).json(&body).send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn hits(s: &Server, c: &Client, brain: &str, query: &str) -> Vec<String> {
    let v = get(s, c, &format!("/brains/{brain}/search?{query}")).await;
    let mut paths: Vec<String> =
        v["hits"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap().to_string()).collect();
    paths.sort();
    paths
}

async fn text(s: &Server, c: &Client, brain: &str, path: &str) -> String {
    c.get(s.api(&format!("/brains/{brain}/files/{path}"))).send().await.unwrap().text().await.unwrap()
}

#[tokio::test]
async fn notes_are_archived_and_restored_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Old/plan.md", "# Plan\n\nzanzibar, see [[now]]\n").await;
    s.put(&admin, &b, "now.md", "# Now\n\nzanzibar\n").await;

    let (status, v) = post(
        &s,
        &admin,
        &format!("/brains/{b}/archive"),
        json!({"paths": ["Old/plan.md"], "archived": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["files"][0]["path"], "Old/plan.md");
    assert!(text(&s, &admin, &b, "Old/plan.md").await.starts_with("---\narchived: true\n---\n# Plan"));

    // Marked in the tree; out of search and of the graph unless asked for.
    let tree = get(&s, &admin, &format!("/brains/{b}/tree")).await;
    let entry =
        |path: &str| tree["entries"].as_array().unwrap().iter().find(|e| e["path"] == path).unwrap().clone();
    assert_eq!(entry("Old/plan.md")["archived"], true);
    assert!(entry("now.md").get("archived").is_none());
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar").await, ["now.md"]);
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar&include_archived=true").await, ["Old/plan.md", "now.md"]);
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar&include_archived=0").await, ["now.md"]);
    let graph = get(&s, &admin, &format!("/brains/{b}/graph")).await;
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 1);
    assert!(graph["edges"].as_array().unwrap().is_empty());
    let graph = get(&s, &admin, &format!("/brains/{b}/graph?include_archived=1")).await;
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
    let archived: Vec<&Value> =
        graph["nodes"].as_array().unwrap().iter().filter(|n| n["archived"] == true).collect();
    assert_eq!(archived.len(), 1);

    // One entry of the history per action.
    let history = get(&s, &admin, &format!("/brains/{b}/history/Old/plan.md")).await;
    assert_eq!(history["changes"].as_array().unwrap().len(), 2);
    let (status, _) = post(
        &s,
        &admin,
        &format!("/brains/{b}/archive"),
        json!({"paths": ["Old/plan.md"], "archived": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&s, &admin, &b, "Old/plan.md").await, "# Plan\n\nzanzibar, see [[now]]\n");
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar").await, ["Old/plan.md", "now.md"]);

    // Refusals.
    let (status, v) =
        post(&s, &admin, &format!("/brains/{b}/archive"), json!({"paths": [], "archived": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let (status, v) =
        post(&s, &admin, &format!("/brains/{b}/archive"), json!({"paths": ["nope.md"], "archived": true}))
            .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
    let (reader, _) = s
        .invite(
            &admin,
            "reader@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Old", "level": "read"}]),
        )
        .await;
    let (status, v) = post(
        &s,
        &reader,
        &format!("/brains/{b}/archive"),
        json!({"paths": ["Old/plan.md"], "archived": true}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    let (status, _) =
        post(&s, &reader, &format!("/brains/{b}/archive"), json!({"paths": ["now.md"], "archived": true}))
            .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn passages_and_replacements_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    let note = "# Trip\n\nBudget is 900.\n\n## Former\n\nIt was 400 zanzibar.\n";
    let meta = s.put(&admin, &b, "trip.md", note).await;
    s.put(&admin, &b, "trip v2.md", "# Trip, again\n").await;
    let url = format!("/brains/{b}/archive/passage");

    let body =
        json!({"path": "trip.md", "archived": true, "section": "Former", "if_match": meta["meta"]["hash"]});
    let (status, v) = post(&s, &admin, &url, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let archived = text(&s, &admin, &b, "trip.md").await;
    assert!(
        archived
            .contains("<!-- memex:archived -->\n## Former\n\nIt was 400 zanzibar.\n<!-- /memex:archived -->"),
        "{archived}"
    );
    assert!(hits(&s, &admin, &b, "q=zanzibar").await.is_empty());
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar&include_archived=1").await, ["trip.md"]);
    // The hash it was asked on is no longer the note's.
    let (status, v) = post(&s, &admin, &url, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["code"], "error-conflict");
    let (status, v) =
        post(&s, &admin, &url, json!({"path": "trip.md", "archived": true, "lines": [3, 3], "text": "x"}))
            .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let (status, v) =
        post(&s, &admin, &url, json!({"path": "trip.md", "archived": true, "lines": [6, 6]})).await;
    assert_eq!((status, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("error-already-archived")));
    let (status, _) =
        post(&s, &admin, &url, json!({"path": "trip.md", "archived": true, "lines": [3, 3]})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, v) =
        post(&s, &admin, &url, json!({"path": "trip.md", "archived": false, "all": true})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(text(&s, &admin, &b, "trip.md").await, note);

    // Replaced by another note: out of search, and the note says by which.
    let url = format!("/brains/{b}/supersede");
    let (status, v) = post(&s, &admin, &url, json!({"path": "trip.md", "by": "trip v2.md"})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(text(&s, &admin, &b, "trip.md").await.starts_with("---\nsuperseded_by: \"[[trip v2]]\"\n---\n"));
    assert!(hits(&s, &admin, &b, "q=budget").await.is_empty());
    let (status, v) = post(&s, &admin, &url, json!({"path": "trip.md", "by": "trip.md"})).await;
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("error-supersede-target"))
    );
    let (status, _) = post(&s, &admin, &url, json!({"path": "trip.md", "by": "nope.md"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = post(&s, &admin, &url, json!({"path": "trip.md", "by": null})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&s, &admin, &b, "trip.md").await, note);
}

#[tokio::test]
async fn the_notes_to_sort_are_listed_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "fresh.md", "today\n").await;
    // Nothing is old enough yet.
    let v = get(&s, &admin, &format!("/brains/{b}/to-sort")).await;
    assert_eq!(
        (v["total"].as_i64(), v["older_than_days"].as_i64(), v["reads_recorded"].as_bool()),
        (Some(0), Some(180), Some(true))
    );
    // A note last modified two years ago, as a replica would record it.
    let old = memex_service::SyncedChange {
        path: "old.md".into(),
        hash: Some(memex_core::content_hash(b"then\n")),
        author_name: Some("Admin".into()),
        at: Some(memex_core::now() - 700 * 86_400),
        ..Default::default()
    };
    let dir = s.state.svc.brains_dir().join("agence");
    std::fs::write(dir.join("old.md"), "then\n").unwrap();
    assert_eq!(s.state.svc.record_synced(&b, &[old]).unwrap(), 1);
    let v = get(&s, &admin, &format!("/brains/{b}/to-sort?days=365&limit=10")).await;
    assert_eq!(v["total"], 1);
    let note = &v["notes"][0];
    assert_eq!(
        (note["path"].as_str(), note["reads"].as_i64(), note["level"].as_str()),
        (Some("old.md"), Some(0), Some("owner"))
    );
    assert!(note["read_at"].is_null());
    // Opening it is using it: it leaves the list.
    text(&s, &admin, &b, "old.md").await;
    assert_eq!(get(&s, &admin, &format!("/brains/{b}/to-sort?days=365")).await["total"], 0);
}

#[tokio::test]
async fn notes_are_pinned_and_unpinned_over_http() {
    let s = server().await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agence").await;
    s.put(&admin, &b, "Kept/allergies.md", "# Allergies\n\nzanzibar\n").await;
    s.put(&admin, &b, "other.md", "# Other\n").await;
    let pin = |paths: Value, pinned: bool| json!({"paths": paths, "pinned": pinned});

    let (status, v) =
        post(&s, &admin, &format!("/brains/{b}/pin"), pin(json!(["Kept/allergies.md"]), true)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["files"][0]["path"], "Kept/allergies.md");
    assert!(text(&s, &admin, &b, "Kept/allergies.md")
        .await
        .starts_with("---\npinned: true\n---\n# Allergies"));
    let tree = get(&s, &admin, &format!("/brains/{b}/tree")).await;
    let entry =
        |path: &str| tree["entries"].as_array().unwrap().iter().find(|e| e["path"] == path).unwrap().clone();
    assert_eq!(entry("Kept/allergies.md")["pinned"], true);
    assert!(entry("other.md").get("pinned").is_none());
    assert_eq!(hits(&s, &admin, &b, "q=zanzibar").await, ["Kept/allergies.md"]);

    // Archiving and replacing are refused while the note is pinned.
    let (status, v) = post(
        &s,
        &admin,
        &format!("/brains/{b}/archive"),
        json!({"paths": ["Kept/allergies.md"], "archived": true}),
    )
    .await;
    assert_eq!((status, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("error-pinned")), "{v}");
    let (status, v) = post(
        &s,
        &admin,
        &format!("/brains/{b}/supersede"),
        json!({"path": "Kept/allergies.md", "by": "other.md"}),
    )
    .await;
    assert_eq!((status, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("error-pinned")), "{v}");

    // Refusals of the route itself.
    let (status, _) = post(&s, &admin, &format!("/brains/{b}/pin"), pin(json!([]), true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post(&s, &admin, &format!("/brains/{b}/pin"), pin(json!(["nope.md"]), true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (reader, _) = s
        .invite(
            &admin,
            "reader@example.test",
            "guest",
            json!([{"brain_id": b, "path": "Kept", "level": "read"}]),
        )
        .await;
    let (status, v) =
        post(&s, &reader, &format!("/brains/{b}/pin"), pin(json!(["Kept/allergies.md"]), false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");

    // Unpinned: one more entry of the history, and the note can be archived.
    let (status, _) =
        post(&s, &admin, &format!("/brains/{b}/pin"), pin(json!(["Kept/allergies.md"]), false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&s, &admin, &b, "Kept/allergies.md").await, "# Allergies\n\nzanzibar\n");
    let history = get(&s, &admin, &format!("/brains/{b}/history/Kept/allergies.md")).await;
    assert_eq!(history["changes"].as_array().unwrap().len(), 3);
    let (status, _) = post(
        &s,
        &admin,
        &format!("/brains/{b}/archive"),
        json!({"paths": ["Kept/allergies.md"], "archived": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, v) =
        post(&s, &admin, &format!("/brains/{b}/pin"), pin(json!(["Kept/allergies.md"]), true)).await;
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("error-pin-archived")),
        "{v}"
    );
}
