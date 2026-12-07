use crate::common::*;
use reqwest::StatusCode;
use serde_json::json;
use std::time::Instant;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_devices_follow_each_other_in_real_time() {
    let started = Instant::now();
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/brief.md", "v1").await;
    let a = Device::connected(&remote.url, ADMIN).await;
    let b = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&a, &b]).await;

    // Created on A's disk.
    a.write("agency", "Notes/from-a.md", "made on a");
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(b.read("agency", "Notes/from-a.md").as_deref(), Some("made on a"));
    assert_eq!(remote.get(&brain, "Notes/from-a.md").await.as_deref(), Some("made on a"));

    // Edited through B's interface.
    assert_eq!(b.api_put(&brain, "Notes/from-a.md", "edited on b").await, StatusCode::OK);
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(a.read("agency", "Notes/from-a.md").as_deref(), Some("edited on b"));
    // A's own interface shows it too, not only its disk.
    assert_eq!(a.api_get(&brain, "Notes/from-a.md").await.as_deref(), Some("edited on b"));

    // Edited on the server (the web interface, another member).
    remote.put(&brain, "Clients/brief.md", "v2 from the web").await;
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(a.read("agency", "Clients/brief.md").as_deref(), Some("v2 from the web"));
    assert_eq!(b.api_get(&brain, "Clients/brief.md").await.as_deref(), Some("v2 from the web"));

    // Deleted on B's disk, then on A through the interface.
    b.remove("agency", "Notes/from-a.md");
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert!(a.read("agency", "Notes/from-a.md").is_none());
    assert!(remote.get(&brain, "Notes/from-a.md").await.is_none());
    let res = a.http.delete(a.api(&format!("/brains/{brain}/files/Clients/brief.md"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert!(tree.is_empty());

    // A brain created on the server appears on both; deleted, it goes away.
    let second = remote.brain("Second").await;
    remote.put(&second, "hello.md", "hello").await;
    converged(&remote, &second, "second", &[&a, &b]).await;
    assert_eq!(a.get("/brains").await.1["brains"].as_array().unwrap().len(), 2);
    let res = remote.admin.delete(remote.api(&format!("/brains/{second}"))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    eventually("the deleted brain to leave both devices", || async {
        !a.folder().join("second").exists()
            && !b.folder().join("second").exists()
            && a.get("/brains").await.1["brains"].as_array().unwrap().len() == 1
    })
    .await;

    // Nothing above waited for the periodic poll.
    assert!(started.elapsed().as_secs() < 50, "took {:?}", started.elapsed());
    // And both engines are at rest: no change keeps bouncing between them.
    let changes = remote.log(&brain).len();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(remote.log(&brain).len(), changes);
    for device in [&a, &b] {
        assert_eq!(device.state().await["sync"]["status"], "idle");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_edited_on_disk_reach_everyone_and_the_local_index() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Notes/beta.md", "# Beta").await;
    let a = Device::connected(&remote.url, ADMIN).await;
    let b = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&a, &b]).await;

    // Written straight into the folder, as Obsidian or any editor would.
    a.write("agency", "Notes/alpha.md", "# Alpha\n\nA quokka appears. See [[beta]].\n");
    a.write("agency", "Attachments/pixel.png", [0x89u8, 0x50, 0x4e, 0x47, 0, 255, 1, 2]);
    // Editor leftovers and per-device layout stay on this machine; the rest
    // of the Obsidian configuration syncs like any file.
    a.write("agency", ".obsidian/workspace.json", "{\"layout\": 1}");
    a.write("agency", ".obsidian/app.json", "{\"theme\": \"dark\"}");
    a.write("agency", "Notes/.alpha.md.swp", "swap");
    a.write("agency", ".DS_Store", "finder");
    a.write("agency", "Notes/~$alpha.docx", "lock");

    let server = eventually_tree(
        &remote,
        &brain,
        &[".obsidian/app.json", "Attachments/pixel.png", "Notes/alpha.md", "Notes/beta.md"],
    )
    .await;
    eventually("device b to receive the files", || async { b.tree("agency") == server }).await;
    assert_eq!(
        std::fs::read(b.file("agency", "Attachments/pixel.png")).unwrap(),
        [0x89u8, 0x50, 0x4e, 0x47, 0, 255, 1, 2]
    );
    // Recorded on the server as coming from sync, by the right user.
    let history = remote.svc.store.path_history(&brain, "Notes/alpha.md", 1).unwrap();
    assert_eq!((history[0].via.as_str(), history[0].author_name.as_str()), ("sync", "Admin"));

    // Search and backlinks of both local instances know about it.
    for device in [&a, &b] {
        eventually("the local index to catch up", || async {
            let (_, found) = device.get(&format!("/brains/{brain}/search?q=quokka")).await;
            found["hits"][0]["path"] == "Notes/alpha.md"
        })
        .await;
        // Limited to a folder, on a replica as on the server.
        let (_, found) = device.get(&format!("/brains/{brain}/search?q=quokka&folder=Notes")).await;
        assert_eq!(found["hits"][0]["path"], "Notes/alpha.md");
        let (_, found) = device.get(&format!("/brains/{brain}/search?q=quokka&folder=Attachments")).await;
        assert_eq!(found["hits"], json!([]));
        let (_, links) = device.get(&format!("/brains/{brain}/links/Notes/beta.md")).await;
        assert_eq!(links["incoming"], json!(["Notes/alpha.md"]));
        let (_, graph) = device.get(&format!("/brains/{brain}/graph")).await;
        assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
    }

    // An edit and a delete on disk follow the same path.
    b.write("agency", "Notes/alpha.md", "# Alpha\n\nNow about a wombat.\n");
    b.remove("agency", "Attachments/pixel.png");
    eventually_tree(&remote, &brain, &[".obsidian/app.json", "Notes/alpha.md", "Notes/beta.md"]).await;
    eventually("device a to follow", || async {
        a.read("agency", "Notes/alpha.md").is_some_and(|t| t.contains("wombat"))
            && !a.file("agency", "Attachments").exists()
    })
    .await;
    eventually("search on a to follow", || async {
        let (_, found) = a.get(&format!("/brains/{brain}/search?q=wombat")).await;
        let (_, gone) = a.get(&format!("/brains/{brain}/search?q=quokka")).await;
        found["hits"][0]["path"] == "Notes/alpha.md" && gone["hits"] == json!([])
    })
    .await;
    let (_, links) = a.get(&format!("/brains/{brain}/links/Notes/beta.md")).await;
    assert_eq!(links["incoming"], json!([]));
    // The leftovers never left device a.
    assert!(a.file("agency", ".DS_Store").exists() && !b.file("agency", ".DS_Store").exists());
    assert!(!b.file("agency", ".obsidian/workspace.json").exists());
}

/// Waits until the server holds exactly `paths`, and returns its tree.
async fn eventually_tree(
    remote: &Remote,
    brain: &str,
    paths: &[&str],
) -> std::collections::BTreeMap<String, String> {
    eventually("the server to hold the expected files", || async {
        remote.tree(brain).keys().map(String::as_str).eq(paths.iter().copied())
    })
    .await;
    remote.tree(brain)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_history_says_who_changed_what_on_the_server() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    let ada_id = remote
        .user("ada@example.test", "member", json!([{"brain_id": brain, "path": "", "level": "editor"}]))
        .await;
    remote.put(&brain, "Notes/plan.md", "v1 by the admin").await;
    let a = Device::connected(&remote.url, ADMIN).await;
    let b = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    let history = |device: &Device, path: &str| {
        let url = device.api(&format!("/brains/{brain}/history/{path}"));
        let http = device.http.clone();
        async move {
            let v: serde_json::Value = http.get(url).send().await.unwrap().json().await.unwrap();
            v["changes"].as_array().cloned().unwrap_or_default()
        }
    };
    // What came with the first sync is attributed to who wrote it last.
    let first = history(&b, "Notes/plan.md").await;
    assert_eq!((first.len(), &first[0]["author_name"]), (1, &json!("Admin")));

    // Ada edits the note through an AI client connected to the server.
    let ada = memex_core::Principal {
        user_id: ada_id,
        user_name: "ada".into(),
        role: memex_core::Role::Member,
        via: memex_core::Via::Mcp,
        client: Some("Claude".into()),
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    };
    let (svc, id) = (remote.svc.clone(), brain.clone());
    let written = tokio::task::spawn_blocking(move || {
        svc.write(&ada, &id, "Notes/plan.md", b"v2 by ada".to_vec(), memex_service::WriteMode::Overwrite)
    });
    written.await.unwrap().unwrap();
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    let server_at = remote.svc.store.path_history(&brain, "Notes/plan.md", 1).unwrap()[0].at;
    for device in [&a, &b] {
        eventually("the local history to name ada", || async {
            history(device, "Notes/plan.md").await.first().is_some_and(|c| c["author_name"] == "ada")
        })
        .await;
        let changes = history(device, "Notes/plan.md").await;
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!((&changes[0]["via"], &changes[0]["client"]), (&json!("mcp"), &json!("Claude")));
        assert_eq!(changes[0]["at"], server_at);
        // The tree's "last changed by" follows.
        let (_, tree) = device.get(&format!("/brains/{brain}/tree")).await;
        let entry =
            tree["entries"].as_array().unwrap().iter().find(|e| e["path"] == "Notes/plan.md").unwrap();
        assert_eq!(entry["updated_by"], "ada");
    }

    // An edit made here is recorded once, as the local user's, and does not
    // come back from the server as somebody's sync.
    assert_eq!(a.api_put(&brain, "Notes/plan.md", "v3 on device a").await, StatusCode::OK);
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let on_a = history(&a, "Notes/plan.md").await;
    assert_eq!(on_a.len(), 3, "{on_a:?}");
    assert_eq!((&on_a[0]["author_name"], &on_a[0]["via"]), (&json!("Admin"), &json!("web")));
    // The other device sees it as the server recorded it.
    eventually("device b to record the edit", || async { history(&b, "Notes/plan.md").await.len() == 3 })
        .await;
    let on_b = history(&b, "Notes/plan.md").await;
    assert_eq!((&on_b[0]["author_name"], &on_b[0]["via"]), (&json!("Admin"), &json!("sync")));

    // A rename made on the server shows as a move in the local history.
    let res = remote
        .admin
        .post(remote.api(&format!("/brains/{brain}/move")))
        .json(&json!({"from": "Notes/plan.md", "to": "Notes/roadmap.md"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    eventually("the move to be recorded locally", || async {
        history(&b, "Notes/roadmap.md").await.first().is_some_and(|c| c["moved_from"] == "Notes/plan.md")
    })
    .await;
    let moved = history(&b, "Notes/roadmap.md").await;
    assert_eq!((&moved[0]["author_name"], &moved[0]["via"]), (&json!("Admin"), &json!("web")));

    // Files that never sync are not content for the local instance either.
    b.write("agency", ".DS_Store", "finder");
    b.write("agency", "Notes/.roadmap.md.swp", "swap");
    b.write("agency", ".obsidian/workspace.json", "{}");
    b.write("agency", "Notes/real.md", "a real note");
    eventually("the real note to be indexed", || async {
        b.api_get(&brain, "Notes/real.md").await.is_some()
    })
    .await;
    let (_, tree) = b.get(&format!("/brains/{brain}/tree")).await;
    let listed: Vec<&str> =
        tree["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect();
    assert_eq!(listed, [".obsidian", "Notes", "Notes/real.md", "Notes/roadmap.md"]);
    let (_, changes) = b.get(&format!("/brains/{brain}/changes")).await;
    assert!(changes["changes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| !c["path"].as_str().unwrap().contains(".swp")));
}
