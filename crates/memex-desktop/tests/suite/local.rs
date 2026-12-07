//! The Local space: no server and no account, and how its brains go to a
//! server space when the user asks.

use crate::common::*;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

async fn local_device() -> Device {
    let device = Device::start().await;
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local", "name": "Ada"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    device
}

async fn new_brain(device: &Device, name: &str) -> Value {
    let (status, body) = device.post("/brains", json!({"name": name})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["brain"].clone()
}

async fn send(device: &Device, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let res = device.http.request(method, device.api(path)).json(&body).send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

fn quarantined(device: &Device) -> Vec<String> {
    std::fs::read_dir(device.folder().join(".memex-orphaned"))
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

/// Choosing Local needs nothing and nobody: brains are created, edited,
/// renamed and deleted on the device, and everything is there again after
/// a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_works_without_a_server() {
    let mut device = Device::start().await;
    let (status, state) =
        device.post("/desktop/connect", json!({"mode": "local", "name": " Ada ", "locale": "fr"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(
        (&state["mode"], &state["connected"], &state["server_url"]),
        (&json!("local"), &json!(false), &json!(null))
    );
    assert_eq!(state["user"], json!({"name": "Ada", "email": ""}));
    assert_eq!(state["language"], "fr");
    assert_eq!(state["sync"]["brains"], json!([]));
    let (_, status_answer) = device.get("/status").await;
    assert_eq!((&status_answer["local"], &status_answer["connected"]), (&json!(true), &json!(false)));

    // The identity of this device: someone who may create brains and
    // administers nothing.
    let (status, me) = device.get("/me").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&me["user"]["name"], &me["user"]["role"]), (&json!("Ada"), &json!("member")));
    assert_eq!(me["can_create_brain"], true);

    let brain = new_brain(&device, "Journal").await;
    assert_eq!(brain["slug"], "journal");
    assert!(device.folder().join("journal").is_dir());
    assert_eq!(device.api_put("journal", "day/one.md", "# One\n").await, StatusCode::OK);
    assert_eq!(device.read("journal", "day/one.md").as_deref(), Some("# One\n"));
    let (status, found) = device.get("/brains/journal/search?q=One").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["hits"].as_array().map(Vec::len), Some(1), "{found}");
    let (status, history) = device.get("/brains/journal/history/day/one.md").await;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(history["changes"][0]["author_name"], "Ada", "{history}");

    // Renaming, the profile and the usage are answered here.
    let (status, renamed) = send(&device, Method::PATCH, "/brains/journal", json!({"name": "Diary"})).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!((&renamed["brain"]["name"], &renamed["brain"]["slug"]), (&json!("Diary"), &json!("journal")));
    let (status, profile) =
        send(&device, Method::PATCH, "/me", json!({"name": "Ada L.", "locale": "en"})).await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["user"]["name"], "Ada L.");
    let state = device.state().await;
    assert_eq!((&state["user"]["name"], &state["language"]), (&json!("Ada L."), &json!("en")));
    assert_eq!(send(&device, Method::PATCH, "/me", json!({"name": " "})).await.0, StatusCode::BAD_REQUEST);
    let (status, usage) = device.get("/me/usage").await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!((&usage["usage"]["brains"], &usage["usage"]["max_brains"]), (&json!(1), &json!(0)));

    // Everything survives a restart, with nothing to sign in to.
    device.stop().await;
    device.boot().await;
    let state = device.state().await;
    assert_eq!((&state["mode"], &state["user"]["name"]), (&json!("local"), &json!("Ada L.")));
    assert_eq!(device.api_get("journal", "day/one.md").await.as_deref(), Some("# One\n"));
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"][0]["name"], "Diary", "{brains}");
    // Asking for Local again changes nothing.
    let (status, again) = device.post("/desktop/connect", json!({"mode": "local", "name": "Other"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["user"]["name"], "Ada L.");

    // A deleted brain leaves the app; its folder is kept aside, whole.
    let scratch = new_brain(&device, "Scratch").await;
    assert_eq!(device.api_put("scratch", "keep.md", "only copy").await, StatusCode::OK);
    let (status, _) =
        send(&device, Method::DELETE, &format!("/brains/{}", scratch["id"].as_str().unwrap()), json!({}))
            .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!device.folder().join("scratch").exists());
    let kept = quarantined(&device);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].starts_with("scratch-"));
    let aside = device.folder().join(".memex-orphaned").join(&kept[0]).join("keep.md");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), "only copy");
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"].as_array().map(Vec::len), Some(1));
    device.stop().await;
}

/// Soft forgetting is the same on a device without a server: archiving a
/// note or a passage, "superseded by" and the notes to sort are answered
/// here, and the state is in the file on the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_searches_a_folder() {
    let device = local_device().await;
    new_brain(&device, "Notes").await;
    for i in 0..30 {
        let path = format!("Archive/{i:02}.md");
        assert_eq!(device.api_put("notes", &path, "# Quokka\n\nquokka quokka\n").await, StatusCode::OK);
    }
    let text = "# Call\n\nA long call about invoices and holidays, and one quokka.\n";
    assert_eq!(device.api_put("notes", "Clients/Martin/call.md", text).await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "Clients/Martinez/call.md", "quokka").await, StatusCode::OK);
    let hits = |found: &Value| -> Vec<String> {
        found["hits"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap().to_string()).collect()
    };

    // The default answer of the whole brain does not reach the note.
    let (_, found) = device.get("/brains/notes/search?q=quokka").await;
    assert_eq!(found["hits"].as_array().unwrap().len(), 20);
    assert!(!hits(&found).contains(&"Clients/Martin/call.md".to_string()), "{found}");
    let (status, found) = device.get("/brains/notes/search?q=quokka&folder=Clients/Martin").await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(hits(&found), ["Clients/Martin/call.md"]);
    let (_, found) = device.get("/brains/notes/search?q=quokka&folder=Nowhere").await;
    assert_eq!(found["hits"], json!([]));
    // A note written on disk, outside the app, is found in its folder too.
    device.write("notes", "Clients/Martin/Sub/disk.md", "# Disk\n\nquokka\n");
    eventually("the note written on disk to be indexed", || async {
        let (_, found) = device.get("/brains/notes/search?q=quokka&folder=Clients/Martin/Sub").await;
        hits(&found) == ["Clients/Martin/Sub/disk.md"]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_archives_like_a_server() {
    let device = local_device().await;
    new_brain(&device, "Notes").await;
    assert_eq!(device.api_put("notes", "old.md", "# Old\n\nquokka\n").await, StatusCode::OK);
    assert_eq!(
        device.api_put("notes", "new.md", "# New\n\nquokka\n\n## Past\n\nwombat\n").await,
        StatusCode::OK
    );
    let hits = |found: &Value| -> Vec<String> {
        let mut paths: Vec<String> = found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        paths
    };

    let (status, body) =
        device.post("/brains/notes/archive", json!({"paths": ["old.md"], "archived": true})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        device.read("notes", "old.md").as_deref(),
        Some("---\narchived: true\n---\n# Old\n\nquokka\n")
    );
    let (_, found) = device.get("/brains/notes/search?q=quokka").await;
    assert_eq!(hits(&found), ["new.md"]);
    let (_, found) = device.get("/brains/notes/search?q=quokka&include_archived=true").await;
    assert_eq!(hits(&found), ["new.md", "old.md"]);
    let (_, tree) = device.get("/brains/notes/tree").await;
    let old = tree["entries"].as_array().unwrap().iter().find(|e| e["path"] == "old.md").unwrap();
    assert_eq!(old["archived"], true, "{tree}");
    let (status, body) =
        device.post("/brains/notes/archive", json!({"paths": ["old.md"], "archived": false})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(device.read("notes", "old.md").as_deref(), Some("# Old\n\nquokka\n"));

    let (status, body) =
        device.post("/brains/notes/supersede", json!({"path": "old.md", "by": "new.md"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(device.read("notes", "old.md").unwrap().contains("superseded_by: \"[[new]]\""));
    let (_, found) = device.get("/brains/notes/search?q=quokka").await;
    assert_eq!(hits(&found), ["new.md"]);

    let (status, body) = device
        .post("/brains/notes/archive/passage", json!({"path": "new.md", "archived": true, "section": "Past"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(device.read("notes", "new.md").unwrap().contains("<!-- memex:archived -->\n## Past"));
    let (_, found) = device.get("/brains/notes/search?q=wombat").await;
    assert_eq!(hits(&found), [] as [&str; 0]);
    let (status, body) = device
        .post("/brains/notes/archive/passage", json!({"path": "new.md", "archived": false, "all": true}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(device.read("notes", "new.md").as_deref(), Some("# New\n\nquokka\n\n## Past\n\nwombat\n"));

    let (status, sort) = device.get("/brains/notes/to-sort").await;
    assert_eq!(status, StatusCode::OK, "{sort}");
    assert_eq!((&sort["notes"], &sort["reads_recorded"]), (&json!([]), &json!(true)));
}

/// What only a server does is refused with a reason, never relayed and
/// never half-done; and nothing removes the only copy in one request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_refuses_what_needs_a_server() {
    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    assert_eq!(device.api_put("notes", "a.md", "a").await, StatusCode::OK);
    for (method, path) in [
        (Method::GET, "/users"),
        (Method::POST, "/invitations"),
        (Method::GET, "/admin/settings"),
        (Method::PUT, "/me/notifications"),
        (Method::POST, "/me/password"),
        (Method::DELETE, "/me"),
        (Method::GET, "/brains/notes/grants"),
        (Method::PUT, "/brains/notes/grants"),
        (Method::GET, "/brains/notes/shares"),
    ] {
        let (status, body) = send(&device, method.clone(), path, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {body}");
        assert_eq!(body["error"]["code"], "error-local-mode", "{method} {path}");
    }
    // The AI clients of this device are listed here: there are none, and
    // nothing serves them until AI access is turned on (see `ai.rs`).
    let (status, listed) = device.get("/me/authorizations").await;
    assert_eq!((status, &listed["authorizations"]), (StatusCode::OK, &json!([])));
    for path in ["/mcp", "/.well-known/oauth-protected-resource", "/oauth/register"] {
        let res = device.http.post(format!("{}{path}", device.origin())).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // There is no server to leave, and no request that erases the brains.
    for remove in [false, true] {
        let (status, body) = device.post("/desktop/disconnect", json!({"remove_local_data": remove})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "error-local-mode");
    }
    assert_eq!(device.read("notes", "a.md").as_deref(), Some("a"));
    assert_eq!(device.state().await["mode"], "local");
    // Syncing has nothing to do, and says so by doing nothing.
    assert_eq!(device.post("/desktop/sync", json!({})).await.0, StatusCode::OK);
    device.stop().await;
}

/// Files changed by another program are picked up: while the app runs,
/// and at the next start for what happened while it was closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_mode_follows_edits_made_outside_the_app() {
    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    assert_eq!(device.api_put("notes", "kept.md", "kept").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "gone.md", "gone").await, StatusCode::OK);

    device.write("notes", "from-editor.md", "written in an editor, findable-word");
    device.write("notes", "kept.md", "kept, then edited outside");
    device.write("notes", ".obsidian/workspace.json", "{}");
    device.remove("notes", "gone.md");
    eventually("the edits made on disk are indexed", || async {
        let (_, found) = device.get("/brains/notes/search?q=findable-word").await;
        let listed = device.api_get("notes", "gone.md").await.is_none();
        found["hits"].as_array().map(Vec::len) == Some(1) && listed
    })
    .await;
    assert_eq!(device.api_get("notes", "kept.md").await.as_deref(), Some("kept, then edited outside"));
    let (_, history) = device.get("/brains/notes/history/kept.md").await;
    let versions = history["changes"].as_array().unwrap();
    assert_eq!(versions.len(), 2, "{history}");
    assert_eq!(versions[0]["via"], "external");
    // What never counts as content stays out.
    assert!(device.api_get("notes", ".obsidian/workspace.json").await.is_none());

    // Closed: the folder keeps living.
    device.stop().await;
    device.write("notes", "while-closed.md", "written while the app was closed");
    device.boot().await;
    eventually("what changed while the app was closed is there", || async {
        device.api_get("notes", "while-closed.md").await.is_some()
    })
    .await;
    // The notes folder can be moved, and is still followed afterwards.
    let moved = device.dir.path().join("Elsewhere");
    let (status, state) = device.post("/desktop/settings", json!({"local_folder": moved})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["mode"], "local");
    // The space moves whole, under the name of its folder.
    assert_eq!(state["notes_folder"], moved.display().to_string());
    assert_eq!(state["local_folder"], moved.join("Local").display().to_string());
    assert_eq!(
        std::fs::read_to_string(moved.join("Local/notes/kept.md")).unwrap(),
        "kept, then edited outside"
    );
    std::fs::write(moved.join("Local/notes/after-move.md"), "after the move").unwrap();
    eventually("the moved folder is watched", || async {
        device.api_get("notes", "after-move.md").await.is_some()
    })
    .await;
    device.stop().await;
}

/// Local is a space of its own: it can be added while an account is
/// connected, and neither takes anything from the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_is_added_next_to_an_account_without_touching_its_replicas() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "from the server").await;
    let mut device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let account = device.state().await["spaces"][0].clone();
    let replica = device.space_folder(&account);

    let (status, state) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!((&state["mode"], &state["user"]["name"]), (&json!("local"), &json!("Local")));
    assert_eq!(state["spaces"].as_array().unwrap().len(), 2, "{state}");
    // Local starts with no brain and never takes over the copy of
    // somebody else's.
    let (_, brains) = device.get("/brains").await;
    assert_eq!(brains["brains"], json!([]));
    assert_ne!(device.folder(), replica);
    // The replicas of the account are where they were, still its own.
    assert_eq!(std::fs::read_to_string(replica.join("agency/note.md")).unwrap(), "from the server");
    assert!(quarantined(&device).is_empty());
    assert!(!replica.join(".memex-orphaned").exists());
    assert_eq!(state["spaces"][0]["connected"], true);
    // Asking for Local again shows the same space: there is one at most.
    let (status, again) = device.post("/desktop/connect", json!({"mode": "local", "name": "Other"})).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["spaces"].as_array().unwrap().len(), 2);
    assert_eq!(again["user"]["name"], "Local");

    // The account keeps syncing while the window shows Local.
    remote.put(&brain, "later.md", "while Local is shown").await;
    eventually("the account still syncs", || async { replica.join("agency/later.md").exists() }).await;
    // The server lost nothing either.
    assert_eq!(remote.get(&brain, "note.md").await.as_deref(), Some("from the server"));
    device.stop().await;
}

/// Connecting to a server from Local adds a space and moves nothing. A
/// local brain goes to the server when asked: a new brain the account
/// owns, with every file, checked on the server before the brain leaves
/// the Local space, and then its folder is kept aside, not deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_brain_is_copied_or_moved_to_a_server_when_asked() {
    let remote = Remote::start().await;
    // The account already has a brain with the name of a local one.
    let taken = remote.brain("Notes").await;
    remote.put(&taken, "server.md", "already on the server").await;

    let mut device = local_device().await;
    new_brain(&device, "Notes").await;
    new_brain(&device, "Journal").await;
    assert_eq!(device.api_put("notes", "local.md", "written offline").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "local.md", "written offline, twice").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "deep/er.md", "nested").await, StatusCode::OK);
    assert_eq!(device.api_put("journal", "day.md", "today").await, StatusCode::OK);
    device.write("notes", ".obsidian/workspace.json", "{}");
    let local = device.space("Local").await;
    let local_folder = device.space_folder(&local);

    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!((&state["mode"], &state["connected"]), (&json!("self_hosted"), &json!(true)));
    let server = state["spaces"][1].clone();
    assert_eq!(state["space"], server["id"]);
    converged(&remote, &taken, "notes", &[&device]).await;
    // Nothing was handed over: the server has the brain it had, the
    // local brains are where they were, and Local is still there.
    assert_eq!(remote.svc.store.list_brains().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(local_folder.join("notes/local.md")).unwrap(),
        "written offline, twice"
    );
    assert_eq!(state["spaces"][0]["mode"], "local");
    assert!(device.read("notes", "local.md").is_none());

    // Not yet seen by the app when the move is asked.
    std::fs::write(local_folder.join("journal/just-saved.md"), "saved a moment ago").unwrap();
    // Move one, copy the other.
    let (status, body) = device
        .post(
            "/desktop/moves",
            json!({"brain": "notes", "from": local["id"], "to": server["id"], "mode": "move"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = device
        .post("/desktop/moves", json!({"brain": "journal", "from": local["id"], "to": server["id"]}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (notes, journal) = (moved(&device, "Notes").await, moved(&device, "Journal").await);
    assert_eq!((&notes["stage"], &notes["error"]), (&json!("done"), &json!(null)), "{notes}");
    assert_eq!((&journal["stage"], &journal["remove_source"]), (&json!("done"), &json!(false)), "{journal}");

    // On the server: the brain that was there, and one new brain per
    // brain sent, owned by the account.
    let listed: Value = remote.admin.get(remote.api("/brains")).send().await.unwrap().json().await.unwrap();
    let brains = listed["brains"].as_array().unwrap();
    assert_eq!(brains.len(), 3, "{listed}");
    let by_name = |name: &str, not: &str| {
        brains.iter().find(|b| b["name"] == name && b["id"] != not).cloned().unwrap_or(Value::Null)
    };
    let (new_notes, new_journal) = (by_name("Notes", &taken), by_name("Journal", ""));
    let (notes_id, notes_slug) = (new_notes["id"].as_str().unwrap(), new_notes["slug"].as_str().unwrap());
    let (journal_id, journal_slug) =
        (new_journal["id"].as_str().unwrap(), new_journal["slug"].as_str().unwrap());
    assert_ne!(notes_slug, "notes", "the name was taken on the server");
    assert_eq!(notes["to_slug"], notes_slug);
    converged(&remote, notes_id, notes_slug, &[&device]).await;
    converged(&remote, journal_id, journal_slug, &[&device]).await;
    assert_eq!(remote.get(notes_id, "local.md").await.as_deref(), Some("written offline, twice"));
    assert_eq!(remote.get(notes_id, "deep/er.md").await.as_deref(), Some("nested"));
    assert_eq!(remote.get(journal_id, "day.md").await.as_deref(), Some("today"));
    assert_eq!(remote.get(journal_id, "just-saved.md").await.as_deref(), Some("saved a moment ago"));
    // Each file reached the server once; the history made in Local did
    // not come along, and what never syncs stayed behind.
    assert_eq!(remote.log(notes_id).len(), 2, "{:?}", remote.log(notes_id));
    assert_eq!(remote.get(notes_id, ".obsidian/workspace.json").await, None);
    // The two brains called Notes did not mix.
    assert_eq!(remote.get(&taken, "local.md").await, None);
    assert_eq!(device.read("notes", "server.md").as_deref(), Some("already on the server"));
    assert!(device.read("notes", "local.md").is_none());

    // The moved brain left Local, its folder kept aside, whole; the
    // copied one is in both spaces.
    device.switch_to(&local).await;
    let (_, brains) = device.get("/brains").await;
    let slugs: Vec<&str> =
        brains["brains"].as_array().unwrap().iter().filter_map(|b| b["slug"].as_str()).collect();
    assert_eq!(slugs, ["journal"]);
    assert!(!local_folder.join("notes").exists());
    let kept = quarantined(&device);
    assert_eq!(kept.len(), 1, "{kept:?}");
    let aside = local_folder.join(".memex-orphaned").join(&kept[0]);
    assert_eq!(std::fs::read_to_string(aside.join("local.md")).unwrap(), "written offline, twice");
    assert_eq!(std::fs::read_to_string(aside.join(".obsidian/workspace.json")).unwrap(), "{}");
    assert_eq!(device.api_get("journal", "day.md").await.as_deref(), Some("today"));
    // No folder is left half-way in either space.
    for folder in [&local_folder, &device.space_folder(&server)] {
        let leftovers: Vec<String> = crate::common::disk_tree(folder)
            .into_keys()
            .filter(|path| path.contains(".memex-tmp-") || path.contains(".memex-adopt-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    // A finished move is listed until it is dismissed, restart included.
    device.stop().await;
    device.boot().await;
    let state = device.state().await;
    assert_eq!(state["moves"].as_array().unwrap().len(), 2, "{state}");
    for done in state["moves"].as_array().unwrap() {
        let (status, _) =
            device.post(&format!("/desktop/moves/{}/dismiss", done["id"].as_str().unwrap()), json!({})).await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(device.state().await["moves"], json!([]));
    assert_eq!(state["mode"], "local");
    device.switch_to(&server).await;
    assert_eq!(device.api_get(notes_slug, "local.md").await.as_deref(), Some("written offline, twice"));
    remote.put(notes_id, "from-server.md", "and back").await;
    converged(&remote, notes_id, notes_slug, &[&device]).await;
    assert_eq!(device.read(notes_slug, "from-server.md").as_deref(), Some("and back"));
    assert_eq!(remote.svc.store.list_brains().unwrap().len(), 3);
    device.stop().await;
}

/// An account that cannot hold a brain is refused before anything is
/// created or copied: both spaces stay as they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_move_changes_nothing() {
    let remote = Remote::start().await;
    remote.user("member@example.test", "member", json!([])).await;
    let mut device = local_device().await;
    new_brain(&device, "One").await;
    new_brain(&device, "Two").await;
    assert_eq!(device.api_put("one", "a.md", "first").await, StatusCode::OK);
    assert_eq!(device.api_put("two", "b.md", &"x".repeat(4096)).await, StatusCode::OK);
    let local = device.space("Local").await;
    let local_folder = device.space_folder(&local);
    let server_brains = || remote.svc.store.list_brains().unwrap().len();
    let unchanged = |device: &Device| {
        assert_eq!(std::fs::read_to_string(local_folder.join("one/a.md")).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(local_folder.join("two/b.md")).unwrap().len(), 4096);
        assert!(!local_folder.join(".memex-orphaned").exists());
        assert!(device.settings()["transfers"].as_array().unwrap().is_empty());
    };

    // A wrong password is the server's own refusal, and adds no space.
    let (status, body) = device
        .post(
            "/desktop/connect",
            json!({"server_url": remote.url, "method": "password", "email": ADMIN, "password": "wrong"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(device.state().await["spaces"].as_array().unwrap().len(), 1);

    // Connecting is one thing, and always possible; moving is another.
    let (status, state) = device.connect(&remote.url, "member@example.test").await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let server = state["spaces"][1].clone();
    let (from, to) = (local["id"].clone(), server["id"].clone());
    let send = |device: &Device, brain: &str, mode: &str| {
        let body = json!({"brain": brain, "from": from, "to": to, "mode": mode});
        let request = device.http.post(device.api("/desktop/moves")).json(&body);
        async move {
            let res = request.send().await.unwrap();
            let status = res.status();
            (status, res.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    // Members may not create brains on this server.
    let (status, body) = send(&device, "one", "move").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-not-allowed");
    // One brain too many.
    remote.svc.store.set_setting("allow_member_brains", "true").unwrap();
    remote.svc.store.set_setting("max_brains_per_member", "1").unwrap();
    let own = client();
    let login = json!({"email": "member@example.test", "password": PW});
    assert_eq!(
        own.post(remote.api("/auth/login")).json(&login).send().await.unwrap().status(),
        StatusCode::OK
    );
    let res = own.post(remote.api("/brains")).json(&json!({"name": "Mine"})).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (status, body) = send(&device, "one", "copy").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-quota-brains");
    // Enough brains, not enough room.
    remote.svc.store.set_setting("max_brains_per_member", "0").unwrap();
    remote.svc.store.set_setting("max_storage_mb_per_member", "1").unwrap();
    device.switch_to(&local).await;
    assert_eq!(device.api_put("two", "big.bin", &"y".repeat(1024 * 1024)).await, StatusCode::OK);
    let (status, body) = send(&device, "two", "move").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "error-adopt-quota-storage");
    // What cannot be meant.
    let (status, _) = send(&device, "no-such-brain", "copy").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = send(&device, "one", "teleport").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let same = json!({"brain": "one", "from": local["id"], "to": local["id"]});
    assert_eq!(device.post("/desktop/moves", same).await.0, StatusCode::BAD_REQUEST);
    let nowhere = json!({"brain": "one", "from": local["id"], "to": "no-such-space"});
    assert_eq!(device.post("/desktop/moves", nowhere).await.0, StatusCode::NOT_FOUND);

    let state = device.state().await;
    assert_eq!((&state["mode"], &state["moves"]), (&json!("local"), &json!([])));
    unchanged(&device);
    assert_eq!(server_brains(), 1);
    // Still fully usable, and still there after a restart.
    assert_eq!(device.api_put("one", "later.md", "still here").await, StatusCode::OK);
    device.stop().await;
    device.boot().await;
    assert_eq!(device.state().await["mode"], "local");
    unchanged(&device);

    // With room, the same account takes them.
    remote.svc.store.set_setting("max_storage_mb_per_member", "0").unwrap();
    for brain in ["one", "two"] {
        let (status, body) = send(&device, brain, "move").await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    for name in ["One", "Two"] {
        let ended = moved(&device, name).await;
        assert_eq!(ended["stage"], "done", "{ended}");
    }
    assert_eq!(server_brains(), 3);
    device.stop().await;
}

/// A version of the app without spaces handed every local brain to the
/// account when it connected, and could stop between the moment the
/// connection was recorded and the moment the folders had changed hands.
/// An install updated at that point finishes the work at its next start,
/// whatever was done, and does it only once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hand_over_cut_short_before_the_update_is_finished_at_the_next_start() {
    let remote = Remote::start().await;
    // Local mode, as that version left it on disk.
    let mut device = Device::unbooted();
    let identity = json!({
        "id": "0190a0a0a0a07000800000000000a0a0", "email": "", "name": "Ada", "role": "member",
        "locale": "en", "disabled": false, "created_at": 1
    });
    let before = json!({
        "server_url": null, "user": identity, "connected": false, "local": true,
        "local_folder": null, "device_id": "device-1"
    });
    device.write_legacy_settings(&before, None);
    device.boot().await;
    assert_eq!(device.state().await["mode"], "local");
    assert_eq!(device.folder(), device.notes());
    let local = new_brain(&device, "Notes").await;
    new_brain(&device, "Notes 2").await;
    assert_eq!(device.api_put("notes", "a.md", "from notes").await, StatusCode::OK);
    assert_eq!(device.api_put("notes-2", "b.md", "from notes 2").await, StatusCode::OK);
    device.stop().await;

    // What it would have written before touching any folder, with names
    // that cross: the first brain takes the name of the second.
    let first = remote.brain("Notes 2").await;
    let second = remote.brain("Notes 3").await;
    let login = client()
        .post(remote.api("/auth/login"))
        .json(&json!({"email": ADMIN, "password": PW, "device_name": "test"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let app_data = device.dir.path().join("app-data");
    let second_local = {
        let data = memex_service::Service::open_with(memex_service::ServiceOptions {
            data_dir: app_data.join("data"),
            brains_dir: Some(device.notes()),
        })
        .unwrap();
        data.store.get_brain("notes-2").unwrap().unwrap().id
    };
    let cut_short = json!({
        "server_url": remote.url, "user": login["user"], "connected": true, "local": false,
        "local_folder": null, "device_id": "device-1",
        "adopting": [
            {"local_id": local["id"], "local_slug": "notes", "remote_id": first, "remote_slug": "notes-2", "name": "Notes 2"},
            {"local_id": second_local, "local_slug": "notes-2", "remote_id": second, "remote_slug": "notes-3", "name": "Notes 3"},
        ]
    });
    device.write_legacy_settings(&cut_short, login["token"].as_str());

    for _ in 0..2 {
        device.boot().await;
        converged(&remote, &first, "notes-2", &[&device]).await;
        converged(&remote, &second, "notes-3", &[&device]).await;
        assert_eq!(remote.get(&first, "a.md").await.as_deref(), Some("from notes"));
        assert_eq!(remote.get(&second, "b.md").await.as_deref(), Some("from notes 2"));
        assert_eq!(remote.get(&first, "b.md").await, None);
        // In place: the brains are still directly in the notes folder.
        assert_eq!(device.folder(), device.notes());
        assert!(!device.notes().join("notes").exists());
        assert!(quarantined(&device).is_empty(), "{:?}", quarantined(&device));
        let saved = device.settings();
        assert_eq!(saved["spaces"].as_array().unwrap().len(), 1, "{saved}");
        assert_eq!(saved["spaces"][0]["adopting"], json!([]));
        device.stop().await;
    }
}
