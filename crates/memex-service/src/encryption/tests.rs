use crate::tests::scratch;
use crate::{Service, WriteMode};
use memex_core::{Brain, KeyHandle, Level, Principal, Restriction, Role, User, Via, BRAIN_ENCRYPTION};
use memex_crypt::{AccountSecret, BrainKey};
use memex_store::AccountKeys;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

// Markers that must never reach the disk in the clear. Lower case and
// without separators, so that the search index keeps each as one term.
const FOLDER: &str = "zqfoldermarkerxk";
const NAME: &str = "zqnamemarkerxk";
const BODY: &str = "zqbodymarkerxk";
const LINK: &str = "zqlinkmarkerxk";

struct Env {
    dir: tempfile::TempDir,
    svc: Service,
    owner: Principal,
}

fn account(svc: &Service, name: &str, role: Role, with_keys: bool) -> Principal {
    let u = User {
        id: memex_core::new_id(),
        email: format!("{name}@example.test"),
        name: name.to_string(),
        role,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    svc.store.create_user(&u, "x").unwrap();
    let mut p = Principal {
        user_id: u.id,
        user_name: u.name,
        role,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    };
    if with_keys {
        give_keys(svc, &mut p);
    }
    p
}

/// What signing in with the password does, without the password.
fn give_keys(svc: &Service, p: &mut Principal) {
    let secret = AccountSecret::generate();
    svc.store
        .set_account_keys(
            &p.user_id,
            &AccountKeys {
                public_key: secret.public().0.to_vec(),
                key_salt: vec![0; 16],
                wrapped_key: vec![0; 16],
                recovery_wrapped_key: Some(vec![0; 16]),
                recovery_confirmed: true,
            },
        )
        .unwrap();
    p.keys = Some(KeyHandle::account(secret));
}

fn env() -> Env {
    let dir = scratch();
    let svc = Service::open(dir.path()).unwrap();
    svc.store.set_setting(BRAIN_ENCRYPTION, "optional").unwrap();
    svc.store.set_setting("allow_member_brains", "true").unwrap();
    let owner = account(&svc, "owner", Role::Member, true);
    Env { dir, svc, owner }
}

fn put(svc: &Service, p: &Principal, brain: &Brain, path: &str, text: &str) {
    svc.write(p, &brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
}

fn read(svc: &Service, p: &Principal, brain: &Brain, path: &str) -> memex_core::Result<String> {
    svc.read(p, &brain.id, path).map(|f| String::from_utf8(f.bytes).unwrap())
}

fn seeded(e: &Env, encrypted: bool) -> Brain {
    let brain = e.svc.create_brain_with(&e.owner, "Secret plans", encrypted).unwrap();
    let note = format!("{FOLDER}/{NAME}.md");
    put(&e.svc, &e.owner, &brain, &note, &format!("# Title\n\nSome {BODY} here, see [[{LINK}]].\n"));
    put(&e.svc, &e.owner, &brain, &note, &format!("# Title\n\nSome {BODY} here, see [[{LINK}]]. Edited.\n"));
    put(&e.svc, &e.owner, &brain, "other.md", "Nothing special.\n");
    brain
}

/// Every place under `root` where `marker` shows, in the bytes of a file
/// (as stored, or inflated for git objects) or in its name.
fn places(root: &Path, marker: &str) -> Vec<String> {
    fn walk(dir: &Path, marker: &[u8], out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let shown = path.display().to_string();
            if shown.as_bytes().windows(marker.len()).any(|w| w == marker) {
                out.push(format!("name of {shown}"));
            }
            if path.is_dir() {
                walk(&path, marker, out);
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let mut inflated = Vec::new();
            let _ = flate2::read::ZlibDecoder::new(bytes.as_slice()).read_to_end(&mut inflated);
            if [&bytes, &inflated].iter().any(|b| b.windows(marker.len()).any(|w| w == marker)) {
                out.push(shown);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, marker.as_bytes(), &mut out);
    out
}

fn code<T: std::fmt::Debug>(result: memex_core::Result<T>) -> String {
    result.unwrap_err().code
}

#[test]
fn an_encrypted_brain_works_like_any_other_for_its_owner() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    let note = format!("{FOLDER}/{NAME}.md");
    assert!(read(svc, &e.owner, &brain, &note).unwrap().contains("Edited"));
    let tree: Vec<String> = svc.tree(&e.owner, &brain.id).unwrap().into_iter().map(|t| t.path).collect();
    assert_eq!(tree, vec!["other.md".to_string(), FOLDER.to_string(), note.clone()]);

    // History, and a past version.
    let history = svc.history(&e.owner, &brain.id, &note, 50).unwrap();
    assert_eq!(history.len(), 2);
    let first = history.iter().map(|c| c.seq).min().unwrap();
    let old = svc.read_version(&e.owner, &brain.id, &note, first).unwrap();
    assert!(!String::from_utf8(old).unwrap().contains("Edited"));

    // Search, through the encrypted index.
    let hits = svc.search(&e.owner, &brain.id, BODY, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, note);

    // Move, then delete.
    svc.rename(&e.owner, &brain.id, &note, "moved.md").unwrap();
    assert!(read(svc, &e.owner, &brain, "moved.md").unwrap().contains(BODY));
    assert_eq!(code(read(svc, &e.owner, &brain, &note)), "error-not-found");
    svc.delete(&e.owner, &brain.id, "moved.md", None).unwrap();
    assert_eq!(code(read(svc, &e.owner, &brain, "moved.md")), "error-not-found");

    // Export gives the member readable files.
    let mut archive = Vec::new();
    assert_eq!(svc.export(&e.owner, &brain.id, &mut archive).unwrap(), 1);
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
    let mut entry = tar.entries().unwrap().next().unwrap().unwrap();
    let mut text = String::new();
    entry.read_to_string(&mut text).unwrap();
    assert_eq!(text, "Nothing special.\n");

    let listed = svc.list_brains(&e.owner).unwrap();
    assert!(listed[0].encrypted && listed[0].locked.is_none());
    assert_eq!(listed[0].file_count, 1);
}

#[test]
fn nothing_readable_reaches_the_disk() {
    // The scan finds the markers of a clear brain everywhere they are...
    let clear = env();
    seeded(&clear, false);
    drop(clear.svc);
    let expected = [
        (FOLDER, vec!["brains", "memex.db", "history"]),
        (NAME, vec!["brains", "memex.db", "history"]),
        (BODY, vec!["brains", "history"]),
        // A search index compresses what it stores: its own structure is
        // what tells a readable one.
        ("segments", vec!["index"]),
        (LINK, vec!["brains", "memex.db", "history"]),
    ];
    for (marker, areas) in expected {
        let found = places(clear.dir.path(), marker);
        for area in areas {
            assert!(found.iter().any(|p| p.contains(area)), "{marker} not seen in {area}: {found:?}");
        }
    }
    // ...and none of them once the brain is encrypted.
    let e = env();
    let brain = seeded(&e, true);
    e.svc.delete_brain(&e.owner, &brain.id).unwrap();
    let again = seeded(&e, true);
    let reader = account(&e.svc, "reader", Role::Member, true);
    e.svc.set_grant(&e.owner, &again.id, FOLDER, &reader.user_id, Level::Read).unwrap();
    drop(e.svc);
    for marker in [FOLDER, NAME, BODY, LINK, "segments"] {
        assert_eq!(places(e.dir.path(), marker), Vec::<String>::new(), "{marker} is readable");
    }
    assert!(e.dir.path().join("index").join(&again.id).join("meta.json").is_file());
}

#[test]
fn only_members_holding_the_key_open_it() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    // An administrator of a closed instance reads every clear brain, and
    // not this one.
    let admin = account(svc, "admin", Role::Admin, true);
    assert!(svc.admin_reads_all(&admin));
    assert_eq!(code(svc.tree(&admin, &brain.id)), "error-not-found");
    assert_eq!(code(read(svc, &admin, &brain, "other.md")), "error-not-found");
    assert!(svc.list_brains(&admin).unwrap().is_empty());
    assert!(!svc.access(&admin, &brain).unwrap().any());
    // A stranger neither.
    let stranger = account(svc, "stranger", Role::Member, true);
    assert_eq!(code(svc.tree(&stranger, &brain.id)), "error-not-found");
    // The owner signed in without the password (a session older than the
    // key pair): told to sign in again, and nothing is served.
    let keyless = Principal { keys: None, ..e.owner.clone() };
    assert_eq!(code(svc.tree(&keyless, &brain.id)), "error-brain-locked");
    let listed = svc.list_brains(&keyless).unwrap();
    assert_eq!(listed[0].locked.as_deref(), Some("error-brain-locked"));
    assert_eq!(listed[0].file_count, 0);
    // Even while the brain is open for someone else.
    assert!(svc.is_open(&brain.id));
    assert!(!svc.access(&keyless, &brain).unwrap().any());
    // The key of another account opens nothing.
    let other = account(svc, "other", Role::Member, true);
    let impostor = Principal { keys: other.keys.clone(), ..e.owner.clone() };
    assert_eq!(code(svc.tree(&impostor, &brain.id)), "error-brain-locked");
    // An AI client authorized before keys existed is told to reconnect.
    let old_client = Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction {
            brain_id: brain.id.clone(),
            path: String::new(),
            level: Level::Editor,
        }]),
        keys: None,
        ..e.owner.clone()
    };
    assert_eq!(code(svc.tree(&old_client, &brain.id)), "error-brain-reconnect");
}

#[test]
fn a_closed_brain_is_refused_not_emptied() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    svc.close_brain(&brain.id);
    assert!(!svc.is_open(&brain.id));
    // Below the service nothing is read raw.
    assert_eq!(code(svc.store.list_files(&brain.id)), "error-brain-locked");
    assert_eq!(code(svc.store.all_links(&brain.id)), "error-brain-locked");
    assert_eq!(code(svc.reindex(&brain)), "error-brain-locked");
    // Maintenance without a key waits for a member.
    svc.reconcile_all().unwrap();
    assert!(!svc.is_open(&brain.id));
    // The next request of a member opens it again, catches up, and finds
    // everything.
    let note = format!("{FOLDER}/{NAME}.md");
    assert!(read(svc, &e.owner, &brain, &note).unwrap().contains(BODY));
    assert_eq!(svc.search(&e.owner, &brain.id, BODY, 10).unwrap().len(), 1);
    assert_eq!(svc.history(&e.owner, &brain.id, &note, 50).unwrap().len(), 2);
}

#[test]
fn an_idle_brain_is_closed_and_opens_again() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    assert_eq!(svc.close_idle_brains(), 0);
    svc.set_encrypted_idle(Duration::ZERO);
    assert_eq!(svc.close_idle_brains(), 1);
    assert!(!svc.is_open(&brain.id));
    svc.set_encrypted_idle(Duration::from_secs(crate::ENCRYPTED_IDLE_SECS));
    assert_eq!(read(svc, &e.owner, &brain, "other.md").unwrap(), "Nothing special.\n");
    assert_eq!(svc.search(&e.owner, &brain.id, BODY, 10).unwrap().len(), 1);
}

/// Closing idle search indexes is about memory: it neither closes an
/// encrypted brain nor counts as using it.
#[test]
fn closing_its_idle_index_leaves_an_encrypted_brain_open() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    assert_eq!(svc.search(&e.owner, &brain.id, BODY, 10).unwrap().len(), 1);
    svc.set_index_limits(crate::IndexLimits {
        idle: Duration::ZERO,
        writer_idle: Duration::ZERO,
        max_open: 100,
    });
    assert_eq!(svc.close_idle_indexes(), 1);
    assert_eq!(svc.open_index_count(), (0, 0));
    assert!(svc.is_open(&brain.id), "the keys have their own delay");
    assert_eq!(svc.close_idle_brains(), 0);
    // The index opens again with the key still in memory.
    assert_eq!(svc.search(&e.owner, &brain.id, BODY, 10).unwrap().len(), 1);
    put(svc, &e.owner, &brain, "more.md", "zqmoremarker");
    assert_eq!(svc.search(&e.owner, &brain.id, "zqmoremarker", 10).unwrap().len(), 1);
    // The keys still leave after their own delay, and the index with them.
    svc.set_encrypted_idle(Duration::ZERO);
    assert_eq!(svc.close_idle_brains(), 1);
    assert!(!svc.is_open(&brain.id));
    assert_eq!(svc.open_index_count(), (0, 0));
}

#[test]
fn a_wrong_key_changes_nothing() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    svc.close_brain(&brain.id);
    // Another key sealed for the owner, as after tampering with the database.
    let secret = e.owner.keys.as_ref().unwrap().account_secret().unwrap();
    let right = svc.store.sealed_brain_key(&brain.id, &e.owner.user_id).unwrap().unwrap();
    let wrong = BrainKey::generate().seal_for(&secret.public(), &brain.id).unwrap();
    svc.store.set_sealed_brain_key(&brain.id, &e.owner.user_id, &wrong).unwrap();
    let note = format!("{FOLDER}/{NAME}.md");
    assert_eq!(code(svc.tree(&e.owner, &brain.id)), "error-decrypt");
    assert_eq!(code(read(svc, &e.owner, &brain, &note)), "error-decrypt");
    assert_eq!(code(svc.search(&e.owner, &brain.id, BODY, 10)), "error-decrypt");
    assert_eq!(
        code(svc.write(&e.owner, &brain.id, "new.md", b"x".to_vec(), WriteMode::Overwrite)),
        "error-decrypt"
    );
    // With the right key back, everything is as it was.
    svc.close_brain(&brain.id);
    svc.store.set_sealed_brain_key(&brain.id, &e.owner.user_id, &right).unwrap();
    assert!(read(svc, &e.owner, &brain, &note).unwrap().contains(BODY));
    assert_eq!(svc.search(&e.owner, &brain.id, BODY, 10).unwrap().len(), 1);
    assert_eq!(svc.tree(&e.owner, &brain.id).unwrap().len(), 3);
}

#[test]
fn sharing_gives_the_key_and_folder_rights_still_hold() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    let note = format!("{FOLDER}/{NAME}.md");
    let reader = account(svc, "reader", Role::Member, true);
    svc.set_grant(&e.owner, &brain.id, FOLDER, &reader.user_id, Level::Read).unwrap();
    assert!(read(svc, &reader, &brain, &note).unwrap().contains(BODY));
    // One key for the brain, rights by folder enforced by the server.
    assert_eq!(code(read(svc, &reader, &brain, "other.md")), "error-not-found");
    assert_eq!(
        code(svc.write(&reader, &brain.id, &note, b"x".to_vec(), WriteMode::Overwrite)),
        "error-forbidden"
    );
    let grants = svc.list_grants(&e.owner, &brain.id).unwrap();
    assert!(grants.iter().any(|g| g.path == FOLDER && g.user_id == reader.user_id));
    // Taking the grant back takes the sealed key back.
    svc.remove_grant(&e.owner, &brain.id, FOLDER, &reader.user_id).unwrap();
    assert!(svc.store.sealed_brain_key(&brain.id, &reader.user_id).unwrap().is_none());
    assert_eq!(code(read(svc, &reader, &brain, &note)), "error-not-found");
}

#[test]
fn a_share_with_someone_without_keys_completes_later() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    let mut late = account(svc, "late", Role::Member, false);
    svc.set_grant(&e.owner, &brain.id, "", &late.user_id, Level::Editor).unwrap();
    assert_eq!(svc.key_state(&brain.id, &late.user_id).unwrap(), crate::KeyState::Pending);
    // They sign in and get a key pair; the brain is listed, not open yet.
    give_keys(svc, &mut late);
    assert_eq!(code(svc.tree(&late, &brain.id)), "error-brain-key-pending");
    assert_eq!(svc.list_brains(&late).unwrap()[0].locked.as_deref(), Some("error-brain-key-pending"));
    // Any request of a member holding the key completes the share.
    svc.list_brains(&e.owner).unwrap();
    assert_eq!(svc.key_state(&brain.id, &late.user_id).unwrap(), crate::KeyState::Ready);
    put(svc, &late, &brain, "from-late.md", "hello");
    assert_eq!(read(svc, &e.owner, &brain, "from-late.md").unwrap(), "hello");
}

#[test]
fn an_ai_client_opens_what_its_token_carries() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    let (key, _) = svc.unlock(&e.owner, &brain).unwrap();
    let client = Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction {
            brain_id: brain.id.clone(),
            path: svc.stored_path(&brain.id, FOLDER).unwrap(),
            level: Level::Read,
        }]),
        keys: Some(KeyHandle::brains(BTreeMap::from([(brain.id.clone(), key)]))),
        ..e.owner.clone()
    };
    svc.close_brain(&brain.id);
    let note = format!("{FOLDER}/{NAME}.md");
    assert!(read(svc, &client, &brain, &note).unwrap().contains(BODY));
    assert_eq!(code(read(svc, &client, &brain, "other.md")), "error-not-found");
    assert_eq!(svc.restrictions_on(&client, &brain).unwrap()[0].path, FOLDER);
    // A client never creates an encrypted brain.
    assert!(svc.create_brain_with(&client, "By the client", true).is_err());
}

#[test]
fn creation_is_refused_where_it_cannot_be_safe() {
    let e = env();
    let svc = &e.svc;
    let keyless = Principal { keys: None, ..e.owner.clone() };
    assert_eq!(code(svc.create_brain_with(&keyless, "A", true)), "error-brain-locked");
    let mut unsaved = account(svc, "unsaved", Role::Member, true);
    let stored = svc.store.account_keys(&unsaved.user_id).unwrap().unwrap();
    svc.store
        .set_account_keys(&unsaved.user_id, &AccountKeys { recovery_confirmed: false, ..stored })
        .unwrap();
    assert_eq!(code(svc.create_brain_with(&unsaved, "A", true)), "error-recovery-key-required");
    svc.store.set_setting(BRAIN_ENCRYPTION, "off").unwrap();
    assert_eq!(code(svc.create_brain_with(&e.owner, "A", true)), "error-encryption-disabled");
    assert!(svc.store.list_brains().unwrap().is_empty());
    // Brains that are already encrypted stay usable.
    svc.store.set_setting(BRAIN_ENCRYPTION, "optional").unwrap();
    let brain = seeded(&e, true);
    svc.store.set_setting(BRAIN_ENCRYPTION, "off").unwrap();
    assert_eq!(read(svc, &e.owner, &brain, "other.md").unwrap(), "Nothing special.\n");
    give_keys(svc, &mut unsaved);
}

#[test]
fn names_have_a_limit_and_say_so() {
    let e = env();
    let brain = seeded(&e, true);
    let long = format!("{}.md", "n".repeat(180));
    assert_eq!(
        code(e.svc.write(&e.owner, &brain.id, &long, b"x".to_vec(), WriteMode::Overwrite)),
        "error-name-too-long"
    );
    let fine = format!("{}.md", "n".repeat(170));
    put(&e.svc, &e.owner, &brain, &fine, "x");
    assert_eq!(read(&e.svc, &e.owner, &brain, &fine).unwrap(), "x");
}

#[test]
fn a_deleted_brain_goes_to_the_trash_with_its_sealed_keys() {
    let e = env();
    let brain = seeded(&e, true);
    // An owner who lost the key can still delete.
    e.svc.close_brain(&brain.id);
    let keyless = Principal { keys: None, ..e.owner.clone() };
    e.svc.delete_brain(&keyless, &brain.id).unwrap();
    let trash = std::fs::read_dir(e.dir.path().join("trash")).unwrap().next().unwrap().unwrap().path();
    let keys: serde_json::Value =
        serde_json::from_slice(&std::fs::read(trash.join("encryption.json")).unwrap()).unwrap();
    assert_eq!(keys["brain_id"], brain.id);
    assert!(keys["sealed_keys"][&e.owner.user_id].is_string());
    assert!(trash.join("files").is_dir());
}

#[test]
fn semantic_search_graph_and_retrieval_work_and_wait_for_a_key() {
    use crate::semantic::{SearchMode, SETTING_ENABLED};
    use memex_embed::testing::HashEmbedder;
    use memex_embed::Embedder;
    let e = env();
    let svc = &e.svc;
    let embedder: std::sync::Arc<dyn Embedder> = std::sync::Arc::new(HashEmbedder::new("hash-v1", 256));
    svc.semantic_configure(|c| c.embedder = Some(embedder));
    svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
    let brain = svc.create_brain_with(&e.owner, "Secret plans", true).unwrap();
    let note = format!("{FOLDER}/{NAME}.md");
    put(svc, &e.owner, &brain, &note, &format!("# Launch\n\nThe rocket leaves in spring, see [[{LINK}]].\n"));
    put(svc, &e.owner, &brain, &format!("{LINK}.md"), "# Budget\n\nMoney for the rocket.\n");
    assert_eq!(svc.semantic_sync().unwrap().embedded, 2);

    let results =
        svc.search_with(&e.owner, &brain.id, "rocket spring", 10, Some(SearchMode::Semantic)).unwrap();
    assert_eq!(results.hits[0].path, note);
    let results = svc.search_with(&e.owner, &brain.id, "rocket", 10, Some(SearchMode::Hybrid)).unwrap();
    assert_eq!(results.hits.len(), 2);
    let graph = svc.graph(&e.owner, &brain.id).unwrap();
    assert_eq!((graph.nodes.len(), graph.edges.len()), (2, 1));
    let links = svc.links(&e.owner, &brain.id, &format!("{LINK}.md")).unwrap();
    assert_eq!(links.incoming, vec![note.clone()]);
    let found = svc.retrieve(&e.owner, &brain.id, "rocket", &crate::RetrieveOptions::default()).unwrap();
    assert!(!found.results.is_empty());

    // Closed: the worker leaves the brain alone, and the status of the
    // instance is still served.
    svc.close_brain(&brain.id);
    let pass = svc.semantic_sync().unwrap();
    assert_eq!((pass.embedded, pass.removed), (0, 0));
    svc.semantic_status().unwrap();
    assert!(!svc.is_open(&brain.id));
    // Vectors and links are stored encrypted, and are found again.
    drop(e.svc);
    for marker in [FOLDER, NAME, LINK] {
        assert_eq!(places(e.dir.path(), marker), Vec::<String>::new());
    }
    let svc = Service::open(e.dir.path()).unwrap();
    let embedder: std::sync::Arc<dyn Embedder> = std::sync::Arc::new(HashEmbedder::new("hash-v1", 256));
    svc.semantic_configure(|c| c.embedder = Some(embedder));
    svc.semantic_sync().unwrap();
    let results =
        svc.search_with(&e.owner, &brain.id, "rocket spring", 10, Some(SearchMode::Semantic)).unwrap();
    assert_eq!(results.hits[0].path, note);
    assert_eq!(svc.graph(&e.owner, &brain.id).unwrap().edges.len(), 1);
}

// ----- conversion -------------------------------------------------------

use crate::convert::Stop;

/// A clear brain with history, a folder grant, a waiting share and a
/// restricted AI client.
fn clear_brain(e: &Env) -> (Brain, Principal) {
    let brain = seeded(e, false);
    let reader = account(&e.svc, "reader", Role::Member, true);
    e.svc.set_grant(&e.owner, &brain.id, FOLDER, &reader.user_id, Level::Read).unwrap();
    (brain, reader)
}

fn assert_converted(owner: &Principal, svc: &Service, brain: &Brain, reader: &Principal) {
    let note = format!("{FOLDER}/{NAME}.md");
    assert!(svc.is_encrypted(brain));
    assert!(read(svc, owner, brain, &note).unwrap().contains("Edited"));
    assert_eq!(read(svc, owner, brain, "other.md").unwrap(), "Nothing special.\n");
    assert_eq!(svc.tree(owner, &brain.id).unwrap().len(), 3);
    assert_eq!(svc.search(owner, &brain.id, BODY, 10).unwrap().len(), 1);
    assert_eq!(svc.graph(owner, &brain.id).unwrap().nodes.len(), 2);
    // Rights by folder came along, with the key.
    assert!(read(svc, reader, brain, &note).unwrap().contains(BODY));
    assert_eq!(code(read(svc, reader, brain, "other.md")), "error-not-found");
    // The changes are still listed; only the current version has content.
    let history = svc.history(owner, &brain.id, &note, 50).unwrap();
    assert_eq!(history.len(), 2);
    let (first, last) =
        (history.iter().map(|c| c.seq).min().unwrap(), history.iter().map(|c| c.seq).max().unwrap());
    assert!(String::from_utf8(svc.read_version(owner, &brain.id, &note, last).unwrap())
        .unwrap()
        .contains("Edited"));
    assert_eq!(code(svc.read_version(owner, &brain.id, &note, first)), "error-not-found");
    // A device that synced before goes on from where it was.
    let (changes, _) = svc.changes_since(owner, &brain.id, 0, 100).unwrap();
    assert_eq!(changes.len(), 3);
    // Writing goes on.
    put(svc, owner, brain, &note, "after");
    assert_eq!(svc.history(owner, &brain.id, &note, 50).unwrap().len(), 3);
}

fn assert_no_clear_text(dir: &Path) {
    for marker in [FOLDER, NAME, BODY, LINK, "segments"] {
        assert_eq!(places(dir, marker), Vec::<String>::new(), "{marker} is readable");
    }
}

#[test]
fn a_clear_brain_is_encrypted_in_place() {
    let e = env();
    let (brain, reader) = clear_brain(&e);
    let svc = &e.svc;
    // Not by a reader, not without keys, not through an AI client.
    assert_eq!(code(svc.encrypt_brain(&reader, &brain.id)), "error-forbidden");
    let keyless = Principal { keys: None, ..e.owner.clone() };
    assert_eq!(code(svc.encrypt_brain(&keyless, &brain.id)), "error-brain-locked");
    assert!(!svc.is_converting(&brain) && !svc.is_encrypted(&brain));

    svc.encrypt_brain(&e.owner, &brain.id).unwrap();
    assert_converted(&e.owner, svc, &brain, &reader);
    assert_eq!(code(svc.encrypt_brain(&e.owner, &brain.id)), "error-already-encrypted");
    let listed = svc.list_brains(&e.owner).unwrap();
    assert!(listed[0].encrypted && !listed[0].converting);
    drop(e.svc);
    assert_no_clear_text(e.dir.path());
}

#[test]
fn a_conversion_interrupted_before_the_switch_is_started_again() {
    let e = env();
    let (brain, reader) = clear_brain(&e);
    assert!(e.svc.convert(&e.owner, &brain.id, Some(Stop::BeforeSwitch)).is_err());
    drop(e.svc);
    // After the crash the brain is clear and whole, and says what happened.
    let svc = Service::open(e.dir.path()).unwrap();
    assert!(!svc.is_encrypted(&brain));
    let note = format!("{FOLDER}/{NAME}.md");
    assert!(read(&svc, &e.owner, &brain, &note).unwrap().contains("Edited"));
    assert!(svc.list_brains(&e.owner).unwrap()[0].converting);
    put(&svc, &e.owner, &brain, "other.md", "Nothing special.\n");
    // Asked again, it completes.
    svc.encrypt_brain(&e.owner, &brain.id).unwrap();
    assert_converted(&e.owner, &svc, &brain, &reader);
    drop(svc);
    assert_no_clear_text(e.dir.path());
}

#[test]
fn a_conversion_interrupted_after_the_switch_finishes_by_itself() {
    let e = env();
    let (brain, reader) = clear_brain(&e);
    assert!(e.svc.convert(&e.owner, &brain.id, Some(Stop::AfterSwitch)).is_err());
    drop(e.svc);
    // Starting again finishes the swap, with no key at hand.
    let svc = Service::open(e.dir.path()).unwrap();
    assert!(svc.is_encrypted(&brain) && !svc.is_open(&brain.id));
    drop(svc);
    assert_no_clear_text(e.dir.path());
    let svc = Service::open(e.dir.path()).unwrap();
    assert_converted(&e.owner, &svc, &brain, &reader);
}

#[test]
fn a_conversion_that_cannot_be_trusted_changes_nothing() {
    let e = env();
    let (brain, _) = clear_brain(&e);
    let svc = &e.svc;
    // A file edited on the server's disk, not indexed yet.
    let on_disk = e.dir.path().join("brains").join(&brain.slug).join("other.md");
    std::fs::write(&on_disk, "edited behind our back").unwrap();
    assert_eq!(code(svc.encrypt_brain(&e.owner, &brain.id)), "error-conversion-out-of-date");
    assert!(!svc.is_encrypted(&brain) && !svc.is_converting(&brain));
    assert_eq!(std::fs::read_to_string(&on_disk).unwrap(), "edited behind our back");
    assert!(svc.store.sealed_brain_key(&brain.id, &e.owner.user_id).unwrap().is_none());
    // A name that would not fit once encrypted: said before anything moves.
    svc.reconcile(&brain.id).unwrap();
    let long = format!("{}.md", "n".repeat(200));
    put(svc, &e.owner, &brain, &long, "x");
    assert_eq!(code(svc.encrypt_brain(&e.owner, &brain.id)), "error-name-too-long");
    assert_eq!(read(svc, &e.owner, &brain, &long).unwrap(), "x");
    assert_eq!(std::fs::read_dir(e.dir.path().join("brains")).unwrap().count(), 1);
}

/// Saves of the editor and compaction, on a brain whose history holds
/// nothing readable: one entry, the versions someone was given stay, and
/// packing needs no key.
#[test]
fn an_encrypted_history_is_compacted_without_its_key() {
    let e = env();
    let brain = seeded(&e, true);
    let svc = &e.svc;
    let note = format!("{FOLDER}/{NAME}.md");
    let before = svc.history(&e.owner, &brain.id, &note, 50).unwrap().len();
    let mut given = None;
    for i in 0..12 {
        let base = svc.stat(&e.owner, &brain.id, &note).unwrap().hash;
        let text = format!("# Title\n\nSome {BODY} typed {i} times.\n");
        svc.autosave(&e.owner, &brain.id, &note, text.clone().into(), WriteMode::Merge { base: Some(base) })
            .unwrap();
        if i == 3 {
            given = Some((svc.read(&e.owner, &brain.id, &note).unwrap().meta.hash, text));
        }
    }
    let (hash, text) = given.unwrap();
    assert_eq!(svc.history(&e.owner, &brain.id, &note, 50).unwrap().len(), before + 1);

    // Locked: nobody's key is in memory.
    svc.close_brain(&brain.id);
    assert!(!svc.is_open(&brain.id));
    let options = crate::CompactOptions { min_loose: 1, max_packs: 2 };
    for _ in 0..3 {
        let done = svc.compact_histories_with(&options).unwrap();
        assert_eq!(done.histories, 1, "{done:?}");
        assert!(!svc.is_open(&brain.id));
        // Something to pack for the next round.
        put(svc, &e.owner, &brain, "other.md", "Changed.\n");
        svc.close_brain(&brain.id);
    }
    let history = e.dir.path().join("history");
    for marker in [FOLDER, NAME, BODY, LINK] {
        assert_eq!(places(&history, marker), Vec::<String>::new());
    }

    assert_eq!(svc.read_by_hash(&e.owner, &brain.id, &note, &hash).unwrap(), text.as_bytes());
    for change in svc.history(&e.owner, &brain.id, &note, 50).unwrap() {
        if change.hash.is_some() {
            svc.read_version(&e.owner, &brain.id, &note, change.seq).unwrap();
        }
    }
    assert!(read(svc, &e.owner, &brain, &note).unwrap().contains("typed 11 times"));
}

/// Soft forgetting puts nothing new on the disk of an encrypted brain:
/// the archived state is in the notes, and reads are not recorded.
#[test]
fn archiving_works_and_leaves_no_trace_of_what_is_read() {
    let e = env();
    let reads = |svc: &Service| svc.store.count_reads().unwrap();
    // A clear brain first: its reads are recorded, and go when it is encrypted.
    let (clear, _) = clear_brain(&e);
    let note = format!("{FOLDER}/{NAME}.md");
    read(&e.svc, &e.owner, &clear, &note).unwrap();
    e.svc.flush_reads().unwrap();
    assert_eq!(reads(&e.svc), 1);
    read(&e.svc, &e.owner, &clear, &note).unwrap();
    e.svc.encrypt_brain(&e.owner, &clear.id).unwrap();
    e.svc.flush_reads().unwrap();
    assert_eq!(reads(&e.svc), 0);

    let brain = seeded(&e, true);
    for _ in 0..3 {
        read(&e.svc, &e.owner, &brain, &note).unwrap();
    }
    e.svc.set_archived(&e.owner, &brain.id, std::slice::from_ref(&note), true).unwrap();
    let sel = crate::PassageSelector::Text("Nothing special.".into());
    e.svc.archive_passage(&e.owner, &brain.id, "other.md", &sel, None).unwrap();
    e.svc.flush_reads().unwrap();
    assert_eq!(reads(&e.svc), 0);
    // It behaves as in a clear brain.
    assert!(read(&e.svc, &e.owner, &brain, &note).unwrap().starts_with("---\narchived: true\n---\n"));
    let hits = |query: &str, include: bool| {
        e.svc.search_in(&e.owner, &brain.id, query, 10, None, include).unwrap().hits.len()
    };
    assert_eq!((hits(BODY, false), hits(BODY, true)), (0, 1));
    assert_eq!((hits("special", false), hits("special", true)), (0, 1));
    assert!(e.svc.tree(&e.owner, &brain.id).unwrap().iter().any(|t| t.path == note && t.archived));
    let sorting = e.svc.to_sort(&e.owner, &brain.id, Some(1), 10, memex_core::now() + 10 * 86_400).unwrap();
    assert!(!sorting.reads_recorded);
    assert_eq!(sorting.notes.iter().map(|n| n.path.as_str()).collect::<Vec<_>>(), ["other.md"]);
    // Nothing of it is readable on the disk: no name, no text, no marker.
    e.svc.store.scrub_free_space().unwrap();
    for marker in [FOLDER, NAME, BODY, "archived", "special"] {
        assert_eq!(places(e.dir.path(), marker), Vec::<String>::new(), "{marker} is readable");
    }
}

#[test]
fn a_folder_is_searched_in_an_encrypted_brain_and_its_name_stays_off_the_disk() {
    use crate::semantic::{SearchMode, SearchOptions, SETTING_ENABLED};
    use memex_embed::testing::HashEmbedder;
    use memex_embed::Embedder;
    let e = env();
    let svc = &e.svc;
    let embedder: std::sync::Arc<dyn Embedder> = std::sync::Arc::new(HashEmbedder::new("hash-v1", 256));
    svc.semantic_configure(|c| c.embedder = Some(embedder));
    svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
    let brain = svc.create_brain_with(&e.owner, "Secret plans", true).unwrap();
    let inside = format!("{FOLDER}/Deep/{NAME}.md");
    put(svc, &e.owner, &brain, &inside, "# Launch\n\nThe rocket leaves in spring.\n");
    put(svc, &e.owner, &brain, "Elsewhere/other.md", "# Rocket\n\nrocket rocket rocket\n");
    svc.semantic_sync().unwrap();

    let found = |svc: &Service, folder: &str, mode: SearchMode| -> Vec<String> {
        let options = SearchOptions { mode: Some(mode), folder, ..SearchOptions::default() };
        let results = svc.search_within(&e.owner, &brain.id, "rocket", &options).unwrap();
        assert_eq!(results.mode, mode);
        results.hits.into_iter().map(|h| h.path).collect()
    };
    for mode in [SearchMode::Keyword, SearchMode::Semantic, SearchMode::Hybrid] {
        assert_eq!(found(svc, "", mode).len(), 2, "{mode:?}");
        assert_eq!(found(svc, FOLDER, mode), [inside.as_str()], "{mode:?}");
        assert_eq!(found(svc, &format!("{FOLDER}/Deep"), mode), [inside.as_str()], "{mode:?}");
        assert!(found(svc, "Nowhere", mode).is_empty(), "{mode:?}");
    }
    let options = crate::RetrieveOptions { folder: FOLDER, ..Default::default() };
    let retrieved = svc.retrieve(&e.owner, &brain.id, "rocket", &options).unwrap();
    assert_eq!(retrieved.results.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [inside.as_str()]);

    // The folders of a note are terms of the index: encrypted like the rest.
    drop(e.svc);
    for marker in [FOLDER, NAME] {
        assert_eq!(places(e.dir.path(), marker), Vec::<String>::new());
    }
    let svc = Service::open(e.dir.path()).unwrap();
    assert_eq!(found(&svc, FOLDER, SearchMode::Keyword), [inside]);
}
