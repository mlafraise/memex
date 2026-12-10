//! Importing existing notes over HTTP: a folder sent file by file, an
//! archive, who may, and what the report says.

use super::*;
use crate::Integrations;
use memex_service::ImportLimits;
use std::io::Write;

async fn code_of(res: reqwest::Response) -> String {
    let v: Value = res.json().await.unwrap();
    v["error"]["code"].as_str().unwrap_or_default().to_string()
}

fn bare() -> Client {
    Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in entries {
        writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// What the web app does with a chosen folder.
async fn import_files(
    s: &Server,
    c: &Client,
    mut body: Value,
    files: &[(&str, &str)],
) -> Result<Value, reqwest::Response> {
    body["files"] = files.iter().map(|(path, text)| json!({"path": path, "size": text.len()})).collect();
    let res = c.post(s.api("/imports")).json(&body).send().await.unwrap();
    if !res.status().is_success() {
        return Err(res);
    }
    let begun: Value = res.json().await.unwrap();
    let id = begun["import"]["id"].as_str().unwrap();
    for index in begun["import"]["upload"].as_array().unwrap() {
        let index = index.as_u64().unwrap() as usize;
        let res = c
            .put(s.api(&format!("/imports/{id}/files/{index}")))
            .body(files[index].1.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    }
    let res = c.post(s.api(&format!("/imports/{id}/finish"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    Ok(res.json().await.unwrap())
}

#[tokio::test]
async fn a_folder_is_imported_file_by_file() {
    let s = server().await;
    let admin = s.admin().await;
    let files = [
        ("Home.md", "# Home\n[[What?]]\n"),
        ("What?.md", "zqimported\n"),
        (".obsidian/app.json", "{}"),
        ("img/pic.png", "png"),
    ];
    let done = import_files(&s, &admin, json!({"name": "My vault", "hidden": 3}), &files).await.unwrap();
    let import = &done["import"];
    assert_eq!(import["state"], "done");
    assert_eq!((import["total"].as_u64(), import["done"].as_u64()), (Some(3), Some(3)));
    assert_eq!(import["brain"]["name"], "My vault");
    let brain = import["brain"]["slug"].as_str().unwrap();
    assert_eq!(tree_paths(&s, &admin, brain).await, ["Home.md", "What-.md", "img", "img/pic.png"]);

    // The report, as the interface reads it.
    let report = &import["report"];
    assert_eq!(
        (report["imported"].as_u64(), report["skipped"].as_u64(), report["renamed"].as_u64()),
        (Some(3), Some(4), Some(1))
    );
    assert_eq!(report["skipped_reasons"], json!({"hidden": 4}));
    assert_eq!(report["renamed_files"], json!([{"from": "What?.md", "to": "What-.md"}]));
    assert_eq!(report["skipped_files"], json!([]));
    assert_eq!((report["links_rewritten"].as_u64(), report["links_left"].as_u64()), (Some(1), Some(0)));
    assert_eq!((report["history_entries"].as_u64(), report["folder"].as_str()), (Some(1), Some("")));
    assert_eq!((report["notion"].as_bool(), report["truncated"].as_bool()), (Some(false), Some(false)));
    let home = admin.get(s.api(&format!("/brains/{brain}/files/Home.md"))).send().await.unwrap();
    assert_eq!(home.text().await.unwrap(), "# Home\n[[What-]]\n");

    // In the history under the name of who imported, and searchable.
    let h: Value = admin
        .get(s.api(&format!("/brains/{brain}/history/What-.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(h["changes"].as_array().unwrap().len(), 1);
    assert_eq!(
        (h["changes"][0]["author_name"].as_str(), h["changes"][0]["via"].as_str()),
        (Some("Admin"), Some("web"))
    );
    let hits: Value = admin
        .get(s.api(&format!("/brains/{brain}/search?q=zqimported")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hits["hits"][0]["path"], "What-.md");
    let audit: Value = admin.get(s.api("/admin/audit")).send().await.unwrap().json().await.unwrap();
    assert!(audit["entries"].as_array().unwrap().iter().any(|e| e["action"] == "brain.imported"));

    // The status stays readable; the import is over.
    let id = import["id"].as_str().unwrap();
    let again: Value =
        admin.get(s.api(&format!("/imports/{id}"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(again["import"]["report"], *report);
    let late = admin.put(s.api(&format!("/imports/{id}/files/0"))).body("x").send().await.unwrap();
    assert_eq!((late.status(), code_of(late).await.as_str()), (StatusCode::CONFLICT, "error-import-closed"));
    assert_eq!(admin.delete(s.api(&format!("/imports/{id}"))).send().await.unwrap().status(), 204);
    assert_eq!(admin.get(s.api(&format!("/imports/{id}"))).send().await.unwrap().status(), 404);

    // Into a folder of a brain, without replacing anything.
    s.put(&admin, brain, "Inbox/Again/Home.md", "mine").await;
    let body = json!({"name": "Again", "brain": brain, "folder": "Inbox"});
    let done = import_files(&s, &admin, body, &files[..2]).await.unwrap();
    assert_eq!(done["import"]["report"]["folder"], "Inbox/Again");
    assert_eq!(done["import"]["report"]["skipped_files"], json!([{"path": "Home.md", "reason": "exists"}]));
    let kept = admin.get(s.api(&format!("/brains/{brain}/files/Inbox/Again/Home.md"))).send().await.unwrap();
    assert_eq!(kept.text().await.unwrap(), "mine");
}

#[tokio::test]
async fn an_archive_is_sent_whole_and_read_on_the_server() {
    let s = server().await;
    let admin = s.admin().await;
    let (server, signed_in) = (&s, &admin);
    let begin = move |body: Value| async move {
        let (s, admin) = (server, signed_in);
        let res = admin.post(s.api("/imports")).json(&body).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = res.json().await.unwrap();
        v["import"]["id"].as_str().unwrap().to_string()
    };
    let send = move |id: String, bytes: Vec<u8>| async move {
        let (s, admin) = (server, signed_in);
        admin.post(s.api(&format!("/imports/{id}/zip"))).body(bytes).send().await.unwrap()
    };
    let brains = move || async move {
        let (s, admin) = (server, signed_in);
        let v: Value = admin.get(s.api("/brains")).send().await.unwrap().json().await.unwrap();
        v["brains"].as_array().unwrap().len()
    };

    let archive = zip_of(&[
        ("Vault/Home.md", b"home"),
        ("Vault/sub/Note: 1.md", b"one"),
        ("Vault/.git/HEAD", b"ref"),
        ("../zqoutside.md", b"zqoutside"),
        ("/zqoutside.md", b"zqoutside"),
    ]);
    let id = begin(json!({"name": "Export"})).await;
    // Nothing exists before the archive was read and accepted.
    assert_eq!(brains().await, 0);
    let res = send(id.clone(), archive.clone()).await;
    assert_eq!(res.status(), StatusCode::OK, "{}", res.text().await.unwrap());
    let done: Value = res.json().await.unwrap();
    let import = &done["import"];
    assert_eq!((import["state"].as_str(), import["brain"]["name"].as_str()), (Some("done"), Some("Export")));
    let brain = import["brain"]["slug"].as_str().unwrap().to_string();
    assert_eq!(tree_paths(&s, &admin, &brain).await, ["Home.md", "sub", "sub/Note- 1.md"]);
    assert_eq!(import["report"]["skipped_reasons"], json!({"hidden": 1, "unsafe-path": 2}));
    assert_eq!(
        import["report"]["skipped_files"],
        json!([{"path": "../zqoutside.md", "reason": "unsafe-path"}, {"path": "/zqoutside.md", "reason": "unsafe-path"}])
    );
    // The uploaded archive is gone, and nothing was written beside the brain.
    let left: Vec<_> = std::fs::read_dir(s._dir.path().join("imports")).unwrap().collect();
    assert!(left.is_empty());
    assert!(
        !s._dir.path().join("zqoutside.md").exists() && !s._dir.path().join("brains/zqoutside.md").exists()
    );
    // Once.
    let res = send(id, archive.clone()).await;
    assert_eq!((res.status(), code_of(res).await.as_str()), (StatusCode::CONFLICT, "error-import-closed"));

    // What is not an archive, and what unpacks to far too much.
    let id = begin(json!({"name": "Junk"})).await;
    let res = send(id.clone(), b"not a zip".to_vec()).await;
    assert_eq!((res.status(), code_of(res).await.as_str()), (StatusCode::BAD_REQUEST, "error-import-zip"));
    let failed: Value =
        admin.get(s.api(&format!("/imports/{id}"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (failed["import"]["state"].as_str(), failed["import"]["error"]["code"].as_str()),
        (Some("failed"), Some("error-import-zip"))
    );
    s.state.svc.set_import_limits(ImportLimits { zip_ratio_floor: 1024 * 1024, ..Default::default() });
    let zeros = vec![0u8; 4 * 1024 * 1024];
    let bomb = zip_of(&[("zeros.md", zeros.as_slice())]);
    let res = send(begin(json!({"name": "Bomb"})).await, bomb.clone()).await;
    assert_eq!(
        (res.status(), code_of(res).await.as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "error-import-zip-bomb")
    );
    // An archive over the size limit stops being received.
    s.state.svc.set_import_limits(ImportLimits { max_bytes: 1024, ..Default::default() });
    let res = send(begin(json!({"name": "Big"})).await, bomb).await;
    assert_eq!(
        (res.status(), code_of(res).await.as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "error-import-too-large")
    );
    assert!(std::fs::read_dir(s._dir.path().join("imports")).unwrap().next().is_none());
    assert_eq!(brains().await, 1);

    // Too many files in a list, over HTTP as in the service.
    s.state.svc.set_import_limits(ImportLimits { max_files: 1, ..Default::default() });
    let res =
        import_files(&s, &admin, json!({"name": "Many"}), &[("a.md", "a"), ("b.md", "b")]).await.unwrap_err();
    assert_eq!(
        (res.status(), code_of(res).await.as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "error-import-too-many")
    );
}

#[tokio::test]
async fn importing_takes_the_rights_of_any_other_write() {
    let options = ApiOptions {
        integrations: Integrations { api_keys: true, ..Default::default() },
        ..Default::default()
    };
    let s = server_with(options).await;
    let admin = s.admin().await;
    let b = s.brain(&admin, "Agency").await;
    let files = [("a.md", "a")];
    let begin = json!({"name": "Vault", "files": [{"path": "a.md", "size": 1}]});

    // Nobody: refused.
    let res = bare().post(s.api("/imports")).json(&begin).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(bare().get(s.api("/imports/x")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // A session used from another site: refused like any other write.
    let res = admin
        .post(s.api("/imports"))
        .header("origin", "https://elsewhere.example")
        .json(&begin)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = admin.post(s.api("/imports")).header("origin", &s.url).json(&begin).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mine: Value = res.json().await.unwrap();
    let mine = mine["import"]["id"].as_str().unwrap().to_string();

    // A guest reading one folder and editing another.
    let grants = json!([{"brain_id": b, "path": "Read", "level": "read"}, {"brain_id": b, "path": "Team", "level": "editor"}]);
    let (guest, _) = s.invite(&admin, "guest@example.test", "guest", grants).await;
    let res = import_files(&s, &guest, json!({"name": "Vault"}), &files).await.unwrap_err();
    assert_eq!(
        (res.status(), code_of(res).await.as_str()),
        (StatusCode::FORBIDDEN, "error-brain-creation-disabled")
    );
    for (folder, status) in
        [("Read", StatusCode::FORBIDDEN), ("", StatusCode::NOT_FOUND), ("Secret", StatusCode::NOT_FOUND)]
    {
        let body = json!({"name": "Vault", "brain": b, "folder": folder});
        let res = import_files(&s, &guest, body, &files).await.unwrap_err();
        assert_eq!(res.status(), status, "{folder}");
    }
    let done = import_files(&s, &guest, json!({"name": "Vault", "brain": b, "folder": "Team"}), &files)
        .await
        .unwrap();
    assert_eq!(done["import"]["report"]["imported"], 1);
    let h: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Team/Vault/a.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(h["changes"][0]["author_name"], "guest");
    // Someone else's import does not exist.
    for res in [
        guest.get(s.api(&format!("/imports/{mine}"))).send().await.unwrap(),
        guest.put(s.api(&format!("/imports/{mine}/files/0"))).body("x").send().await.unwrap(),
        guest.post(s.api(&format!("/imports/{mine}/zip"))).body("x").send().await.unwrap(),
        guest.post(s.api(&format!("/imports/{mine}/finish"))).send().await.unwrap(),
        guest.delete(s.api(&format!("/imports/{mine}"))).send().await.unwrap(),
    ] {
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    // An API key: with the scope to write, inside its grant, and never a
    // new brain.
    let key = |name: &'static str, scope: &'static str| {
        let (s, admin, b) = (&s, &admin, &b);
        async move {
            let body = json!({"name": name, "scopes": [scope], "grants": [{"brain_id": b, "path": "Clients", "level": "editor"}]});
            let v: Value =
                admin.post(s.api("/api-keys")).json(&body).send().await.unwrap().json().await.unwrap();
            let c = Client::builder()
                .default_headers(
                    [(
                        reqwest::header::AUTHORIZATION,
                        format!("Bearer {}", v["key"].as_str().unwrap()).parse().unwrap(),
                    )]
                    .into_iter()
                    .collect(),
                )
                .build()
                .unwrap();
            c
        }
    };
    let writer = key("Importer", "notes:write").await;
    let reader = key("Reader", "notes:read").await;
    let into = |folder: &str| json!({"name": "Vault", "brain": b, "folder": folder});
    let done = import_files(&s, &writer, into("Clients"), &files).await.unwrap();
    assert_eq!(done["import"]["report"]["imported"], 1);
    let h: Value = admin
        .get(s.api(&format!("/brains/{b}/history/Clients/Vault/a.md")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (h["changes"][0]["via"].as_str(), h["changes"][0]["client"].as_str()),
        (Some("api"), Some("Importer"))
    );
    assert_eq!(
        import_files(&s, &writer, into("Team"), &files).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        import_files(&s, &reader, into("Clients"), &files).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    let res = import_files(&s, &writer, json!({"name": "Vault"}), &files).await.unwrap_err();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}
