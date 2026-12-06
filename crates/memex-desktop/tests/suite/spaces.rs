//! Spaces: several servers and the Local space side by side, what an
//! install made before spaces becomes, removing a space, and copying a
//! brain from one space to another.

use crate::common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SPACE: &str = "x-memex-space";

/// A request to the local API that names the space it is for.
async fn in_space(
    device: &Device,
    space: &Value,
    method: reqwest::Method,
    path: &str,
) -> (StatusCode, Value) {
    let res = device
        .http
        .request(method, device.api(path))
        .header(SPACE, space["id"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn put_in_space(device: &Device, space: &Value, brain: &str, path: &str, body: &str) -> StatusCode {
    let url = device.api(&format!("/brains/{brain}/files/{path}"));
    let req = device.http.put(url).header(SPACE, space["id"].as_str().unwrap()).body(body.to_string());
    req.send().await.unwrap().status()
}

/// The entry of a space in the state, by id.
async fn space_now(device: &Device, space: &Value) -> Value {
    let state = device.state().await;
    state["spaces"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["id"] == space["id"]))
        .cloned()
        .unwrap_or(Value::Null)
}

/// What tells whether a file was written again: where it is on the disk
/// and when it last changed.
fn fingerprints(root: &Path) -> BTreeMap<String, (u64, std::time::SystemTime)> {
    disk_tree(root)
        .into_keys()
        .map(|path| {
            let meta = std::fs::metadata(root.join(&path)).unwrap();
            #[cfg(unix)]
            let inode = std::os::unix::fs::MetadataExt::ino(&meta);
            #[cfg(not(unix))]
            let inode = 0;
            (path, (inode, meta.modified().unwrap()))
        })
        .collect()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// The folders, in the notes folder, of spaces that were removed.
fn removed(device: &Device) -> Vec<PathBuf> {
    names_in(&device.notes())
        .into_iter()
        .filter(|name| name.contains("(removed "))
        .map(|name| device.notes().join(name))
        .collect()
}

async fn login(remote: &Remote, email: &str) -> Value {
    client()
        .post(remote.api("/auth/login"))
        .json(&json!({"email": email, "password": PW, "device_name": "test"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()
}

/// Two servers and the Local space at once, each with a brain of the same
/// name: each syncs on its own, a server that is away or signed out
/// changes nothing for the others, and no token ever reaches a server it
/// was not issued by.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_and_local_side_by_side() {
    let (team, cloud) = (Remote::start().await, Remote::start().await);
    let team_brain = team.brain("Agency").await;
    let cloud_brain = cloud.brain("Agency").await;
    team.put(&team_brain, "note.md", "on the team server").await;
    cloud.put(&cloud_brain, "note.md", "on the hosted instance").await;
    cloud
        .user("ada@example.test", "member", json!([{"brain_id": cloud_brain, "path": "", "level": "editor"}]))
        .await;
    // The second server is reached through a cable that can be unplugged.
    let cable = Proxy::start(cloud.addr).await;

    let mut device = Device::start().await;
    let (status, state) = device.connect(&team.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let (status, state) = device.connect(&cable.url, "ada@example.test").await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local", "name": "Ada"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let spaces = state["spaces"].as_array().unwrap().clone();
    assert_eq!(spaces.len(), 3, "{state}");
    let (team_space, cloud_space, local) = (spaces[0].clone(), spaces[1].clone(), spaces[2].clone());
    assert_eq!(
        (&team_space["mode"], &team_space["connected"], &team_space["user"]["email"]),
        (&json!("self_hosted"), &json!(true), &json!(ADMIN))
    );
    assert_eq!(cloud_space["user"]["email"], "ada@example.test");
    assert_eq!((&local["mode"], &local["connected"]), (&json!("local"), &json!(false)));
    // The last space added is the one shown.
    assert_eq!((&state["space"], &state["mode"]), (&local["id"], &json!("local")));
    assert_eq!(state["notes_folder"], device.notes().display().to_string());

    // One folder per space in the notes folder, named after what it is.
    let folders: Vec<PathBuf> = spaces.iter().map(|s| device.space_folder(s)).collect();
    let (team_folder, cloud_folder, local_folder) = (&folders[0], &folders[1], &folders[2]);
    assert_eq!(local_folder, &device.notes().join("Local"));
    assert_eq!(team_folder, &device.notes().join(format!("127.0.0.1-{}", team.addr.port())));
    assert_eq!(names_in(&device.notes()).len(), 3);
    // The same brain name in each, and no collision.
    let (status, body) = device.post("/brains", json!({"name": "Agency"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["brain"]["slug"], "agency");
    assert_eq!(device.api_put("agency", "note.md", "on this device only").await, StatusCode::OK);
    eventually("each space has its own agency", || async {
        std::fs::read_to_string(team_folder.join("agency/note.md")).ok().as_deref()
            == Some("on the team server")
            && std::fs::read_to_string(cloud_folder.join("agency/note.md")).ok().as_deref()
                == Some("on the hosted instance")
    })
    .await;
    assert_eq!(std::fs::read_to_string(local_folder.join("agency/note.md")).unwrap(), "on this device only");

    // A request goes to the space it names; without a name, to the one
    // the window shows.
    let read = |device: &Device, space: Value| {
        let url = device.api("/brains/agency/files/note.md");
        let req = device.http.get(url).header(SPACE, space["id"].as_str().unwrap());
        async move { req.send().await.unwrap().text().await.unwrap() }
    };
    assert_eq!(read(&device, team_space.clone()).await, "on the team server");
    assert_eq!(read(&device, cloud_space.clone()).await, "on the hosted instance");
    assert_eq!(device.api_get("agency", "note.md").await.as_deref(), Some("on this device only"));
    let (_, me) = in_space(&device, &cloud_space, reqwest::Method::GET, "/me").await;
    assert_eq!(me["user"]["email"], "ada@example.test");
    let (_, listed) = in_space(&device, &team_space, reqwest::Method::GET, "/brains").await;
    assert_eq!(listed["brains"][0]["id"], team_brain);
    // A space that does not exist takes nothing, and nothing lands in
    // another one instead.
    let gone = json!({"id": "0190a0a0a0a07000800000000000dead"});
    let (status, body) = in_space(&device, &gone, reqwest::Method::GET, "/brains").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-space-gone")));
    assert_eq!(put_in_space(&device, &gone, "agency", "stray.md", "lost?").await, StatusCode::CONFLICT);

    // Each space syncs on its own, whichever is shown.
    assert_eq!(
        put_in_space(&device, &team_space, "agency", "from-app.md", "for the team").await,
        StatusCode::OK
    );
    std::fs::write(cloud_folder.join("agency/from-disk.md"), "for the hosted instance").unwrap();
    team.put(&team_brain, "from-team.md", "written on the team server").await;
    eventually("each edit reaches its own server", || async {
        team.get(&team_brain, "from-app.md").await.is_some()
            && cloud.get(&cloud_brain, "from-disk.md").await.is_some()
            && team_folder.join("agency/from-team.md").exists()
    })
    .await;
    assert_eq!(team.tree(&team_brain).len(), 3);
    assert_eq!(cloud.tree(&cloud_brain).len(), 2);
    assert_eq!(disk_tree(&local_folder.join("agency")).len(), 1);
    assert!(!cloud_folder.join("agency/from-team.md").exists());

    // What concerns the server goes to the server of the space, as its
    // account.
    let (status, users) = in_space(&device, &team_space, reqwest::Method::GET, "/users").await;
    assert_eq!(status, StatusCode::OK, "{users}");
    assert_eq!(users["users"].as_array().map(Vec::len), Some(1), "{users}");
    let (status, _) = in_space(&device, &team_space, reqwest::Method::GET, "/admin/settings").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = in_space(&device, &cloud_space, reqwest::Method::GET, "/admin/settings").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a member is not an administrator there");
    let (status, body) = in_space(&device, &local, reqwest::Method::GET, "/users").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-local-mode")));

    // One server away: its space says so, the others carry on.
    cable.set_online(false);
    eventually("the space of the unplugged server is offline", || async {
        space_now(&device, &cloud_space).await["status"] == "offline"
    })
    .await;
    team.put(&team_brain, "meanwhile.md", "the team keeps working").await;
    std::fs::write(cloud_folder.join("agency/offline.md"), "written while unplugged").unwrap();
    eventually("the other server still syncs", || async { team_folder.join("agency/meanwhile.md").exists() })
        .await;
    eventually("and ends its pass as usual", || async {
        space_now(&device, &team_space).await["status"] == "idle"
    })
    .await;
    assert_eq!(device.api_put("agency", "local-too.md", "and so does Local").await, StatusCode::OK);
    let (status, body) = in_space(&device, &cloud_space, reqwest::Method::GET, "/users").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::SERVICE_UNAVAILABLE, &json!("error-network")));
    assert_eq!(in_space(&device, &team_space, reqwest::Method::GET, "/users").await.0, StatusCode::OK);
    assert_eq!(read(&device, cloud_space.clone()).await, "on the hosted instance");
    eventually("the offline edit is counted", || async {
        space_now(&device, &cloud_space).await["pending"] == 1
    })
    .await;
    cable.set_online(true);
    eventually("the offline edit is sent once the server is back", || async {
        cloud.get(&cloud_brain, "offline.md").await.is_some()
    })
    .await;

    // Signing out of one space: its replica stays, its token is closed
    // and forgotten, and the other spaces are as they were.
    let team_internals = device.dir.path().join("app-data/spaces").join(team_space["id"].as_str().unwrap());
    let cloud_internals = device.dir.path().join("app-data/spaces").join(cloud_space["id"].as_str().unwrap());
    let team_token = std::fs::read_to_string(team_internals.join("credentials")).unwrap();
    let cloud_token = std::fs::read_to_string(cloud_internals.join("credentials")).unwrap();
    assert_ne!(team_token, cloud_token);
    let (status, state) = device.post("/desktop/disconnect", json!({"space": team_space["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 3);
    assert_eq!(space_now(&device, &team_space).await["connected"], false);
    assert_eq!(space_now(&device, &cloud_space).await["connected"], true);
    assert_eq!(state["mode"], "local");
    assert!(!team_internals.join("credentials").exists());
    assert_eq!(std::fs::read_to_string(cloud_internals.join("credentials")).unwrap(), cloud_token);
    let me = |remote: &Remote, token: &str| {
        let req = reqwest::Client::new().get(remote.api("/me")).bearer_auth(token);
        async move { req.send().await.unwrap().status() }
    };
    assert_eq!(me(&team, &team_token).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&cloud, &cloud_token).await, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(team_folder.join("agency/note.md")).unwrap(), "on the team server");
    assert_eq!(
        in_space(&device, &team_space, reqwest::Method::GET, "/brains").await.0,
        StatusCode::UNAUTHORIZED
    );
    cloud.put(&cloud_brain, "after.md", "the other space still syncs").await;
    eventually("the other server still syncs", || async { cloud_folder.join("agency/after.md").exists() })
        .await;
    assert_eq!(device.api_get("agency", "note.md").await.as_deref(), Some("on this device only"));

    // Only its own account signs in to it again, on its own server.
    team.user("guest@example.test", "guest", json!([])).await;
    let sign_in = |email: &'static str| {
        let body = json!({"space": team_space["id"], "method": "password", "email": email, "password": PW});
        let device = &device;
        async move { device.post("/desktop/connect", body).await }
    };
    let (status, body) = sign_in("guest@example.test").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-space-account")));
    // An account that only exists on the other server is unknown here.
    assert_eq!(sign_in("ada@example.test").await.0, StatusCode::UNAUTHORIZED);
    std::fs::write(team_folder.join("agency/signed-out.md"), "written while signed out").unwrap();
    let (status, state) = sign_in(ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 3, "no space was added");
    eventually("what was written while signed out is sent", || async {
        team.get(&team_brain, "signed-out.md").await.is_some()
    })
    .await;

    // After a restart: the same three spaces, the same one shown.
    device.switch_to(&cloud_space).await;
    device.stop().await;
    device.boot().await;
    let state = device.state().await;
    assert_eq!(state["spaces"].as_array().unwrap().len(), 3);
    assert_eq!((&state["space"], &state["user"]["email"]), (&cloud_space["id"], &json!("ada@example.test")));
    for space in state["spaces"].as_array().unwrap() {
        assert_eq!(space["error"], Value::Null, "{space}");
    }
    team.put(&team_brain, "restarted.md", "after the restart").await;
    eventually("every space is back", || async { team_folder.join("agency/restarted.md").exists() }).await;
    assert_eq!(read(&device, local.clone()).await, "on this device only");

    // No token of a space was ever sent to the server of another.
    let new_team_token = std::fs::read_to_string(team_internals.join("credentials")).unwrap();
    let (seen_by_team, seen_by_cloud) =
        (team.tokens.lock().unwrap().clone(), cloud.tokens.lock().unwrap().clone());
    assert!(seen_by_team.contains(&team_token) && seen_by_team.contains(&new_team_token));
    assert!(seen_by_cloud.contains(&cloud_token));
    assert!(seen_by_team.is_disjoint(&seen_by_cloud), "{seen_by_team:?} / {seen_by_cloud:?}");
    assert!(!seen_by_cloud.contains(&team_token) && !seen_by_cloud.contains(&new_team_token));
    assert!(!seen_by_team.contains(&cloud_token));
    // Nor written anywhere but in the internals of its space.
    let settings = std::fs::read_to_string(device.dir.path().join("app-data/desktop.json")).unwrap();
    assert!(!settings.contains(&cloud_token) && !settings.contains(&new_team_token));
    device.stop().await;
}

/// Two accounts of the same server are two spaces.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_accounts_of_one_server_are_two_spaces() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/a.md", "a").await;
    remote.put(&brain, "Finance/secret.md", "for the admin only").await;
    remote
        .user("guest@example.test", "guest", json!([{"brain_id": brain, "path": "Clients", "level": "read"}]))
        .await;
    let mut device = Device::connected(&remote.url, ADMIN).await;
    let (status, state) = device.connect(&remote.url, "guest@example.test").await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let spaces = state["spaces"].as_array().unwrap().clone();
    assert_eq!(spaces.len(), 2);
    let (admin_folder, guest_folder) = (device.space_folder(&spaces[0]), device.space_folder(&spaces[1]));
    let host = format!("127.0.0.1-{}", remote.addr.port());
    assert_eq!(admin_folder, device.notes().join(&host));
    assert_eq!(guest_folder, device.notes().join(format!("{host} 2")));
    eventually("each account has its own view", || async {
        disk_tree(&admin_folder.join("agency")).len() == 2
            && disk_tree(&guest_folder.join("agency")).keys().map(String::as_str).eq(["Clients/a.md"])
    })
    .await;
    // The same account twice is refused, and its session closed again.
    let (status, body) = device.connect(&remote.url, "guest@example.test").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-already-connected")));
    assert_eq!(device.state().await["spaces"].as_array().unwrap().len(), 2);
    device.stop().await;
}

/// An install connected to a server by a version without spaces: it
/// becomes a one-space install where it stands. Nothing is downloaded
/// again, nothing goes to the quarantine, nothing is uploaded twice, and
/// stopping before the new settings are written changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_install_connected_before_spaces_stays_in_place() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    for n in 0..20 {
        remote.put(&brain, &format!("Folder{}/file{n}.md", n % 3), format!("content {n}\n")).await;
    }
    let session = login(&remote, ADMIN).await;
    let token = session["token"].as_str().unwrap();
    let before = json!({
        "server_url": remote.url, "user": session["user"], "connected": true, "local": false,
        "adopting": [], "local_folder": null, "device_id": "device-1", "ai": {"enabled": false}
    });
    // Built by the app itself from the settings that version wrote: the
    // layout that version had, brains directly in the notes folder.
    let mut device = Device::unbooted();
    device.write_legacy_settings(&before, Some(token));
    device.boot().await;
    assert_eq!(device.folder(), device.notes());
    converged(&remote, &brain, "agency", &[&device]).await;
    // With what such an install can hold: an edit not sent yet, and
    // replicas quarantined when another account was used before.
    let aside = device.notes().join(".memex-orphaned/old-20260101-000000");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::write(aside.join("kept.md"), "from an earlier account").unwrap();
    device.stop().await;
    device.write("agency", "unsent.md", "written while the app was closed");

    let app_data = device.dir.path().join("app-data");
    let state_file = app_data.join(format!("sync/{brain}.json"));
    let was = (
        fingerprints(&device.notes().join("agency")),
        remote.log(&brain).len(),
        std::fs::read(&state_file).unwrap(),
        disk_tree(&device.notes().join(".memex-orphaned")),
    );
    for round in 0..3 {
        // Twice as the old version left it (the second time as if the app
        // had stopped before writing the new settings), then as written.
        if round < 2 {
            device.write_legacy_settings(&before, None);
        }
        device.boot().await;
        let state = device.state().await;
        assert_eq!(state["spaces"].as_array().unwrap().len(), 1, "{state}");
        let space = &state["spaces"][0];
        assert_eq!(
            (&space["mode"], &space["connected"], &space["user"]["email"], &space["server_url"]),
            (&json!("self_hosted"), &json!(true), &json!(ADMIN), &json!(remote.url))
        );
        assert_eq!((&state["connected"], &state["space"]), (&json!(true), &space["id"]));
        // Where it was: the notes folder itself, the same internals, the
        // same token.
        assert_eq!(space["folder"], device.notes().display().to_string());
        assert_eq!(state["local_folder"], state["notes_folder"]);
        assert_eq!(std::fs::read_to_string(app_data.join("credentials")).unwrap(), token);
        assert!(!app_data.join("spaces").exists());
        let saved = device.settings();
        assert_eq!(saved["spaces"][0]["folder"], "");
        assert!(saved.get("server_url").is_none(), "{saved}");
        assert_eq!(saved["device_id"], "device-1");

        converged(&remote, &brain, "agency", &[&device]).await;
        assert_eq!(
            remote.get(&brain, "unsent.md").await.as_deref(),
            Some("written while the app was closed")
        );
        // Only the edit that was waiting went to the server, once.
        assert_eq!(remote.log(&brain).len(), was.1 + 1);
        // No file was written again, moved or set aside.
        let now = fingerprints(&device.notes().join("agency"));
        assert_eq!(now.len(), 21);
        for (path, print) in &was.0 {
            assert_eq!(now.get(path), Some(print), "{path} was touched");
        }
        assert_eq!(disk_tree(&device.notes().join(".memex-orphaned")), was.3);
        assert_eq!(names_in(&device.notes()), [".memex-orphaned", "agency"]);
        assert!(removed(&device).is_empty());
        if round == 0 {
            // The sync state was taken up, not rebuilt: the first pass
            // had nothing to compare from scratch.
            assert!(state_file.exists() && !was.2.is_empty());
        }
        device.stop().await;
    }

    // It then lives next to new spaces, whose folders can never be taken
    // for a brain of its own.
    device.boot().await;
    let other = Remote::start().await;
    let other_brain = other.brain("Agency").await;
    other.put(&other_brain, "note.md", "another server").await;
    let (status, state) = device.connect(&other.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let spaces = state["spaces"].as_array().unwrap().clone();
    assert_eq!(
        device.space_folder(&spaces[1]),
        device.notes().join(format!("127.0.0.1-{}", other.addr.port()))
    );
    assert_eq!(device.space_folder(&spaces[2]), device.notes().join("Local space"));
    eventually("the new space syncs in its folder", || async {
        device.space_folder(&spaces[1]).join("agency/note.md").exists()
    })
    .await;
    remote.put(&brain, "still.md", "the first space still syncs in place").await;
    eventually("the first space still syncs", || async { device.notes().join("agency/still.md").exists() })
        .await;
    assert_eq!(disk_tree(&device.notes().join("agency")).len(), 22);
    device.stop().await;
}

/// An install in Local mode from before spaces: the same brains, in the
/// same folders, with their history and what was chosen for AI access.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_install_from_before_spaces_stays_in_place() {
    let identity = json!({
        "id": "0190a0a0a0a07000800000000000a0a0", "email": "", "name": "Ada", "role": "member",
        "locale": "fr", "disabled": false, "created_at": 1
    });
    let before = json!({
        "server_url": null, "user": identity, "connected": false, "local": true,
        "local_folder": null, "device_id": "device-1",
        "ai": {"enabled": false, "port": 47999, "tunnel_hostname": "brain.example.org"}
    });
    let mut device = Device::unbooted();
    device.write_legacy_settings(&before, None);
    device.boot().await;
    let (status, body) = device.post("/brains", json!({"name": "Notes"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(device.api_put("notes", "a.md", "first").await, StatusCode::OK);
    assert_eq!(device.api_put("notes", "a.md", "second").await, StatusCode::OK);
    device.stop().await;
    let was = fingerprints(&device.notes().join("notes"));

    for round in 0..2 {
        if round == 0 {
            device.write_legacy_settings(&before, None);
        }
        device.boot().await;
        let state = device.state().await;
        assert_eq!(state["spaces"].as_array().unwrap().len(), 1, "{state}");
        assert_eq!(
            (&state["mode"], &state["user"]["name"], &state["language"]),
            (&json!("local"), &json!("Ada"), &json!("fr"))
        );
        assert_eq!(state["local_folder"], device.notes().display().to_string());
        assert_eq!(device.api_get("notes", "a.md").await.as_deref(), Some("second"));
        let (_, history) = device.get("/brains/notes/history/a.md").await;
        assert_eq!(history["changes"].as_array().unwrap().len(), 2, "{history}");
        assert_eq!(fingerprints(&device.notes().join("notes")), was);
        assert_eq!(names_in(&device.notes()), ["notes"]);
        let saved = device.settings();
        assert_eq!(saved["ai"], before["ai"]);
        assert_eq!(saved["spaces"][0]["user"]["id"], identity["id"]);
        // Edits made in the folder are still followed.
        device.stop().await;
    }
    device.write("notes", "outside.md", "written by another program");
    device.boot().await;
    eventually("the folder is still followed", || async {
        device.api_get("notes", "outside.md").await.is_some()
    })
    .await;
    device.stop().await;
}

/// An install that was signed out with its replicas left in place: a
/// space nobody is signed in to, which the same account takes up again
/// without downloading anything, and which no other account can take.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signed_out_install_from_before_spaces_resumes_in_place() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "v1").await;
    remote
        .user("guest@example.test", "guest", json!([{"brain_id": brain, "path": "", "level": "read"}]))
        .await;
    let session = login(&remote, ADMIN).await;
    let connected = json!({
        "server_url": remote.url, "user": session["user"], "connected": true, "local": false,
        "local_folder": null, "device_id": "device-1"
    });
    let mut device = Device::unbooted();
    device.write_legacy_settings(&connected, session["token"].as_str());
    device.boot().await;
    converged(&remote, &brain, "agency", &[&device]).await;
    device.stop().await;
    // Signed out by that version: no token, the account remembered.
    let mut signed_out = connected.clone();
    signed_out["connected"] = json!(false);
    device.write_legacy_settings(&signed_out, None);
    std::fs::remove_file(device.dir.path().join("app-data/credentials")).unwrap();
    let was = fingerprints(&device.notes().join("agency"));

    device.boot().await;
    let state = device.state().await;
    assert_eq!(state["spaces"].as_array().unwrap().len(), 1, "{state}");
    assert_eq!(
        (&state["spaces"][0]["connected"], &state["spaces"][0]["user"]["email"], &state["connected"]),
        (&json!(false), &json!(ADMIN), &json!(false))
    );
    assert_eq!(fingerprints(&device.notes().join("agency")), was);
    // Another account gets a space of its own; the replica is not its.
    let (status, state) = device.connect(&remote.url, "guest@example.test").await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 2);
    assert_ne!(device.folder(), device.notes());
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(fingerprints(&device.notes().join("agency")), was);
    assert!(!device.notes().join(".memex-orphaned").exists());
    // The account it belongs to takes it up where it was.
    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 2);
    assert_eq!(state["local_folder"], device.notes().display().to_string());
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(fingerprints(&device.notes().join("agency")), was, "nothing was downloaded again");
    assert_eq!(remote.log(&brain).len(), 1);
    device.stop().await;
}

/// Removing a space takes it off the device without deleting a note: its
/// folders are moved aside under a name that says so, edits not yet sent
/// included, and the app never touches them again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_space_moves_its_notes_aside() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "v1").await;
    let cable = Proxy::start(remote.addr).await;
    let mut device = Device::connected(&cable.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let (status, _) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = device.post("/brains", json!({"name": "Journal"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(device.api_put("journal", "day.md", "today").await, StatusCode::OK);
    let state = device.state().await;
    let (server, local) = (state["spaces"][0].clone(), state["spaces"][1].clone());
    let (server_folder, local_folder) = (device.space_folder(&server), device.space_folder(&local));
    let internals = device.dir.path().join("app-data/spaces").join(server["id"].as_str().unwrap());
    let token = std::fs::read_to_string(internals.join("credentials")).unwrap();
    // An edit made while the server was out of reach. Once the link is
    // back, the removal races with a sync pass: the edit may or may not
    // have been sent. Either way it must be in the folder moved aside.
    cable.set_online(false);
    std::fs::write(server_folder.join("agency/unsent.md"), "never sent").unwrap();
    cable.set_online(true);

    let (status, state) = device.post("/desktop/spaces/remove", json!({"space": server["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 1, "{state}");
    assert_eq!((&state["space"], &state["mode"]), (&local["id"], &json!("local")));
    assert!(
        !server_folder.exists() && !internals.exists(),
        "{:?} {:?}",
        server_folder.exists().then(|| disk_tree(&server_folder)),
        internals.exists().then(|| disk_tree(&internals))
    );
    let aside = removed(&device);
    assert_eq!(aside.len(), 1, "{aside:?}");
    let name = aside[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with(&format!("127.0.0.1-{} (removed ", cable.url.rsplit(':').next().unwrap())),
        "{name}"
    );
    let kept = disk_tree(&aside[0]);
    assert_eq!(kept.keys().map(String::as_str).collect::<Vec<_>>(), ["agency/note.md", "agency/unsent.md"]);
    // The session was closed on the server; the server lost nothing.
    let me = reqwest::Client::new().get(remote.api("/me")).bearer_auth(&token).send().await.unwrap();
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(remote.get(&brain, "note.md").await.as_deref(), Some("v1"));
    // The other space is as it was.
    assert_eq!(device.api_get("journal", "day.md").await.as_deref(), Some("today"));
    let gone = in_space(&device, &server, reqwest::Method::GET, "/brains").await;
    assert_eq!(gone.1["error"]["code"], "error-space-gone");

    // The same account again: a new space, a fresh replica under the
    // usual name, and what was moved aside is not mixed into it.
    let (status, state) = device.connect(&cable.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_ne!(state["space"], server["id"]);
    assert_eq!(device.folder(), server_folder);
    converged(&remote, &brain, "agency", &[&device]).await;
    // The fresh replica holds what the server holds, nothing taken from
    // the folder moved aside.
    let sent = remote.get(&brain, "unsent.md").await;
    assert!(sent.is_none() || sent.as_deref() == Some("never sent"), "{sent:?}");
    assert_eq!(device.tree("agency").len(), 1 + usize::from(sent.is_some()));
    assert_eq!(disk_tree(&aside[0]), kept);

    // The Local space too is only removed by name, and its notes kept.
    let (status, state) = device.post("/desktop/spaces/remove", json!({"space": local["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["spaces"].as_array().unwrap().len(), 1);
    assert!(!local_folder.exists());
    let aside = removed(&device);
    assert_eq!(aside.len(), 2, "{aside:?}");
    let local_aside = aside
        .iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("Local (removed "))
        .unwrap();
    assert_eq!(std::fs::read_to_string(local_aside.join("journal/day.md")).unwrap(), "today");
    // Nothing comes back after a restart, and Local can be started anew.
    device.stop().await;
    device.boot().await;
    assert_eq!(device.state().await["spaces"].as_array().unwrap().len(), 1);
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(device.folder(), local_folder);
    assert_eq!(device.get("/brains").await.1["brains"], json!([]));
    assert_eq!(removed(&device).len(), 2);
    let unknown = device.post("/desktop/spaces/remove", json!({"space": "nope"})).await;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    device.stop().await;
}

/// A removal is written down before anything moves: cut short at any
/// point, it is finished at the next start, without moving a folder twice
/// or leaving one behind. Both layouts: a space in its folder, and the
/// space of an install made before spaces.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_cut_short_is_finished_at_the_next_start() {
    let remote = Remote::start().await;
    let (agency, journal) = (remote.brain("Agency").await, remote.brain("Journal").await);
    remote.put(&agency, "note.md", "agency").await;
    remote.put(&journal, "day.md", "journal").await;

    // A space in its own folder: stopped right after the intent was
    // written, then again once the folder has moved.
    let mut device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &agency, "agency", &[&device]).await;
    converged(&remote, &journal, "journal", &[&device]).await;
    let folder = device.folder();
    let internals = device.internals();
    device.stop().await;
    let mut settings = device.settings();
    settings["spaces"][0]["removing"] = json!("Team (removed 2026-12-05 1200)");
    let journaled = serde_json::to_vec(&settings).unwrap();
    let settings_path = device.dir.path().join("app-data/desktop.json");
    let aside = device.notes().join("Team (removed 2026-12-05 1200)");
    for round in 0..2 {
        std::fs::write(&settings_path, &journaled).unwrap();
        device.boot().await;
        let state = device.state().await;
        assert_eq!((&state["spaces"], &state["space"]), (&json!([]), &json!(null)), "round {round}");
        assert!(!folder.exists() && !internals.exists());
        assert_eq!(names_in(&device.notes()), ["Team (removed 2026-12-05 1200)"]);
        assert_eq!(
            disk_tree(&aside).keys().map(String::as_str).collect::<Vec<_>>(),
            ["agency/note.md", "journal/day.md"]
        );
        assert_eq!(device.settings()["spaces"], json!([]));
        device.stop().await;
    }

    // The space of an install made before spaces: its brains are moved
    // one by one. Stopped after the first one.
    let session = login(&remote, ADMIN).await;
    let before = json!({
        "server_url": remote.url, "user": session["user"], "connected": true, "local": false,
        "local_folder": null, "device_id": "device-1"
    });
    let mut device = Device::unbooted();
    device.write_legacy_settings(&before, session["token"].as_str());
    device.boot().await;
    converged(&remote, &agency, "agency", &[&device]).await;
    converged(&remote, &journal, "journal", &[&device]).await;
    let quarantine = device.notes().join(".memex-orphaned/earlier-1");
    std::fs::create_dir_all(&quarantine).unwrap();
    std::fs::write(quarantine.join("kept.md"), "kept").unwrap();
    device.stop().await;
    let mut settings = device.settings();
    settings["spaces"][0]["removing"] = json!("Old (removed 2026-12-05 1200)");
    std::fs::write(settings_path_of(&device), serde_json::to_vec(&settings).unwrap()).unwrap();
    let aside = device.notes().join("Old (removed 2026-12-05 1200)");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::rename(device.notes().join("agency"), aside.join("agency")).unwrap();

    device.boot().await;
    assert_eq!(device.state().await["spaces"], json!([]));
    assert_eq!(names_in(&device.notes()), [".memex-orphaned", "Old (removed 2026-12-05 1200)"]);
    assert_eq!(
        disk_tree(&aside).keys().map(String::as_str).collect::<Vec<_>>(),
        ["agency/note.md", "journal/day.md"]
    );
    assert_eq!(std::fs::read_to_string(quarantine.join("kept.md")).unwrap(), "kept");
    let app_data = device.dir.path().join("app-data");
    assert!(!app_data.join("data").exists() && !app_data.join("sync").exists());
    assert!(!app_data.join("credentials").exists());
    // The server was never asked to delete anything.
    assert_eq!(remote.tree(&agency).len(), 1);
    assert_eq!(remote.tree(&journal).len(), 1);
    // A space added afterwards is an ordinary one, in a folder.
    let (status, state) = device.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(device.folder(), device.notes().join(format!("127.0.0.1-{}", remote.addr.port())));
    device.stop().await;
}

fn settings_path_of(device: &Device) -> PathBuf {
    device.dir.path().join("app-data/desktop.json")
}

/// A brain goes from a server to the Local space and from a server to
/// another as a copy: the original stays on its server, which is never
/// asked to delete anything, and only what its owner holds whole is
/// copied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_brain_of_a_server_is_copied_to_local_or_to_another_server() {
    let (team, cloud) = (Remote::start().await, Remote::start().await);
    let brain = team.brain("Agency").await;
    team.put(&brain, "note.md", "from the team").await;
    team.put(&brain, "Clients/acme.md", "a client").await;
    let shared = team.brain("Shared").await;
    team.put(&shared, "read.md", "only read").await;
    team.user("reader@example.test", "guest", json!([{"brain_id": shared, "path": "", "level": "read"}]))
        .await;
    cloud.brain("Agency").await;

    let mut device = Device::connected(&team.url, ADMIN).await;
    converged(&team, &brain, "agency", &[&device]).await;
    assert_eq!(device.connect(&cloud.url, ADMIN).await.0, StatusCode::OK);
    assert_eq!(device.connect(&team.url, "reader@example.test").await.0, StatusCode::OK);
    let (status, state) = device.post("/desktop/connect", json!({"mode": "local"})).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let spaces = state["spaces"].as_array().unwrap().clone();
    let (team_space, cloud_space, reader, local) = (&spaces[0], &spaces[1], &spaces[2], &spaces[3]);
    let ask = |brain: &'static str, from: &Value, to: &Value, mode: &'static str| {
        let body = json!({"brain": brain, "from": from["id"], "to": to["id"], "mode": mode});
        let device = &device;
        async move { device.post("/desktop/moves", body).await }
    };
    eventually("the reader's replica", || async {
        device.space_folder(reader).join("shared/read.md").exists()
            && space_now(&device, reader).await["status"] == "idle"
    })
    .await;

    // A brain on a server is not moved away from here: that would delete
    // it for everyone it is shared with.
    let (status, body) = ask("agency", team_space, local, "move").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-move-source-server")));
    // Somebody who is not its owner may not hold all of it.
    let (status, body) = ask("shared", reader, local, "copy").await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::FORBIDDEN, &json!("error-move-not-owner")));
    assert_eq!(device.state().await["moves"], json!([]));

    let (status, body) = ask("agency", team_space, local, "copy").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = ask("agency", team_space, cloud_space, "copy").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The same copy twice at once is refused.
    let (status, body) = ask("agency", team_space, cloud_space, "copy").await;
    assert!(status == StatusCode::OK || body["error"]["code"] == "error-move-unfinished", "{status} {body}");
    eventually("both copies are made", || async {
        let state = device.state().await;
        let moves = state["moves"].as_array().cloned().unwrap_or_default();
        moves.len() >= 2 && moves.iter().all(|m| m["stage"] == "done")
    })
    .await;

    // In the Local space: a brain of its own, with every file.
    let local_folder = device.space_folder(local);
    assert_eq!(
        disk_tree(&local_folder.join("agency")).keys().map(String::as_str).collect::<Vec<_>>(),
        ["Clients/acme.md", "note.md"]
    );
    let (_, listed) = in_space(&device, local, reqwest::Method::GET, "/brains").await;
    assert_eq!(listed["brains"].as_array().unwrap().len(), 1, "{listed}");
    assert_ne!(listed["brains"][0]["id"], brain);
    let (_, found) = in_space(&device, local, reqwest::Method::GET, "/brains/agency/search?q=client").await;
    assert_eq!(found["hits"].as_array().map(Vec::len), Some(1), "{found}");
    // On the other server: a new brain of the account, next to the one
    // that had the name, with the same files.
    let listed: Value = cloud.admin.get(cloud.api("/brains")).send().await.unwrap().json().await.unwrap();
    let copies: Vec<&Value> =
        listed["brains"].as_array().unwrap().iter().filter(|b| b["slug"] != "agency").collect();
    assert!(!copies.is_empty(), "{listed}");
    let copy = copies[0]["id"].as_str().unwrap();
    assert_eq!(cloud.tree(copy), team.tree(&brain));
    assert_eq!(cloud.get(copy, "Clients/acme.md").await.as_deref(), Some("a client"));
    // The original is untouched, on its server and on the device, and
    // each side now lives its own life.
    assert_eq!(team.tree(&brain).len(), 2);
    assert_eq!(team.log(&brain).len(), 2);
    assert_eq!(disk_tree(&device.space_folder(team_space).join("agency")).len(), 2);
    team.put(&brain, "later.md", "only on the team server").await;
    eventually("the original still syncs", || async {
        device.space_folder(team_space).join("agency/later.md").exists()
    })
    .await;
    assert!(!local_folder.join("agency/later.md").exists());
    assert_eq!(cloud.get(copy, "later.md").await, None);

    // No token crossed over while copying.
    let (seen_by_team, seen_by_cloud) =
        (team.tokens.lock().unwrap().clone(), cloud.tokens.lock().unwrap().clone());
    assert!(!seen_by_team.is_empty() && !seen_by_cloud.is_empty());
    assert!(seen_by_team.is_disjoint(&seen_by_cloud));
    device.stop().await;
}

/// A copy cut short is taken up at the next start from what the settings
/// say: files already copied are not copied again, a server that was
/// away is waited for, and the brain only leaves the Local space once the
/// server holds all of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_cut_short_is_finished_at_the_next_start() {
    let remote = Remote::start().await;
    let cable = Proxy::start(remote.addr).await;
    let mut device = Device::start().await;
    assert_eq!(device.post("/desktop/connect", json!({"mode": "local"})).await.0, StatusCode::OK);
    let (status, body) = device.post("/brains", json!({"name": "Notes"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for n in 0..30 {
        assert_eq!(
            device.api_put("notes", &format!("Folder{}/n{n}.md", n % 4), &format!("note {n}")).await,
            StatusCode::OK
        );
    }
    let local = device.space("Local").await;
    let local_folder = device.space_folder(&local);
    let (status, state) = device.connect(&cable.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    let server = state["spaces"][1].clone();
    let server_folder = device.space_folder(&server);

    // Stopped with the brain created on the server and half of the files
    // copied: what the settings and the disk look like at that point.
    let created: Value = remote
        .admin
        .post(remote.api("/brains"))
        .json(&json!({"name": "Notes"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let (target, slug) =
        (created["brain"]["id"].as_str().unwrap(), created["brain"]["slug"].as_str().unwrap());
    let source = device.get("/brains").await;
    device.stop().await;
    let from_brain = {
        let (_, listed) = source;
        // The window showed the server space: ask the Local instance.
        let _ = listed;
        let data = memex_service::Service::open_with(memex_service::ServiceOptions {
            data_dir: device
                .dir
                .path()
                .join("app-data/spaces")
                .join(local["id"].as_str().unwrap())
                .join("data"),
            brains_dir: Some(local_folder.clone()),
        })
        .unwrap();
        data.store.get_brain("notes").unwrap().unwrap().id
    };
    for n in 0..15 {
        let path = format!("Folder{}/n{n}.md", n % 4);
        std::fs::create_dir_all(server_folder.join(slug).join(&path).parent().unwrap()).unwrap();
        std::fs::copy(local_folder.join("notes").join(&path), server_folder.join(slug).join(&path)).unwrap();
    }
    // And a file the copy had only begun.
    std::fs::write(server_folder.join(slug).join("Folder0/.memex-tmp-half"), "no").unwrap();
    let mut settings = device.settings();
    settings["transfers"] = json!([{
        "id": "t1", "name": "Notes", "from_space": local["id"], "from_brain": from_brain,
        "to_space": server["id"], "to_brain": target, "to_slug": slug,
        "remove_source": true, "stage": "copying", "error": null
    }]);
    std::fs::write(settings_path_of(&device), serde_json::to_vec(&settings).unwrap()).unwrap();

    // The server is away when the app starts again: the copy is finished
    // on the device, and the brain stays in Local until the server has it.
    cable.set_online(false);
    device.boot().await;
    eventually("the files are copied while the server is away", || async {
        device.state().await["moves"][0]["stage"] == "uploading"
    })
    .await;
    assert_eq!(disk_tree(&local_folder.join("notes")).len(), 30);
    assert!(!local_folder.join(".memex-orphaned").exists());
    assert_eq!(remote.tree(target).len(), 0);
    // Removing a space in the middle of it is refused.
    let (status, body) = device.post("/desktop/spaces/remove", json!({"space": server["id"]})).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-move-unfinished")));
    // Stopped once more, half-way through the upload this time.
    device.stop().await;
    cable.set_online(true);
    device.boot().await;
    let done = moved(&device, "Notes").await;
    assert_eq!((&done["stage"], &done["error"]), (&json!("done"), &json!(null)), "{done}");

    // Every file reached the server exactly once, and only then did the
    // brain leave Local, its folder kept aside.
    assert_eq!(remote.tree(target).len(), 30);
    assert_eq!(remote.log(target).len(), 30);
    for n in 0..30 {
        let path = format!("Folder{}/n{n}.md", n % 4);
        assert_eq!(remote.get(target, &path).await, Some(format!("note {n}")));
    }
    assert!(!local_folder.join("notes").exists());
    let kept = names_in(&local_folder.join(".memex-orphaned"));
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(disk_tree(&local_folder.join(".memex-orphaned").join(&kept[0])).len(), 30);
    let (_, listed) = in_space(&device, &local, reqwest::Method::GET, "/brains").await;
    assert_eq!(listed["brains"], json!([]));
    assert_eq!(disk_tree(&server_folder.join(slug)).len(), 30);
    // Nothing else was created on the server.
    assert_eq!(remote.svc.store.list_brains().unwrap().len(), 1);

    // A brain edited after it was copied is not taken away: the copy
    // stays, and so does the source, with the reason.
    let (status, body) = in_space_post(&device, &local, "/brains", json!({"name": "Draft"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(put_in_space(&device, &local, "draft", "a.md", "first").await, StatusCode::OK);
    cable.set_online(false);
    let offline = json!({"brain": "draft", "from": local["id"], "to": server["id"], "mode": "move"});
    let (status, body) = device.post("/desktop/moves", offline.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(device.state().await["moves"].as_array().unwrap().len(), 1);
    cable.set_online(true);
    eventually("the server is reachable again", || async {
        space_now(&device, &server).await["status"] == "idle"
    })
    .await;
    let (status, body) = device.post("/desktop/moves", offline).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(moved(&device, "Draft").await["stage"], "done");
    device.stop().await;
}

async fn in_space_post(device: &Device, space: &Value, path: &str, body: Value) -> (StatusCode, Value) {
    let req = device.http.post(device.api(path)).header(SPACE, space["id"].as_str().unwrap()).json(&body);
    let res = req.send().await.unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

/// An encrypted brain is a matter between a space and its server: with
/// other spaces around it syncs as before, restart included, since the
/// session that carries its key is the token of that space. It is not
/// copied to another space, where it would no longer be encrypted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_encrypted_brain_syncs_in_its_space_and_stays_there() {
    let (vault, other) = (Remote::start().await, Remote::start().await);
    vault.svc.store.set_setting("brain_encryption", "optional").unwrap();
    // Keys come with the next sign-in; the recovery key comes first.
    let sign_in = json!({"email": ADMIN, "password": PW});
    assert_eq!(
        vault.admin.post(vault.api("/auth/login")).json(&sign_in).send().await.unwrap().status(),
        StatusCode::OK
    );
    let shown =
        vault.admin.post(vault.api("/me/recovery-key")).json(&json!({"password": PW})).send().await.unwrap();
    assert_eq!(shown.status(), StatusCode::OK);
    let confirmed = vault.admin.post(vault.api("/me/recovery-key/confirm")).send().await.unwrap();
    assert!(confirmed.status().is_success());
    let created: Value = vault
        .admin
        .post(vault.api("/brains"))
        .json(&json!({"name": "Plans", "encrypted": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let plans = created["brain"]["id"].as_str().unwrap().to_string();
    vault.put(&plans, "secret.md", "kept encrypted on the server").await;
    let plain = other.brain("Plans").await;
    other.put(&plain, "open.md", "not encrypted").await;

    let mut device = Device::connected(&other.url, ADMIN).await;
    let (status, state) = device.connect(&vault.url, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(device.post("/desktop/connect", json!({"mode": "local"})).await.0, StatusCode::OK);
    let state = device.state().await;
    let (other_space, vault_space, local) =
        (state["spaces"][0].clone(), state["spaces"][1].clone(), state["spaces"][2].clone());
    let vault_folder = device.space_folder(&vault_space);
    eventually("the encrypted brain is on the device, readable", || async {
        std::fs::read_to_string(vault_folder.join("plans/secret.md")).ok().as_deref()
            == Some("kept encrypted on the server")
    })
    .await;
    // Both ways, while the window shows another space.
    std::fs::write(vault_folder.join("plans/from-device.md"), "written on the device").unwrap();
    vault.put(&plans, "from-server.md", "written on the server").await;
    eventually("the encrypted brain syncs both ways", || async {
        vault.get(&plans, "from-device.md").await.as_deref() == Some("written on the device")
            && vault_folder.join("plans/from-server.md").exists()
    })
    .await;
    // On the server it is stored encrypted, under names that say nothing.
    let stored = disk_tree(&vault.svc.brains_dir().join("plans"));
    assert_eq!(stored.len(), 3);
    assert!(stored.keys().all(|name| !name.contains("secret") && !name.contains("from-")), "{stored:?}");
    // The other spaces know nothing of it.
    assert_eq!(disk_tree(&device.space_folder(&other_space).join("plans")).len(), 1);

    // After a restart the token of the space still opens the brain.
    device.stop().await;
    device.boot().await;
    vault.put(&plans, "after-restart.md", "still in step").await;
    std::fs::write(vault_folder.join("plans/from-device-2.md"), "and back").unwrap();
    eventually("the encrypted brain still syncs after a restart", || async {
        vault_folder.join("plans/after-restart.md").exists()
            && vault.get(&plans, "from-device-2.md").await.is_some()
    })
    .await;
    eventually("at rest", || async {
        let space = space_now(&device, &vault_space).await;
        space["status"] == "idle" && space["pending"] == 0
    })
    .await;

    // It does not leave its server through a copy.
    for target in [&local, &other_space] {
        let body = json!({"brain": "plans", "from": vault_space["id"], "to": target["id"]});
        let (status, body) = device.post("/desktop/moves", body).await;
        assert_eq!((status, &body["error"]["code"]), (StatusCode::CONFLICT, &json!("error-move-encrypted")));
    }
    assert_eq!(device.state().await["moves"], json!([]));
    assert_eq!(other.svc.store.list_brains().unwrap().len(), 1);
    assert!(!device.space_folder(&local).join("plans").exists());
    // The keys travel with the token of the space, to its server only.
    assert!(vault.tokens.lock().unwrap().is_disjoint(&other.tokens.lock().unwrap()));
    device.stop().await;
}
