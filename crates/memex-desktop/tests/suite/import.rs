//! Importing a folder of the computer: into the Local space and into a
//! server space, read from the disk by the core.

use crate::common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::path::Path;

/// A folder of notes as someone may have it: an Obsidian vault with its
/// settings, a name no brain accepts, a link to it.
fn vault(root: &Path) -> std::path::PathBuf {
    let dir = root.join("My vault");
    for (path, text) in [
        ("Home.md", "# Home\n\nSee [[Why?]].\n"),
        ("Ideas/Why?.md", "because zqdesktopimport\n"),
        ("Ideas/pic.png", "png"),
        (".obsidian/app.json", "{}"),
        (".git/HEAD", "ref"),
    ] {
        let full = dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    dir
}

/// Starts an import and waits for its end.
async fn import(device: &Device, body: Value) -> Value {
    let (status, begun) = device.post("/desktop/import", body).await;
    assert_eq!(status, StatusCode::OK, "{begun}");
    let id = begun["import"]["id"].as_str().unwrap().to_string();
    let mut last = Value::Null;
    for _ in 0..600 {
        let (status, answer) = device.get(&format!("/imports/{id}")).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        last = answer["import"].clone();
        if last["state"] == "done" || last["state"] == "failed" {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the import did not end: {last}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_is_imported_into_the_local_space() {
    let device = Device::start().await;
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local", "name": "Ada"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let outside = scratch();
    let source = vault(outside.path());
    let before = disk_tree(&source);

    let done = import(&device, json!({"path": source})).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!((&done["brain"]["name"], &done["brain"]["slug"]), (&json!("My vault"), &json!("my-vault")));
    let report = &done["report"];
    assert_eq!((&report["imported"], &report["renamed"]), (&json!(3), &json!(1)), "{report}");
    assert_eq!(report["skipped_reasons"], json!({"hidden": 2}));
    assert_eq!(report["renamed_files"], json!([{"from": "Ideas/Why?.md", "to": "Ideas/Why-.md"}]));
    // A copy, in the folder of the brain; the original is as it was.
    assert_eq!(device.read("my-vault", "Home.md").as_deref(), Some("# Home\n\nSee [[Why-]].\n"));
    assert_eq!(device.read("my-vault", "Ideas/Why-.md").as_deref(), Some("because zqdesktopimport\n"));
    assert!(!device.file("my-vault", ".obsidian").exists() && !device.file("my-vault", ".git").exists());
    assert_eq!(disk_tree(&source), before);
    let (_, found) = device.get("/brains/my-vault/search?q=zqdesktopimport").await;
    assert_eq!(found["hits"][0]["path"], "Ideas/Why-.md", "{found}");
    let (_, history) = device.get("/brains/my-vault/history/Home.md").await;
    assert_eq!(history["changes"][0]["author_name"], "Ada", "{history}");

    // Again, into a folder of that brain; an archive is read the same way.
    let again = import(&device, json!({"path": source, "brain": "my-vault", "folder": "Ideas"})).await;
    assert_eq!((&again["state"], &again["report"]["folder"]), (&json!("done"), &json!("Ideas/My vault")));
    assert_eq!(
        device.read("my-vault", "Ideas/My vault/Ideas/Why-.md").as_deref(),
        Some("because zqdesktopimport\n")
    );

    // What cannot be imported is said before anything is created.
    let refused = |body: Value| async {
        let (status, answer) = device.post("/desktop/import", body).await;
        (status, answer["error"]["code"].as_str().unwrap_or_default().to_string())
    };
    let empty = outside.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert_eq!(refused(json!({"path": empty})).await, (StatusCode::BAD_REQUEST, "error-import-empty".into()));
    assert_eq!(
        refused(json!({"path": outside.path().join("nope")})).await,
        (StatusCode::BAD_REQUEST, "error-import-source".into())
    );
    assert_eq!(
        refused(json!({"path": "My vault"})).await,
        (StatusCode::BAD_REQUEST, "error-import-source".into())
    );
    assert_eq!(refused(json!({"path": source, "brain": "nope"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(refused(json!({"path": source, "space": "nope"})).await.1, "error-space-gone");
    // The notes folder itself is not a source: the import fails, with its reason.
    let failed = import(&device, json!({"path": device.folder(), "brain": "my-vault"})).await;
    assert_eq!(
        (&failed["state"], &failed["error"]["code"]),
        (&json!("failed"), &json!("error-import-source"))
    );
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"].as_array().map(Vec::len), Some(1), "{brains}");

    // The page cannot go around the core: only the progress is read there.
    let (status, _) =
        device.post("/imports", json!({"name": "x", "files": [{"path": "a.md", "size": 1}]})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_imported_into_a_server_space_reaches_the_server() {
    let remote = Remote::start().await;
    let existing = remote.brain("Agency").await;
    let device = Device::connected(&remote.url, ADMIN).await;
    eventually("the brain of the server is on the device", || async {
        device.folder().join("agency").is_dir()
    })
    .await;
    let outside = scratch();
    let source = vault(outside.path());

    // A new brain is created on the server, then filled here.
    let done = import(&device, json!({"path": source})).await;
    assert_eq!(done["state"], "done", "{done}");
    let slug = done["brain"]["slug"].as_str().unwrap().to_string();
    let id = done["brain"]["id"].as_str().unwrap().to_string();
    assert_eq!(done["report"]["imported"], 3);
    assert_eq!(device.read(&slug, "Ideas/Why-.md").as_deref(), Some("because zqdesktopimport\n"));
    eventually("the import is on the server", || async {
        remote.get(&id, "Ideas/Why-.md").await.as_deref() == Some("because zqdesktopimport\n")
            && remote.get(&id, "Home.md").await.as_deref() == Some("# Home\n\nSee [[Why-]].\n")
    })
    .await;
    assert!(remote.get(&id, ".obsidian/app.json").await.is_none());

    // Into a brain that was already there.
    let done = import(&device, json!({"path": source, "brain": existing})).await;
    assert_eq!((&done["state"], &done["report"]["folder"]), (&json!("done"), &json!("My vault")), "{done}");
    eventually("the folder is on the server", || async {
        remote.get(&existing, "My vault/Home.md").await.is_some()
            && remote.get(&existing, "My vault/Ideas/pic.png").await.as_deref() == Some("png")
    })
    .await;
}
