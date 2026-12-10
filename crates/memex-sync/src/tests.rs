use crate::client::{NoteKind, Quarantine, SyncClient, Transport, NETWORK_ERROR};
use crate::protocol::*;
use crate::server;
use memex_core::{Level, Principal, Result, Role, User, Via};
use memex_service::{Service, WriteMode};
use std::path::Path;
use std::sync::Arc;

/// Calls the server functions directly: same code path as the HTTP routes,
/// minus HTTP.
struct Direct {
    svc: Arc<Service>,
    who: Principal,
    brain: String,
}

impl Transport for Direct {
    fn snapshot(&self) -> Result<Snapshot> {
        server::snapshot(&self.svc, &self.who, &self.brain)
    }
    fn changes(&self, since: i64) -> Result<ChangesPage> {
        server::changes(&self.svc, &self.who, &self.brain, since, 1000)
    }
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        server::blob(&self.svc, &self.who, &self.brain, path, hash)
    }
    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        // Round-trip through JSON to exercise the wire format.
        let req: PushRequest = serde_json::from_str(&serde_json::to_string(req).unwrap()).unwrap();
        let res = server::push(&self.svc, &self.who, &self.brain, &req)?;
        Ok(serde_json::from_str(&serde_json::to_string(&res).unwrap()).unwrap())
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.svc.rename(&self.who, &self.brain, from, to)
    }
}

struct Env {
    dir: tempfile::TempDir,
    svc: Arc<Service>,
    admin: Principal,
    brain: String,
}

fn user(svc: &Service, name: &str, role: Role) -> Principal {
    let u = User {
        id: memex_core::new_id(),
        email: format!("{name}@example.test"),
        name: name.into(),
        role,
        locale: "en".into(),
        disabled: false,
        created_at: 0,
    };
    svc.store.create_user(&u, "x").unwrap();
    Principal {
        user_id: u.id,
        user_name: u.name,
        role,
        via: Via::Sync,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    }
}

/// A scratch directory. These tests write and flush thousands of small
/// files; on a memory-backed file system that takes seconds, not minutes.
fn scratch() -> tempfile::TempDir {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        tempfile::tempdir_in(shm).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

fn env() -> Env {
    let dir = scratch();
    let svc = Arc::new(Service::open(&dir.path().join("server")).unwrap());
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&Principal { via: Via::Web, ..admin.clone() }, "Agence").unwrap().id;
    Env { dir, svc, admin, brain }
}

impl Env {
    fn device(&self, name: &str, who: &Principal) -> SyncClient<Direct> {
        let t = Direct { svc: self.svc.clone(), who: who.clone(), brain: self.brain.clone() };
        let mut c = SyncClient::new(
            t,
            &self.dir.path().join(name),
            &self.dir.path().join(format!("{name}.state.json")),
        )
        .unwrap();
        c.device_id = name.to_string();
        c
    }
    fn local(&self, device: &str, path: &str) -> std::path::PathBuf {
        self.dir.path().join(device).join(path)
    }
    fn write_local(&self, device: &str, path: &str, text: &str) {
        let p = self.local(device, path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn read_local(&self, device: &str, path: &str) -> Option<String> {
        std::fs::read_to_string(self.local(device, path)).ok()
    }
    fn server_put(&self, path: &str, text: &str) {
        self.svc
            .write(&self.admin, &self.brain, path, text.as_bytes().to_vec(), WriteMode::Overwrite)
            .unwrap();
    }
    fn server_get(&self, path: &str) -> Option<String> {
        self.svc.read(&self.admin, &self.brain, path).ok().map(|f| String::from_utf8(f.bytes).unwrap())
    }
}

fn files_in(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out.sort();
    out
}

#[test]
fn two_devices_converge() {
    let e = env();
    e.server_put("Clients/brief.md", "v1");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));

    let r = a.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.downloaded, vec!["Clients/brief.md"]);
    b.sync_once().unwrap();

    // A creates and edits; B receives.
    e.write_local("a", "Clients/brief.md", "v2 from a");
    e.write_local("a", "Notes/new.md", "new");
    let r = a.sync_once().unwrap();
    assert_eq!(r.uploaded, vec!["Clients/brief.md", "Notes/new.md"]);
    let r = b.sync_once().unwrap();
    assert!(!r.full);
    assert_eq!(r.downloaded, vec!["Clients/brief.md", "Notes/new.md"]);
    assert_eq!(e.read_local("b", "Clients/brief.md").as_deref(), Some("v2 from a"));

    // B deletes; A loses the file and its now-empty folder.
    std::fs::remove_file(e.local("b", "Notes/new.md")).unwrap();
    assert_eq!(b.sync_once().unwrap().deleted_remotely, vec!["Notes/new.md"]);
    assert_eq!(a.sync_once().unwrap().deleted_locally, vec!["Notes/new.md"]);
    assert!(!e.local("a", "Notes").exists());
    assert!(e.server_get("Notes/new.md").is_none());

    // Nothing left to do on either side.
    assert!(a.sync_once().unwrap().is_noop());
    assert!(b.sync_once().unwrap().is_noop());
    assert_eq!(files_in(&e.dir.path().join("a")), files_in(&e.dir.path().join("b")));
    assert_eq!(e.svc.store.list_devices(&e.admin.user_id).unwrap().len(), 2);
    // Sync writes are attributed to the sync interface.
    assert_eq!(e.svc.history(&e.admin, &e.brain, "Clients/brief.md", 1).unwrap()[0].via, "sync");
}

#[test]
fn concurrent_edits_merge_then_conflict() {
    let e = env();
    e.server_put("n.md", "# T\n\none\n\ntwo\n\nthree\n");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    // Disjoint edits, offline on both sides.
    e.write_local("a", "n.md", "# T\n\none (a)\n\ntwo\n\nthree\n");
    e.write_local("b", "n.md", "# T\n\none\n\ntwo\n\nthree (b)\n");
    a.sync_once().unwrap();
    let r = b.sync_once().unwrap();
    assert_eq!(r.merged, vec!["n.md"]);
    let merged = "# T\n\none (a)\n\ntwo\n\nthree (b)\n";
    assert_eq!(e.read_local("b", "n.md").as_deref(), Some(merged));
    a.sync_once().unwrap();
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some(merged));

    // Overlapping edits: the first to sync wins the path, the other gets a
    // conflict copy; nobody loses text.
    e.write_local("a", "n.md", "# T\n\nALPHA\n\ntwo\n\nthree (b)\n");
    e.write_local("b", "n.md", "# T\n\nBETA\n\ntwo\n\nthree (b)\n");
    a.sync_once().unwrap();
    let r = b.sync_once().unwrap();
    assert_eq!(r.conflicts.len(), 1);
    let (path, copy) = &r.conflicts[0];
    assert_eq!(path, "n.md");
    assert!(copy.starts_with("n (conflict admin "), "{copy}");
    assert!(e.read_local("b", "n.md").unwrap().contains("ALPHA"));
    assert!(e.read_local("b", copy).unwrap().contains("BETA"));
    let r = a.sync_once().unwrap();
    assert_eq!(&r.downloaded, &vec![copy.clone()]);
    assert!(b.sync_once().unwrap().is_noop());
    assert_eq!(files_in(&e.dir.path().join("a")), files_in(&e.dir.path().join("b")));
}

#[test]
fn delete_versus_edit_keeps_the_edit() {
    let e = env();
    e.server_put("a.md", "v1");
    e.server_put("b.md", "v1");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    // A deletes a.md while B edits it: the edit survives and comes back to A.
    std::fs::remove_file(e.local("a", "a.md")).unwrap();
    e.write_local("b", "a.md", "v2 from b");
    b.sync_once().unwrap();
    let r = a.sync_once().unwrap();
    assert!(r.deleted_remotely.is_empty());
    assert_eq!(e.read_local("a", "a.md").as_deref(), Some("v2 from b"));

    // B deletes b.md on the server first, A edited it offline: A's edit is
    // pushed back as a new file.
    std::fs::remove_file(e.local("b", "b.md")).unwrap();
    b.sync_once().unwrap();
    e.write_local("a", "b.md", "v2 from a");
    a.sync_once().unwrap();
    assert_eq!(e.server_get("b.md").as_deref(), Some("v2 from a"));
    b.sync_once().unwrap();
    assert_eq!(e.read_local("b", "b.md").as_deref(), Some("v2 from a"));
}

#[test]
fn a_device_only_gets_what_its_user_may_read() {
    let e = env();
    e.server_put("Clients/a.md", "a");
    e.server_put("Finance/secret.md", "secret");
    let guest = user(&e.svc, "guest", Role::Guest);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    e.svc.set_grant(&web_admin, &e.brain, "Clients", &guest.user_id, Level::Read).unwrap();
    let g = e.device("g", &guest);
    g.sync_once().unwrap();
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md"]);

    // Changes outside its folders are invisible, but the cursor still moves.
    e.server_put("Finance/secret.md", "secret 2");
    let before = g.state().cursor;
    assert!(g.sync_once().unwrap().is_noop());
    assert!(g.state().cursor > before);

    // A read-only device cannot push: the server refuses, the file stays local.
    e.write_local("g", "Clients/a.md", "hacked");
    e.write_local("g", "Finance/x.md", "x");
    let r = g.sync_once().unwrap();
    assert_eq!(r.errors.len(), 2, "{r:?}");
    assert_eq!(e.server_get("Clients/a.md").as_deref(), Some("a"));
    assert!(e.server_get("Finance/x.md").is_none());
    std::fs::remove_file(e.local("g", "Finance/x.md")).unwrap();
    e.write_local("g", "Clients/a.md", "a");

    // Access widened: a new snapshot brings the newly visible folder.
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::Read).unwrap();
    let r = g.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.downloaded, vec!["Finance/secret.md"]);

    // Access revoked: the local copy of that folder is purged.
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::None).unwrap();
    let r = g.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.deleted_locally, vec!["Finance/secret.md"]);
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md"]);
    // …and old content cannot be fetched by hash any more.
    let t = Direct { svc: e.svc.clone(), who: guest.clone(), brain: e.brain.clone() };
    let hash = memex_core::content_hash(b"secret 2");
    assert!(t.blob("Finance/secret.md", &hash).is_err());
}

#[test]
fn server_side_moves_and_binary_files() {
    let e = env();
    e.server_put("Old/a.md", "a");
    e.svc.write(&e.admin, &e.brain, "img.bin", vec![0, 159, 146, 150, 255], WriteMode::Overwrite).unwrap();
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    assert_eq!(std::fs::read(e.local("a", "img.bin")).unwrap(), vec![0, 159, 146, 150, 255]);

    e.svc.rename(&e.admin, &e.brain, "Old", "New").unwrap();
    // The rename is applied as a local move: nothing is downloaded again.
    let r = a.sync_once().unwrap();
    assert_eq!(r.moved, vec![("Old/a.md".to_string(), "New/a.md".to_string())]);
    assert!(r.downloaded.is_empty() && r.deleted_locally.is_empty(), "{r:?}");
    assert_eq!(files_in(&e.dir.path().join("a")), vec!["New/a.md", "img.bin"]);

    // Binary files never merge: concurrent changes produce a conflict copy.
    std::fs::write(e.local("a", "img.bin"), [1, 2, 3]).unwrap();
    e.svc.write(&e.admin, &e.brain, "img.bin", vec![9, 9], WriteMode::Overwrite).unwrap();
    let r = a.sync_once().unwrap();
    assert_eq!(r.conflicts.len(), 1);
    assert_eq!(std::fs::read(e.local("a", "img.bin")).unwrap(), vec![9, 9]);
    assert_eq!(std::fs::read(e.local("a", &r.conflicts[0].1)).unwrap(), vec![1, 2, 3]);
}

/// A server that announces whatever names it is given, and serves `x` for
/// each of them.
struct Evil(Vec<&'static str>);

impl Transport for Evil {
    fn snapshot(&self) -> Result<Snapshot> {
        Ok(Snapshot {
            protocol: 1,
            seq: 1,
            scope: "s".into(),
            roots: vec![],
            files: self
                .0
                .iter()
                .map(|path| FileEntry::new(path, &memex_core::content_hash(b"x"), 1))
                .collect(),
            access: vec![],
        })
    }
    fn changes(&self, _: i64) -> Result<ChangesPage> {
        Ok(ChangesPage { scope: "s".into(), changes: vec![], cursor: 1, more: false })
    }
    fn blob(&self, _: &str, _: &str) -> Result<Vec<u8>> {
        Ok(b"x".to_vec())
    }
    fn push(&self, _: &PushRequest) -> Result<PushResponse> {
        Ok(PushResponse { results: vec![], seq: 1 })
    }
}

#[test]
fn hostile_server_cannot_write_outside_the_folder() {
    // Names that leave the folder on one platform or another (`D:x` and
    // `C:x` do on Windows), or that Windows reads as a device.
    let hostile = [
        "../escaped.md",
        "a/../../escaped.md",
        "/escaped.md/..",
        "D:evil/x.dll",
        "C:name",
        "NUL.md",
        "dir/con",
        "a\\..\\..\\escaped.md",
        "what?.md",
    ];
    let mut announced = hostile.to_vec();
    announced.push("fine/note.md");
    let dir = tempfile::tempdir().unwrap();
    let c =
        SyncClient::new(Evil(announced), &dir.path().join("local"), &dir.path().join("state.json")).unwrap();
    // The pass is not given up: what can be synced is, the rest is named.
    let report = c.sync_once().unwrap();
    assert_eq!(report.downloaded, ["fine/note.md"]);
    let mut refused: Vec<&str> = report.errors.iter().map(|(path, _)| path.as_str()).collect();
    refused.sort();
    let mut expected = hostile.to_vec();
    expected.sort();
    assert_eq!(refused, expected);
    assert!(report.errors.iter().all(|(_, code)| code == "error-path-invalid"));
    // Nothing but the one valid file exists, inside or outside the folder.
    assert_eq!(files_in(dir.path()), ["local/fine/note.md", "state.json"]);
    assert!(c.state().files.keys().eq(["fine/note.md"]));
    // The next pass says the same and writes nothing more.
    let again = c.sync_once().unwrap();
    assert!(again.downloaded.is_empty());
    assert_eq!(files_in(dir.path()), ["local/fine/note.md", "state.json"]);
}

/// A replica made by a version that allowed more characters holds, and
/// tracks, a file whose name is refused now. It must not be taken for a
/// local deletion (which would delete it on the server), nor touched.
#[cfg(unix)]
#[test]
fn a_file_synced_under_a_name_refused_since_is_left_alone_and_reported() {
    /// Counts what is pushed.
    struct Watching {
        inner: Direct,
        pushed: std::sync::Mutex<Vec<String>>,
    }
    impl Transport for Watching {
        fn snapshot(&self) -> Result<Snapshot> {
            self.inner.snapshot()
        }
        fn changes(&self, since: i64) -> Result<ChangesPage> {
            self.inner.changes(since)
        }
        fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
            self.inner.blob(path, hash)
        }
        fn push(&self, req: &PushRequest) -> Result<PushResponse> {
            self.pushed.lock().unwrap().extend(req.ops.iter().map(|op| op.path().to_string()));
            self.inner.push(req)
        }
    }
    let e = env();
    e.server_put("ok.md", "fine");
    let transport = Watching {
        inner: Direct { svc: e.svc.clone(), who: e.admin.clone(), brain: e.brain.clone() },
        pushed: Default::default(),
    };
    let a = SyncClient::new(transport, &e.dir.path().join("a"), &e.dir.path().join("a.state.json")).unwrap();
    a.sync_once().unwrap();

    // As the older version left things: the file on disk, and tracked.
    for name in ["Meeting: plan.md", "old/what?.md"] {
        e.write_local("a", name, "kept");
    }
    let state_path = e.dir.path().join("a.state.json");
    let mut state: serde_json::Value = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    for name in ["Meeting: plan.md", "old/what?.md"] {
        state["files"][name] = memex_core::content_hash(b"kept").into();
    }
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();

    let report = a.sync_once().unwrap();
    assert!(a.transport().pushed.lock().unwrap().is_empty(), "nothing is pushed for such a file");
    assert!(report.deleted_remotely.is_empty() && report.deleted_locally.is_empty(), "{report:?}");
    assert_eq!(
        report.errors,
        [
            ("Meeting: plan.md".to_string(), "error-path-invalid".to_string()),
            ("old/what?.md".to_string(), "error-path-invalid".to_string()),
        ]
    );
    assert_eq!(report.pending, 0);
    assert_eq!(a.local_status().unwrap().pending, 0);
    for name in ["Meeting: plan.md", "old/what?.md"] {
        assert_eq!(e.read_local("a", name).as_deref(), Some("kept"));
    }
    assert!(a.state().files.keys().eq(["ok.md"]));
    // Renamed, it syncs like any file.
    std::fs::rename(e.local("a", "Meeting: plan.md"), e.local("a", "Meeting - plan.md")).unwrap();
    let report = a.sync_once().unwrap();
    assert_eq!(report.uploaded, ["Meeting - plan.md"]);
    assert_eq!(e.server_get("Meeting - plan.md").as_deref(), Some("kept"));
}

/// A download goes to the disk piece by piece, and stops at the size of the
/// largest file a brain accepts.
#[test]
fn downloads_are_streamed_and_bounded() {
    use crate::client::BlobSink;
    /// Serves `size(path)` bytes in pieces of 64 KiB; never as one buffer.
    struct Streaming;
    fn size(path: &str) -> usize {
        match path {
            "gone/endless.bin" => usize::MAX,
            _ => 300_000,
        }
    }
    impl Transport for Streaming {
        fn snapshot(&self) -> Result<Snapshot> {
            let hash = memex_core::content_hash(&vec![7u8; 300_000]);
            Ok(Snapshot {
                protocol: 1,
                seq: 1,
                scope: "s".into(),
                roots: vec![],
                files: ["a/first.bin", "gone/endless.bin", "z-last.bin"]
                    .iter()
                    .map(|path| FileEntry::new(path, &hash, 300_000))
                    .collect(),
                access: vec![],
            })
        }
        fn changes(&self, _: i64) -> Result<ChangesPage> {
            Ok(ChangesPage { scope: "s".into(), changes: vec![], cursor: 1, more: false })
        }
        fn blob(&self, path: &str, _: &str) -> Result<Vec<u8>> {
            panic!("{path} was asked for as one buffer")
        }
        fn blob_to(&self, path: &str, _: &str, out: &mut dyn BlobSink) -> Result<()> {
            let mut left = size(path);
            while left > 0 {
                let piece = left.min(64 * 1024);
                out.put(&vec![7u8; piece])?;
                left -= piece;
            }
            Ok(())
        }
        fn push(&self, _: &PushRequest) -> Result<PushResponse> {
            Ok(PushResponse { results: vec![], seq: 1 })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut c =
        SyncClient::new(Streaming, &dir.path().join("local"), &dir.path().join("state.json")).unwrap();
    c.set_max_download(1024 * 1024);
    // A folder of the user's, empty: not theirs to lose over a download.
    std::fs::create_dir_all(dir.path().join("local/mine")).unwrap();
    let report = c.sync_once().unwrap();
    // The endless one is cut off, left out and named; the others arrive.
    assert_eq!(report.downloaded, ["a/first.bin", "z-last.bin"]);
    assert_eq!(report.errors, [("gone/endless.bin".to_string(), "error-too-large".to_string())]);
    assert_eq!(files_in(&dir.path().join("local")), ["a/first.bin", "z-last.bin"]);
    let hash = memex_core::content_hash(&vec![7u8; 300_000]);
    assert_eq!(report.tree.get("a/first.bin"), Some(&hash));
    assert_eq!(std::fs::metadata(dir.path().join("local/z-last.bin")).unwrap().len(), 300_000);
    assert!(!c.state().files.contains_key("gone/endless.bin"));
    // The folder made for the file that never came is gone with it.
    assert!(!dir.path().join("local/gone").exists());
    assert!(dir.path().join("local/mine").is_dir());
}

// ----- renames ------------------------------------------------------------

/// `(op, path)` of every change recorded on the server, oldest first.
fn server_log(e: &Env) -> Vec<(String, String, Option<String>)> {
    e.svc
        .store
        .changes_since(&e.brain, 0, 100_000)
        .unwrap()
        .into_iter()
        .map(|c| (c.op.as_str().to_string(), c.path, c.commit_oid))
        .collect()
}

fn tree_of(root: &Path) -> Vec<(String, String)> {
    files_in(root)
        .into_iter()
        .map(|p| {
            let hash = memex_core::content_hash(&std::fs::read(root.join(&p)).unwrap());
            (p, hash)
        })
        .collect()
}

fn server_tree(e: &Env) -> Vec<(String, String)> {
    e.svc.store.list_files(&e.brain).unwrap().into_iter().map(|f| (f.path, f.hash)).collect()
}

/// Syncs both devices until neither has anything left to do.
fn settle(a: &SyncClient<Direct>, b: &SyncClient<Direct>) {
    for _ in 0..8 {
        let (ra, rb) = (a.sync_once().unwrap(), b.sync_once().unwrap());
        if ra.is_noop() && rb.is_noop() {
            return;
        }
    }
    panic!("devices keep exchanging changes");
}

#[test]
fn a_local_rename_is_a_move_on_the_server() {
    let e = env();
    e.server_put("Notes/a.md", "content of a");
    e.server_put("Dir/one.md", "one");
    e.server_put("Dir/sub/two.md", "two");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();
    let before = server_log(&e).len();

    // A file renamed on disk.
    std::fs::rename(e.local("a", "Notes/a.md"), e.local("a", "Notes/b.md")).unwrap();
    let r = a.sync_once().unwrap();
    assert_eq!(r.renamed, vec![("Notes/a.md".to_string(), "Notes/b.md".to_string())]);
    assert!(r.uploaded.is_empty() && r.deleted_remotely.is_empty(), "{r:?}");
    let log = server_log(&e);
    // One commit holding the delete and the put: a move, not a re-upload.
    assert_eq!(log.len(), before + 2);
    assert_eq!(log[before].2, log[before + 1].2);
    assert_eq!((log[before].0.as_str(), log[before + 1].0.as_str()), ("delete", "put"));

    // The other device follows with a local move.
    let r = b.sync_once().unwrap();
    assert_eq!(r.moved, vec![("Notes/a.md".to_string(), "Notes/b.md".to_string())]);
    assert!(r.downloaded.is_empty());

    // A whole folder: one move on the server.
    let before = server_log(&e).len();
    std::fs::rename(e.local("a", "Dir"), e.local("a", "Renamed")).unwrap();
    let r = a.sync_once().unwrap();
    assert_eq!(r.renamed.len(), 2, "{r:?}");
    let log = server_log(&e);
    assert_eq!(log.len(), before + 4);
    assert!(log[before..].iter().all(|c| c.2 == log[before].2), "a single commit");
    let r = b.sync_once().unwrap();
    assert_eq!(r.moved.len(), 2);
    settle(&a, &b);
    assert_eq!(tree_of(&e.dir.path().join("a")), tree_of(&e.dir.path().join("b")));
    assert_eq!(tree_of(&e.dir.path().join("a")), server_tree(&e));
    assert_eq!(files_in(&e.dir.path().join("b")), vec!["Notes/b.md", "Renamed/one.md", "Renamed/sub/two.md"]);
}

#[test]
fn a_rename_that_the_server_refuses_falls_back_to_delete_and_put() {
    let e = env();
    e.server_put("a.md", "same");
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    // The destination appears on the server first: the move is refused.
    e.server_put("b.md", "taken");
    std::fs::rename(e.local("a", "a.md"), e.local("a", "b.md")).unwrap();
    // Seen by the pull first, `b.md` is a both-sides change: the push settles it.
    a.sync_once().unwrap();
    a.sync_once().unwrap();
    assert!(e.server_get("a.md").is_none());
    let all: Vec<String> = server_tree(&e).into_iter().map(|(p, _)| p).collect();
    assert_eq!(all.len(), 2, "{all:?}");
    let texts: Vec<String> = all.iter().map(|p| e.server_get(p).unwrap()).collect();
    assert!(texts.contains(&"same".to_string()) && texts.contains(&"taken".to_string()));
    assert_eq!(tree_of(&e.dir.path().join("a")), server_tree(&e));
}

#[test]
fn a_remote_rename_carries_unsynced_local_edits_along() {
    let e = env();
    e.server_put("old.md", "# T\n\none\n\ntwo\n");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    std::fs::rename(e.local("a", "old.md"), e.local("a", "new.md")).unwrap();
    e.write_local("b", "old.md", "# T\n\none\n\ntwo (b)\n");
    a.sync_once().unwrap();
    let r = b.sync_once().unwrap();
    assert_eq!(r.moved, vec![("old.md".to_string(), "new.md".to_string())]);
    assert_eq!(r.uploaded, vec!["new.md"]);
    assert!(r.conflicts.is_empty());
    settle(&a, &b);
    assert_eq!(files_in(&e.dir.path().join("a")), vec!["new.md"]);
    assert_eq!(e.read_local("a", "new.md").as_deref(), Some("# T\n\none\n\ntwo (b)\n"));
    assert_eq!(tree_of(&e.dir.path().join("a")), tree_of(&e.dir.path().join("b")));
    assert_eq!(tree_of(&e.dir.path().join("a")), server_tree(&e));
}

// ----- safety invariants --------------------------------------------------

/// Edits a local file while the client downloads its new version, as a
/// user saving at the wrong moment would.
struct Meddler {
    inner: Direct,
    target: std::path::PathBuf,
    text: &'static str,
}

impl Transport for Meddler {
    fn snapshot(&self) -> Result<Snapshot> {
        self.inner.snapshot()
    }
    fn changes(&self, since: i64) -> Result<ChangesPage> {
        self.inner.changes(since)
    }
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        std::fs::write(&self.target, self.text).unwrap();
        self.inner.blob(path, hash)
    }
    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        self.inner.push(req)
    }
}

#[test]
fn a_pull_never_overwrites_or_deletes_a_locally_modified_file() {
    let e = env();
    e.server_put("n.md", "# T\n\none\n\ntwo\n");
    e.server_put("gone.md", "v1");
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();

    // Modified before the pass: the pull leaves both files alone.
    e.write_local("a", "n.md", "# T\n\none\n\ntwo (local)\n");
    e.write_local("a", "gone.md", "v2 local");
    e.server_put("n.md", "# T\n\none (server)\n\ntwo\n");
    e.svc.delete(&e.admin, &e.brain, "gone.md", None).unwrap();
    let r = a.sync_once().unwrap();
    assert!(r.downloaded.is_empty() && r.deleted_locally.is_empty(), "{r:?}");
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some("# T\n\none (server)\n\ntwo (local)\n"));
    assert_eq!(e.server_get("gone.md").as_deref(), Some("v2 local"));

    // Modified during the pass, after the scan: the download is dropped.
    e.server_put("n.md", "server again");
    let meddler = Meddler {
        inner: Direct { svc: e.svc.clone(), who: e.admin.clone(), brain: e.brain.clone() },
        target: e.local("a", "n.md"),
        text: "typed while syncing",
    };
    let m = SyncClient::new(meddler, &e.dir.path().join("a"), &e.dir.path().join("a.state.json")).unwrap();
    // Let the timestamp move even on a coarse clock.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let r = m.sync_once().unwrap();
    assert!(r.downloaded.is_empty(), "{r:?}");
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some("typed while syncing"));

    // The next pass settles it like any concurrent edit: nothing is lost.
    let r = a.sync_once().unwrap();
    assert_eq!(r.conflicts.len(), 1, "{r:?}");
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some("server again"));
    assert_eq!(e.read_local("a", &r.conflicts[0].1).as_deref(), Some("typed while syncing"));
    assert_eq!(a.state().notes.len(), 1);
    assert_eq!(a.state().notes[0].kind, NoteKind::Conflict);
    // The note goes away with the copy.
    std::fs::remove_file(e.local("a", &r.conflicts[0].1)).unwrap();
    a.sync_once().unwrap();
    assert!(a.state().notes.is_empty());

    // A file that appears where a download was about to land, then goes
    // away again: the server's file must still arrive eventually.
    e.server_put("late.md", "from the server");
    let meddler = Meddler {
        inner: Direct { svc: e.svc.clone(), who: e.admin.clone(), brain: e.brain.clone() },
        target: e.local("a", "late.md"),
        text: "appeared during the pass",
    };
    let m = SyncClient::new(meddler, &e.dir.path().join("a"), &e.dir.path().join("a.state.json")).unwrap();
    let cursor = a.state().cursor;
    m.sync_once().unwrap();
    assert_eq!(e.read_local("a", "late.md").as_deref(), Some("appeared during the pass"));
    assert_eq!(a.state().cursor, cursor, "the change is looked at again");
    std::fs::remove_file(e.local("a", "late.md")).unwrap();
    let r = a.sync_once().unwrap();
    assert!(r.downloaded.contains(&"late.md".to_string()), "{r:?}");
    assert_eq!(e.read_local("a", "late.md").as_deref(), Some("from the server"));
}

#[cfg(unix)]
#[test]
fn nothing_is_written_through_a_symbolic_link() {
    let e = env();
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    let outside = e.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, e.local("a", "link")).unwrap();
    e.server_put("link/note.md", "should not escape");
    e.server_put("ok.md", "fine");
    let r = a.sync_once().unwrap();
    assert_eq!(r.downloaded, vec!["ok.md"]);
    assert_eq!(r.errors, vec![("link/note.md".to_string(), "error-exists".to_string())]);
    assert!(files_in(&outside).is_empty());
}

#[test]
fn ignored_files_are_neither_uploaded_nor_downloaded() {
    let e = env();
    let a = e.device("a", &e.admin);
    e.server_put("draft.tmp", "left by another client");
    e.server_put(".obsidian/app.json", "{}");
    e.write_local("a", ".DS_Store", "x");
    e.write_local("a", ".obsidian/workspace.json", "{}");
    e.write_local("a", "~$doc.docx", "x");
    e.write_local("a", "note.md.swp", "x");
    e.write_local("a", "real.md", "real");
    let r = a.sync_once().unwrap();
    assert_eq!(r.uploaded, vec!["real.md"]);
    assert_eq!(r.downloaded, vec![".obsidian/app.json"]);
    assert!(a.sync_once().unwrap().is_noop());
    // The ignored server file is not taken for a local deletion either.
    assert_eq!(e.server_get("draft.tmp").as_deref(), Some("left by another client"));
    assert!(e.server_get(".DS_Store").is_none());
}

#[test]
fn unchanged_files_are_not_read_again() {
    let e = env();
    e.server_put("a.md", "aaaa");
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    // Old enough for its hash to be trusted.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let set_old = |path: &Path| {
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(old).unwrap();
    };
    set_old(&e.local("a", "a.md"));
    a.sync_once().unwrap();
    assert_eq!(a.state().stat.get("a.md").map(|s| s.size), Some(4));

    // Same size, same timestamp, other content: only reading the file could
    // tell, and the cache says there is no need to.
    std::fs::write(e.local("a", "a.md"), "bbbb").unwrap();
    set_old(&e.local("a", "a.md"));
    assert!(a.sync_once().unwrap().is_noop());
    assert_eq!(e.server_get("a.md").as_deref(), Some("aaaa"));

    // Any visible change is picked up, and a fresh file is not cached yet.
    e.write_local("a", "a.md", "ccccc");
    assert_eq!(a.sync_once().unwrap().uploaded, vec!["a.md"]);
    assert!(!a.state().stat.contains_key("a.md"));
    assert_eq!(a.local_status().unwrap().pending, 0);
    e.write_local("a", "b.md", "new");
    std::fs::remove_file(e.local("a", "a.md")).unwrap();
    assert_eq!(a.local_status().unwrap().pending, 2);
}

#[test]
fn files_over_the_size_limit_stay_local_and_are_reported() {
    let e = env();
    e.server_put("big.bin", "small for now");
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    for name in ["big.bin", "new-big.bin"] {
        let f = std::fs::File::create(e.local("a", name)).unwrap();
        f.set_len(memex_core::MAX_FILE_SIZE + 1).unwrap();
    }
    let r = a.sync_once().unwrap();
    assert!(r.uploaded.is_empty() && r.deleted_remotely.is_empty(), "{r:?}");
    assert_eq!(r.errors.len(), 2);
    assert!(r.errors.iter().all(|(_, code)| code == "error-too-large"));
    assert_eq!(e.server_get("big.bin").as_deref(), Some("small for now"));
    // A newer server version does not replace the large local file.
    e.server_put("big.bin", "v2");
    a.sync_once().unwrap();
    assert_eq!(std::fs::metadata(e.local("a", "big.bin")).unwrap().len(), memex_core::MAX_FILE_SIZE + 1);
}

// ----- rights withdrawn ---------------------------------------------------

impl Env {
    fn guarded_device(&self, name: &str, who: &Principal) -> SyncClient<Direct> {
        let quarantine = Quarantine {
            dir: self.dir.path().join(".memex-orphaned").join(name),
            label: format!(".memex-orphaned/{name}"),
        };
        self.device(name, who).with_quarantine(quarantine)
    }
}

#[test]
fn withdrawn_folders_are_purged_and_unsynced_edits_quarantined() {
    let e = env();
    e.server_put("Clients/a.md", "a");
    e.server_put("Finance/clean.md", "clean");
    e.server_put("Finance/dirty.md", "dirty v1");
    let guest = user(&e.svc, "guest", Role::Guest);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    for folder in ["Clients", "Finance"] {
        e.svc.set_grant(&web_admin, &e.brain, folder, &guest.user_id, Level::Editor).unwrap();
    }
    let g = e.guarded_device("g", &guest);
    let r = g.sync_once().unwrap();
    let access = r.access.unwrap();
    assert_eq!(level_at(&access, "Finance/x.md"), Level::Editor);
    assert_eq!(level_at(&access, "Other/x.md"), Level::None);

    e.write_local("g", "Finance/dirty.md", "dirty v2, never synced");
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::None).unwrap();
    let r = g.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.deleted_locally, vec!["Finance/clean.md"]);
    assert_eq!(r.orphaned.len(), 1);
    assert_eq!(r.orphaned[0].1, ".memex-orphaned/g/Finance/dirty.md");
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md"]);
    let kept = e.dir.path().join(".memex-orphaned/g/Finance/dirty.md");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "dirty v2, never synced");
    assert_eq!(g.state().notes[0].kind, NoteKind::Orphaned);
    // The server never saw the edit, and nothing keeps being retried.
    assert_eq!(e.server_get("Finance/dirty.md").as_deref(), Some("dirty v1"));
    assert!(g.sync_once().unwrap().is_noop());

    // Rights restored: the folder comes back, the quarantine is untouched.
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::Editor).unwrap();
    let r = g.sync_once().unwrap();
    assert_eq!(r.downloaded, vec!["Finance/clean.md", "Finance/dirty.md"]);
    assert_eq!(e.read_local("g", "Finance/dirty.md").as_deref(), Some("dirty v1"));
    assert!(kept.exists());
}

#[test]
fn a_refused_edit_is_rolled_back_and_kept_aside() {
    let e = env();
    e.server_put("Clients/a.md", "a");
    e.server_put("Clients/b.md", "b");
    let guest = user(&e.svc, "guest", Role::Guest);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    e.svc.set_grant(&web_admin, &e.brain, "Clients", &guest.user_id, Level::Read).unwrap();
    let g = e.guarded_device("g", &guest);
    g.sync_once().unwrap();

    e.write_local("g", "Clients/a.md", "edited in a read-only folder");
    e.write_local("g", "Clients/new.md", "created in a read-only folder");
    std::fs::remove_file(e.local("g", "Clients/b.md")).unwrap();
    let r = g.sync_once().unwrap();
    assert_eq!(r.rejected.len(), 3, "{r:?}");
    assert!(r.rejected.iter().all(|x| x.code == "error-forbidden"));
    // The replica shows what the server has…
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md", "Clients/b.md"]);
    assert_eq!(e.read_local("g", "Clients/a.md").as_deref(), Some("a"));
    assert_eq!(e.read_local("g", "Clients/b.md").as_deref(), Some("b"));
    // …and the refused content is kept outside of it.
    let kept = files_in(&e.dir.path().join(".memex-orphaned/g"));
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept[0].starts_with("Clients/a (rejected ") && kept[1].starts_with("Clients/new (rejected "));
    let notes = g.state().notes;
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|n| n.kind == NoteKind::Rejected));
    assert!(g.sync_once().unwrap().is_noop());
    assert_eq!(e.server_get("Clients/a.md").as_deref(), Some("a"));
}

// ----- crash safety -------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    /// The request never reached the server.
    Request,
    /// The server applied the request; the answer never came back.
    Answer,
}

/// Lets `budget` calls through, then fails every call like a dead network.
struct Flaky {
    inner: Direct,
    budget: std::sync::atomic::AtomicIsize,
    lost: Lost,
    tripped: std::sync::atomic::AtomicBool,
}

impl Flaky {
    fn call<R>(&self, f: impl FnOnce(&Direct) -> Result<R>) -> Result<R> {
        use std::sync::atomic::Ordering::SeqCst;
        let left = self.budget.fetch_sub(1, SeqCst);
        if left > 0 {
            return f(&self.inner);
        }
        // Only the first failing call can have reached the server.
        if left == 0 && self.lost == Lost::Answer {
            let _ = f(&self.inner);
        }
        self.tripped.store(true, SeqCst);
        Err(memex_core::Error::new(memex_core::ErrorKind::Internal, NETWORK_ERROR, "connection lost"))
    }
}

impl Transport for Flaky {
    fn snapshot(&self) -> Result<Snapshot> {
        self.call(|t| t.snapshot())
    }
    fn changes(&self, since: i64) -> Result<ChangesPage> {
        self.call(|t| t.changes(since))
    }
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        self.call(|t| t.blob(path, hash))
    }
    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        self.call(|t| t.push(req))
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.call(|t| t.rename(from, to))
    }
}

/// Two synced devices, then offline work on both sides that exercises every
/// kind of result: fast-forward, merge, conflict, kept delete, rename,
/// creation and deletion. Device B has already synced its part.
fn diverged() -> (Env, SyncClient<Direct>, SyncClient<Direct>) {
    let e = env();
    e.server_put("merge.md", "# T\n\none\n\ntwo\n\nthree\n");
    e.server_put("clash.md", "# T\n\nshared line\n");
    e.server_put("img.bin", "binary v1");
    e.server_put("old/x.md", "to be renamed");
    e.server_put("kept.md", "v1");
    e.server_put("dropped.md", "v1");
    e.server_put("theirs.md", "v1");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    e.write_local("b", "merge.md", "# T\n\none\n\ntwo\n\nthree (b)\n");
    e.write_local("b", "clash.md", "# T\n\nB's line\n");
    e.write_local("b", "img.bin", "binary from b");
    e.write_local("b", "kept.md", "v2 from b");
    e.write_local("b", "theirs.md", "v2 from b");
    e.write_local("b", "from-b.md", "new on b");
    b.sync_once().unwrap();

    e.write_local("a", "merge.md", "# T\n\none (a)\n\ntwo\n\nthree\n");
    e.write_local("a", "clash.md", "# T\n\nA's line\n");
    e.write_local("a", "img.bin", "binary from a");
    std::fs::rename(e.local("a", "old"), e.local("a", "new")).unwrap();
    std::fs::remove_file(e.local("a", "kept.md")).unwrap();
    std::fs::remove_file(e.local("a", "dropped.md")).unwrap();
    e.write_local("a", "from-a.md", "new on a");
    (e, a, b)
}

fn assert_diverged_outcome(e: &Env, label: &str) {
    let a_tree = tree_of(&e.dir.path().join("a"));
    assert_eq!(a_tree, tree_of(&e.dir.path().join("b")), "{label}: devices differ");
    assert_eq!(a_tree, server_tree(e), "{label}: server differs");
    let paths: Vec<&str> = a_tree.iter().map(|(p, _)| p.as_str()).collect();
    let copies: Vec<&&str> = paths.iter().filter(|p| p.contains("(conflict ")).collect();
    assert_eq!(copies.len(), 2, "{label}: exactly one copy per conflict, got {paths:?}");
    let plain: Vec<&str> = paths.iter().copied().filter(|p| !p.contains("(conflict ")).collect();
    assert_eq!(
        plain,
        vec!["clash.md", "from-a.md", "from-b.md", "img.bin", "kept.md", "merge.md", "new/x.md", "theirs.md"],
        "{label}"
    );
    let read = |p: &str| e.read_local("a", p).unwrap();
    assert_eq!(read("merge.md"), "# T\n\none (a)\n\ntwo\n\nthree (b)\n", "{label}");
    assert_eq!(read("kept.md"), "v2 from b", "{label}");
    assert_eq!(read("theirs.md"), "v2 from b", "{label}");
    assert_eq!(read("new/x.md"), "to be renamed", "{label}");
    // Both sides of each conflict survive.
    let all: Vec<String> = paths.iter().map(|p| read(p)).collect();
    for text in ["# T\n\nA's line\n", "# T\n\nB's line\n", "binary from a", "binary from b"] {
        assert!(all.iter().any(|t| t == text), "{label}: lost {text:?}");
    }
}

#[test]
fn an_interrupted_pass_converges_whatever_the_failure_point() {
    // The reference: no failure at all.
    {
        let (e, a, b) = diverged();
        settle(&a, &b);
        assert_diverged_outcome(&e, "no failure");
    }
    for lost in [Lost::Request, Lost::Answer] {
        for keep_state in [true, false] {
            for budget in 0..200 {
                let (e, a, b) = diverged();
                let state_path = e.dir.path().join("a.state.json");
                let saved = std::fs::read(&state_path).unwrap();
                let flaky = Flaky {
                    inner: Direct { svc: e.svc.clone(), who: e.admin.clone(), brain: e.brain.clone() },
                    budget: budget.into(),
                    lost,
                    tripped: false.into(),
                };
                let mut dying = SyncClient::new(flaky, &e.dir.path().join("a"), &state_path).unwrap();
                dying.device_id = "a".into();
                let result = dying.sync_once();
                let tripped = dying.transport().tripped.load(std::sync::atomic::Ordering::SeqCst);
                assert_eq!(result.is_err(), tripped);
                if !keep_state {
                    // The process died before saving anything.
                    std::fs::write(&state_path, &saved).unwrap();
                }
                settle(&a, &b);
                assert_diverged_outcome(
                    &e,
                    &format!("{lost:?} lost after {budget} calls, state kept: {keep_state}"),
                );
                if !tripped {
                    // The budget covers a whole pass: every failure point was tried.
                    assert!(budget > 5);
                    break;
                }
                assert!(budget < 199, "the pass never completes");
            }
        }
    }
}

#[test]
fn a_truncated_state_file_is_no_state() {
    let (e, a, b) = diverged();
    settle(&a, &b);
    let before = tree_of(&e.dir.path().join("a"));
    let changes = server_log(&e).len();
    // An unsynced edit made before the state is lost must survive too.
    e.write_local("a", "from-a.md", "new on a, edited");
    std::fs::write(e.dir.path().join("a.state.json"), b"").unwrap();
    assert_eq!(a.state(), Default::default());
    let r = a.sync_once().unwrap();
    assert!(r.full);
    assert!(
        r.downloaded.is_empty() && r.deleted_locally.is_empty() && r.deleted_remotely.is_empty(),
        "{r:?}"
    );
    settle(&a, &b);
    // Without a base the edit cannot be told from a concurrent one: it is
    // kept as a single conflict copy, and nothing else moved.
    let after = tree_of(&e.dir.path().join("a"));
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(server_log(&e).len(), changes + 1);
    assert!(after.iter().any(|(p, _)| e.read_local("a", p).as_deref() == Some("new on a, edited")));
    assert_eq!(after, tree_of(&e.dir.path().join("b")));
    assert_eq!(after, server_tree(&e));

    // Losing the state again changes nothing more.
    std::fs::write(e.dir.path().join("a.state.json"), b"{ not json").unwrap();
    assert!(a.sync_once().unwrap().is_noop());
    assert_eq!(server_log(&e).len(), changes + 1);
}

// ----- convergence --------------------------------------------------------

/// Small deterministic generator (xorshift): the test must replay exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            Some(&items[self.below(items.len())])
        }
    }
}

const DIRS: &[&str] = &["", "Notes/", "Notes/deep/", "Clients/"];

fn tokens(text: &str) -> Vec<String> {
    text.split("<<")
        .skip(1)
        .filter_map(|rest| rest.split_once(">>"))
        .map(|(t, _)| format!("<<{t}>>"))
        .collect()
}

/// Random edits, renames and deletes on two devices and on the server, with
/// each device syncing at random moments (long gaps are offline windows).
/// In the end the three trees are identical and no written content is lost.
fn converges(seed: u64, steps: usize) {
    let e = env();
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut counter = 0;
    // Tokens a device removed itself before they could have been synced:
    // deleting or overwriting your own unsynced work is not a sync loss.
    let mut excused: std::collections::BTreeSet<String> = Default::default();
    let mut written: std::collections::BTreeSet<String> = Default::default();
    let mut fresh = |written: &mut std::collections::BTreeSet<String>| {
        counter += 1;
        let token = format!("<<{counter}>>");
        written.insert(token.clone());
        token
    };

    for _ in 0..steps {
        let who = rng.below(3);
        let op = rng.below(10);
        if who < 2 {
            let name = ["a", "b"][who];
            let root = e.dir.path().join(name);
            let existing = files_in(&root);
            match op {
                0 | 1 => {
                    let ext = if rng.below(4) == 0 { "bin" } else { "md" };
                    let path = format!("{}f{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(12));
                    if let Ok(old) = std::fs::read_to_string(root.join(&path)) {
                        excused.extend(tokens(&old));
                    }
                    let token = fresh(&mut written);
                    e.write_local(name, &path, &format!("{token}\n"));
                }
                2..=4 => {
                    if let Some(path) = rng.pick(&existing) {
                        let old = e.read_local(name, path).unwrap();
                        let token = fresh(&mut written);
                        let text = if path.ends_with(".bin") {
                            excused.extend(tokens(&old));
                            format!("{token}\n")
                        } else if rng.below(2) == 0 {
                            format!("{old}{token}\n")
                        } else {
                            format!("{token}\n{old}")
                        };
                        e.write_local(name, path, &text);
                    }
                }
                5 => {
                    if let Some(path) = rng.pick(&existing) {
                        excused.extend(tokens(&e.read_local(name, path).unwrap()));
                        std::fs::remove_file(root.join(path)).unwrap();
                    }
                }
                6 => {
                    if let Some(path) = rng.pick(&existing) {
                        let ext = path.rsplit('.').next().unwrap();
                        let to = format!("{}r{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(12));
                        if !root.join(&to).exists() {
                            std::fs::create_dir_all(root.join(&to).parent().unwrap()).unwrap();
                            std::fs::rename(root.join(path), root.join(&to)).unwrap();
                        }
                    }
                }
                // Syncing less often than editing leaves offline windows.
                _ => {
                    [&a, &b][who].sync_once().unwrap();
                }
            }
        } else {
            let existing: Vec<String> = server_tree(&e).into_iter().map(|(p, _)| p).collect();
            match op {
                0..=2 => {
                    let path = format!("{}f{}.md", DIRS[rng.below(DIRS.len())], rng.below(12));
                    let token = fresh(&mut written);
                    e.server_put(&path, &format!("{token}\n"));
                }
                3 => {
                    if let Some(path) = rng.pick(&existing) {
                        e.svc.delete(&e.admin, &e.brain, path, None).unwrap();
                    }
                }
                4 => {
                    if let Some(path) = rng.pick(&existing) {
                        let ext = path.rsplit('.').next().unwrap();
                        let to = format!("{}s{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(12));
                        let _ = e.svc.rename(&e.admin, &e.brain, path, &to);
                    }
                }
                _ => {}
            }
        }
    }

    settle(&a, &b);
    let tree = tree_of(&e.dir.path().join("a"));
    assert_eq!(tree, tree_of(&e.dir.path().join("b")), "seed {seed}: devices differ");
    assert_eq!(tree, server_tree(&e), "seed {seed}: server differs");
    // A pass after convergence does nothing, on either side.
    let changes = server_log(&e).len();
    assert!(a.sync_once().unwrap().is_noop() && b.sync_once().unwrap().is_noop());
    assert_eq!(server_log(&e).len(), changes);

    // Everything ever written is in a current file (conflict copies
    // included) or in the server's history.
    let mut surviving: std::collections::BTreeSet<String> = Default::default();
    for (path, _) in &tree {
        surviving.extend(tokens(&e.read_local("a", path).unwrap()));
    }
    for c in e.svc.store.changes_since(&e.brain, 0, 100_000).unwrap() {
        if let Some(hash) = &c.hash {
            let bytes = e.svc.read_by_hash(&e.admin, &e.brain, &c.path, hash).unwrap();
            surviving.extend(tokens(&String::from_utf8_lossy(&bytes)));
        }
    }
    let lost: Vec<&String> =
        written.iter().filter(|t| !surviving.contains(*t) && !excused.contains(*t)).collect();
    assert!(lost.is_empty(), "seed {seed}: lost {lost:?}");
}

#[test]
fn random_histories_converge_without_losing_content() {
    for seed in 1..=12 {
        converges(seed, 300);
    }
}

#[test]
fn conflict_copies_are_recognised_by_name() {
    use crate::client::conflict_origin;
    assert_eq!(conflict_origin("plan (conflict Ada 2026-12-03 1432).md").as_deref(), Some("plan.md"));
    assert_eq!(
        conflict_origin("a/b/logo (conflict Ada L. 2026-12-03 1432 2).png").as_deref(),
        Some("a/b/logo.png")
    );
    assert_eq!(conflict_origin("Makefile (conflict Ada 2026-12-03 1432)").as_deref(), Some("Makefile"));
    for other in ["plan.md", "plan (draft).md", "(conflict x).md", "notes on (conflict resolution.md"] {
        assert_eq!(conflict_origin(other), None, "{other}");
    }

    // A copy made for another device shows here too, survives a restart
    // (a new client over the same state) and leaves the list with the file.
    let e = env();
    e.server_put("n.md", "one");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();
    e.write_local("a", "n.md", "from a");
    e.write_local("b", "n.md", "from b");
    a.sync_once().unwrap();
    let copy = b.sync_once().unwrap().conflicts[0].1.clone();
    let r = a.sync_once().unwrap();
    assert_eq!(a.notes(&r.tree), b.state().notes);
    assert_eq!(e.device("a", &e.admin).state().notes[0].conflict_path, copy);
    std::fs::remove_file(e.local("a", &copy)).unwrap();
    assert!(a.notes(&a.local_status().unwrap().tree).is_empty());
}

/// Where anyone can sign up, sync gives an administrator what their
/// grants give, and the scope fingerprint follows the setting so that a
/// replica takes a fresh snapshot when it changes.
#[test]
fn an_administrator_of_an_open_instance_syncs_only_what_is_shared() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let owner = user(&e.svc, "owner", Role::Member);
    let web = Principal { via: Via::Web, ..owner.clone() };
    let theirs = e.svc.create_brain(&web, "Private").unwrap().id;
    for path in ["Journal/secret.md", "Shared/plan.md"] {
        e.svc.write(&web, &theirs, path, b"zebra".to_vec(), WriteMode::Overwrite).unwrap();
    }
    let closed = server::snapshot(&e.svc, &e.admin, &theirs).unwrap();
    assert_eq!(closed.files.len(), 2);
    assert_eq!(closed.access, vec![AccessEntry { path: String::new(), level: Level::Owner }]);

    e.svc.store.set_setting("registration", "open").unwrap();
    let hash = closed.files[0].hash.clone();
    assert!(server::snapshot(&e.svc, &e.admin, &theirs).is_err());
    assert!(server::changes(&e.svc, &e.admin, &theirs, 0, 100).is_err());
    assert!(server::blob(&e.svc, &e.admin, &theirs, "Journal/secret.md", &hash).is_err());
    let push = PushRequest { device_id: None, device_name: None, ops: Vec::new() };
    assert!(server::push(&e.svc, &e.admin, &theirs, &push).is_err());

    e.svc.share_by_email(&web, &theirs, "Shared", "admin@example.test", Level::Read).unwrap();
    let open = server::snapshot(&e.svc, &e.admin, &theirs).unwrap();
    assert_eq!(open.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["Shared/plan.md"]);
    assert_eq!(
        open.access,
        vec![
            AccessEntry { path: String::new(), level: Level::None },
            AccessEntry { path: "Shared".into(), level: Level::Read },
        ]
    );
    assert_ne!(open.scope, closed.scope);
    // The page of changes carries the scope a replica compares.
    assert_eq!(server::changes(&e.svc, &e.admin, &theirs, 0, 100).unwrap().scope, open.scope);

    e.svc.store.set_setting("registration", "closed").unwrap();
    let again = server::snapshot(&e.svc, &e.admin, &theirs).unwrap();
    assert_eq!(again.files.len(), 2);
    assert_ne!(again.scope, open.scope);
}

/// Someone types in the web editor while a device syncs. On the server
/// those saves make one entry of the history; for the device nothing
/// changes: it receives what was saved, and the version it holds stays the
/// base its own edits are merged on, however much was typed since.
#[test]
fn a_device_follows_a_note_being_typed_in_the_editor() {
    let e = env();
    let editor = Principal { via: Via::Web, ..e.admin.clone() };
    let typed = |text: &str| {
        let base = e.svc.stat(&editor, &e.brain, "n.md").unwrap().hash;
        e.svc
            .autosave(
                &editor,
                &e.brain,
                "n.md",
                text.as_bytes().to_vec(),
                WriteMode::Merge { base: Some(base) },
            )
            .unwrap();
    };
    e.svc.write(&editor, &e.brain, "n.md", b"# T\n\none\n\ntwo\n".to_vec(), WriteMode::Create).unwrap();
    let a = e.device("a", &e.admin);

    typed("# T\n\none\n\ntwo, typed\n");
    typed("# T\n\none\n\ntwo, typed more\n");
    assert_eq!(a.sync_once().unwrap().downloaded, vec!["n.md"]);
    let held = "# T\n\none\n\ntwo, typed more\n";
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some(held));

    // The typing goes on, with a pull in the middle of it.
    for i in 0..4 {
        typed(&format!("# T\n\none\n\ntwo, typed {i} times again\n"));
        if i == 1 {
            assert_eq!(a.sync_once().unwrap().downloaded, vec!["n.md"]);
            assert_eq!(
                e.read_local("a", "n.md").as_deref(),
                Some("# T\n\none\n\ntwo, typed 1 times again\n")
            );
        }
    }
    assert_eq!(e.svc.history(&e.admin, &e.brain, "n.md", 50).unwrap().len(), 2, "creation, then one entry");

    // Offline, the device edits another paragraph of what it last pulled.
    e.write_local("a", "n.md", "# T\n\none, from the device\n\ntwo, typed 1 times again\n");
    let r = a.sync_once().unwrap();
    assert_eq!(r.merged, vec!["n.md"], "{r:?}");
    let merged = "# T\n\none, from the device\n\ntwo, typed 3 times again\n";
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some(merged));
    assert_eq!(e.server_get("n.md").as_deref(), Some(merged));
    assert!(a.sync_once().unwrap().is_noop());

    // A device that lost its state and still has a version it was once
    // given is behind, not in conflict.
    let b = e.device("b", &e.admin);
    e.write_local("b", "n.md", held);
    let r = b.sync_once().unwrap();
    assert!(r.conflicts.is_empty(), "{r:?}");
    assert_eq!(e.read_local("b", "n.md").as_deref(), Some(merged));
}

// ----- what a snapshot and the log give away ------------------------------

/// A snapshot does not name the folders its reader is denied, and a device
/// settles all the same: what it held there is removed, and an edit the
/// server never received is refused and kept aside.
#[test]
fn a_denied_folder_is_not_named_and_the_device_still_settles() {
    let e = env();
    e.server_put("Clients/a.md", "a");
    e.server_put("Board/clean.md", "clean");
    e.server_put("Board/dirty.md", "dirty v1");
    e.server_put("Vault/Public/p.md", "p");
    let member = user(&e.svc, "member", Role::Member);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    e.svc.set_grant(&web_admin, &e.brain, "", &member.user_id, Level::Editor).unwrap();
    let m = e.guarded_device("m", &member);
    m.sync_once().unwrap();
    assert_eq!(files_in(&e.dir.path().join("m")).len(), 4);

    e.write_local("m", "Board/dirty.md", "dirty v2, never synced");
    e.svc.set_grant(&web_admin, &e.brain, "Board", &member.user_id, Level::None).unwrap();
    e.svc.set_grant(&web_admin, &e.brain, "Never/Seen", &member.user_id, Level::None).unwrap();
    // Denied, with a readable folder inside: that one names its parent.
    e.svc.set_grant(&web_admin, &e.brain, "Vault", &member.user_id, Level::None).unwrap();
    e.svc.set_grant(&web_admin, &e.brain, "Vault/Public", &member.user_id, Level::Read).unwrap();

    let snap = server::snapshot(&e.svc, &member, &e.brain).unwrap();
    assert_eq!(
        snap.access,
        vec![
            AccessEntry { path: String::new(), level: Level::Editor },
            AccessEntry { path: "Vault".into(), level: Level::None },
            AccessEntry { path: "Vault/Public".into(), level: Level::Read },
        ]
    );
    let told = serde_json::to_string(&snap).unwrap();
    assert!(!told.contains("Board") && !told.contains("Never"), "{told}");
    // The server decides on its own: nothing there is served.
    let hash = memex_core::content_hash(b"clean");
    assert!(server::blob(&e.svc, &member, &e.brain, "Board/clean.md", &hash).is_err());

    let r = m.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.deleted_locally, vec!["Board/clean.md"]);
    assert_eq!(r.rejected.len(), 1, "{r:?}");
    assert_eq!(r.rejected[0].path, "Board/dirty.md");
    assert_eq!(files_in(&e.dir.path().join("m")), vec!["Clients/a.md", "Vault/Public/p.md"]);
    let kept = files_in(&e.dir.path().join(".memex-orphaned/m"));
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].starts_with("Board/dirty (rejected "), "{kept:?}");
    let kept = e.dir.path().join(".memex-orphaned/m").join(&kept[0]);
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "dirty v2, never synced");
    // The server never saw the edit, and nothing keeps being retried.
    assert_eq!(e.server_get("Board/dirty.md").as_deref(), Some("dirty v1"));
    assert!(m.sync_once().unwrap().is_noop());
}

/// Below the owner level the log leaves out the earlier lives of a path.
/// A device that follows it, and one that starts late, both end with the
/// files that exist.
#[test]
fn devices_converge_on_a_log_without_earlier_lives() {
    let e = env();
    let member = user(&e.svc, "member", Role::Member);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    e.svc.set_grant(&web_admin, &e.brain, "", &member.user_id, Level::Editor).unwrap();
    let web = Principal { via: Via::Web, ..e.admin.clone() };
    let follower = e.device("follower", &member);

    e.server_put("moved.md", "moved v1");
    e.server_put("gone.md", "gone");
    e.server_put("reborn.md", "first life");
    e.server_put("kept.md", "kept v1");
    follower.sync_once().unwrap();
    e.svc.rename(&web, &e.brain, "moved.md", "Dir/moved.md").unwrap();
    e.svc.delete(&web, &e.brain, "gone.md", None).unwrap();
    e.svc.delete(&web, &e.brain, "reborn.md", None).unwrap();
    follower.sync_once().unwrap();
    e.server_put("reborn.md", "second life");
    e.server_put("kept.md", "kept v2");
    e.server_put("moved.md", "another file at the old path");
    follower.sync_once().unwrap();

    let expected = vec!["Dir/moved.md", "kept.md", "moved.md", "reborn.md"];
    assert_eq!(files_in(&e.dir.path().join("follower")), expected);
    assert_eq!(e.read_local("follower", "reborn.md").as_deref(), Some("second life"));
    assert_eq!(e.read_local("follower", "moved.md").as_deref(), Some("another file at the old path"));
    let late = e.device("late", &member);
    late.sync_once().unwrap();
    assert_eq!(files_in(&e.dir.path().join("late")), expected);
    assert!(follower.sync_once().unwrap().is_noop() && late.sync_once().unwrap().is_noop());

    // Read from the start, the log gives the same files as a snapshot,
    // and none of the versions of the earlier lives.
    let page = server::changes(&e.svc, &member, &e.brain, 0, 1000).unwrap();
    assert!(!page.more);
    let mut replayed = std::collections::BTreeMap::new();
    for change in &page.changes {
        match (&change.op, &change.hash) {
            (Op::Put, Some(hash)) => replayed.insert(change.path.clone(), hash.clone()),
            _ => replayed.remove(&change.path),
        };
    }
    let snap = server::snapshot(&e.svc, &member, &e.brain).unwrap();
    let listed: std::collections::BTreeMap<String, String> =
        snap.files.iter().map(|f| (f.path.clone(), f.hash.clone())).collect();
    assert_eq!(replayed, listed);
    for old in ["first life", "gone"] {
        let hash = memex_core::content_hash(old.as_bytes());
        assert!(page.changes.iter().all(|c| c.hash.as_deref() != Some(hash.as_str())), "{old}");
    }
    assert!(server::blob(&e.svc, &member, &e.brain, "reborn.md", &memex_core::content_hash(b"first life"))
        .is_err());
    // An owner's log is whole.
    let all = server::changes(&e.svc, &e.admin, &e.brain, 0, 1000).unwrap();
    assert!(all.changes.len() > page.changes.len());
}
