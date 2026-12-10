use super::*;
use memex_core::{Change, FileMeta, Level, Restriction, Role, User, Via};

mod archive;
mod autosave;
mod hardening;
#[cfg(unix)]
mod private;

struct Env {
    _dir: tempfile::TempDir,
    svc: Service,
    admin: Principal,
    brain: Brain,
}

fn user(svc: &Service, name: &str, role: Role) -> Principal {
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
    Principal {
        user_id: u.id,
        user_name: u.name,
        role,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    }
}

/// A scratch directory. These tests write and flush thousands of small
/// files; a memory-backed file system, where there is one, turns minutes
/// into seconds without changing what is tested.
pub(crate) fn scratch() -> tempfile::TempDir {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir() {
        tempfile::tempdir_in(shm).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

fn env() -> Env {
    let dir = scratch();
    let svc = Service::open(dir.path()).unwrap();
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Mon agence").unwrap();
    Env { _dir: dir, svc, admin, brain }
}

fn put(e: &Env, p: &Principal, path: &str, text: &str) -> WriteOutcome {
    e.svc.write(p, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap()
}

fn paths(e: &Env, p: &Principal) -> Vec<String> {
    e.svc.tree(p, &e.brain.id).unwrap().into_iter().map(|t| t.path).collect()
}

fn delegate(p: &Principal, brain: &Brain, path: &str, level: Level) -> Principal {
    Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction { brain_id: brain.id.clone(), path: path.into(), level }]),
        authorization: None,
        ..p.clone()
    }
}

/// An OAuth client creates brains only when its consent says so, within
/// the user's own right to do it, and gets access to what it created.
#[test]
fn a_client_creates_brains_only_when_its_consent_allows_it() {
    use memex_store::oauth::OAuthAuthorization;
    let e = env();
    let consent = |user: &Principal, create_brains: bool| {
        let a = OAuthAuthorization {
            id: memex_core::new_id(),
            user_id: user.user_id.clone(),
            client_id: "c".into(),
            client_name: "Claude".into(),
            scope: "brain:read brain:write".into(),
            created_at: memex_core::now(),
            last_used: 0,
            revoked: false,
            create_brains,
            restrictions: Vec::new(),
        };
        e.svc.store.create_oauth_authorization(&a).unwrap();
        a.id
    };
    let client = |user: &Principal, id: &str| {
        let a = e.svc.store.get_oauth_authorization(id).unwrap().unwrap();
        Principal {
            via: Via::Mcp,
            client: Some(a.client_name),
            restrictions: Some(a.restrictions),
            authorization: Some(a.id),
            ..user.clone()
        }
    };

    // Not ticked on the consent screen: refused, even for an administrator.
    let plain = consent(&e.admin, false);
    assert!(e.svc.create_brain(&client(&e.admin, &plain), "Nope").is_err());
    // A delegated access with no consent behind it: refused.
    assert!(e.svc.create_brain(&delegate(&e.admin, &e.brain, "", Level::Editor), "Nope").is_err());

    let allowed = consent(&e.admin, true);
    // Read-only access never creates anything.
    let read_only = Principal { can_write: false, ..client(&e.admin, &allowed) };
    assert!(e.svc.create_brain(&read_only, "Nope").is_err());
    // Someone else's consent is of no use.
    let member = user(&e.svc, "member", Role::Member);
    assert!(e.svc.create_brain(&client(&member, &allowed), "Nope").is_err());

    let ai = client(&e.admin, &allowed);
    assert!(e.svc.list_brains(&ai).unwrap().is_empty());
    let brain = e.svc.create_brain(&ai, "Research").unwrap();
    // The next request sees the new brain, and only that one.
    let ai = client(&e.admin, &allowed);
    let seen = e.svc.list_brains(&ai).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].brain.id, brain.id);
    assert_eq!(seen[0].level, Level::Editor);
    e.svc.write(&ai, &brain.id, "note.md", b"# Hello".to_vec(), WriteMode::Overwrite).unwrap();
    // The person owns it.
    assert_eq!(e.svc.open_brain(&e.admin, &brain.id).unwrap().1.level(""), Level::Owner);

    // The consent does not lift the instance rule for members…
    let members = consent(&member, true);
    assert!(e.svc.create_brain(&client(&member, &members), "Nope").is_err());
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    e.svc.create_brain(&client(&member, &members), "Mine").unwrap();
    // …and dies with it.
    e.svc.store.revoke_oauth_authorization(&members).unwrap();
    assert!(e.svc.create_brain(&client(&member, &members), "Nope").is_err());
}

#[test]
fn brain_creation_rules() {
    let e = env();
    assert_eq!(e.brain.slug, "mon-agence");
    assert_eq!(e.svc.create_brain(&e.admin, "Mon agence").unwrap().slug, "mon-agence-2");
    let member = user(&e.svc, "member", Role::Member);
    let guest = user(&e.svc, "guest", Role::Guest);
    assert_eq!(e.svc.create_brain(&member, "X").unwrap_err().code, "error-brain-creation-disabled");
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let b = e.svc.create_brain(&member, "X").unwrap();
    assert!(e.svc.create_brain(&guest, "Y").is_err());
    // The creator owns it; other members do not see it at all.
    assert_eq!(e.svc.list_brains(&member).unwrap().len(), 1);
    assert!(e.svc.list_brains(&guest).unwrap().is_empty());
    assert_eq!(e.svc.open_brain(&guest, &b.id).unwrap_err().kind, memex_core::ErrorKind::NotFound);
    // A delegated client can never create or delete brains.
    let ai = delegate(&e.admin, &e.brain, "", Level::Editor);
    assert!(e.svc.create_brain(&ai, "Z").is_err());
    assert!(e.svc.delete_brain(&ai, &e.brain.id).is_err());
}

#[test]
fn write_read_history() {
    let e = env();
    assert!(matches!(put(&e, &e.admin, "Clients/brief.md", "v1"), WriteOutcome::Written { .. }));
    assert!(matches!(put(&e, &e.admin, "Clients/brief.md", "v1"), WriteOutcome::Unchanged { .. }));
    put(&e, &e.admin, "Clients/brief.md", "v2");
    let f = e.svc.read(&e.admin, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(f.bytes, b"v2");
    let h = e.svc.history(&e.admin, &e.brain.id, "Clients/brief.md", 10).unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(e.svc.read_version(&e.admin, &e.brain.id, "Clients/brief.md", h[1].seq).unwrap(), b"v1");
    assert_eq!(
        e.svc.read_by_hash(&e.admin, &e.brain.id, "Clients/brief.md", h[1].hash.as_ref().unwrap()).unwrap(),
        b"v1"
    );
    assert_eq!(paths(&e, &e.admin), vec!["Clients", "Clients/brief.md"]);
    // Create and IfMatch modes.
    let w = |mode| e.svc.write(&e.admin, &e.brain.id, "Clients/brief.md", b"v3".to_vec(), mode);
    assert_eq!(w(WriteMode::Create).unwrap_err().code, "error-exists");
    assert_eq!(w(WriteMode::IfMatch("stale".into())).unwrap_err().code, "error-conflict");
    assert!(w(WriteMode::IfMatch(f.meta.hash)).is_ok());
    // Traversal is rejected before anything else.
    assert!(e.svc.read(&e.admin, &e.brain.id, "../memex.db").is_err());
    assert!(e.svc.write(&e.admin, &e.brain.id, ".git/config", vec![], WriteMode::Overwrite).is_err());
}

#[test]
fn rights_are_enforced_per_folder() {
    let e = env();
    put(&e, &e.admin, "Clients/Martin/brief.md", "brief");
    put(&e, &e.admin, "Clients/Leroux/note.md", "note");
    put(&e, &e.admin, "Finance/budget.md", "secret budget");
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Read).unwrap();

    assert_eq!(paths(&e, &guest), vec!["Clients", "Clients/Martin", "Clients/Martin/brief.md"]);
    assert!(e.svc.read(&guest, &e.brain.id, "Clients/Martin/brief.md").is_ok());
    // Unreadable files look missing, not forbidden.
    let err = e.svc.read(&guest, &e.brain.id, "Finance/budget.md").unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::NotFound);
    let err = e.svc.write(&guest, &e.brain.id, "Finance/x.md", vec![], WriteMode::Overwrite).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::NotFound);
    // Readable but not writable is an explicit refusal.
    let err = e
        .svc
        .write(&guest, &e.brain.id, "Clients/Martin/brief.md", vec![1], WriteMode::Overwrite)
        .unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);
    assert!(e.svc.delete(&guest, &e.brain.id, "Clients/Martin/brief.md", None).is_err());
    assert!(e.svc.history(&guest, &e.brain.id, "Finance/budget.md", 5).is_err());
    assert!(e.svc.set_grant(&guest, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Owner).is_err());
    assert!(e.svc.list_grants(&guest, &e.brain.id).unwrap().is_empty());

    // Editor on a folder, with a hole punched below it.
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Editor).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Leroux", &guest.user_id, Level::None).unwrap();
    assert!(e.svc.write(&guest, &e.brain.id, "Clients/new.md", b"x".to_vec(), WriteMode::Create).is_ok());
    assert!(e.svc.read(&guest, &e.brain.id, "Clients/Leroux/note.md").is_err());
    // The deeper grant (read on Martin) still wins over the editor above it.
    assert!(e
        .svc
        .write(&guest, &e.brain.id, "Clients/Martin/brief.md", vec![1], WriteMode::Overwrite)
        .is_err());
    // Cannot delete or move a folder containing files it may not write.
    assert!(e.svc.delete(&guest, &e.brain.id, "Clients", None).is_err());
    assert!(e.svc.rename(&guest, &e.brain.id, "Clients", "Archive").is_err());
    assert!(e.svc.read(&e.admin, &e.brain.id, "Clients/Leroux/note.md").is_ok());

    // Changes and search are filtered too.
    let seen: Vec<_> =
        e.svc.recent_changes(&guest, &e.brain.id, 50).unwrap().into_iter().map(|c| c.path).collect();
    assert!(seen.iter().all(|p| !p.starts_with("Finance") && !p.starts_with("Clients/Leroux")), "{seen:?}");
    let (changes, cursor) = e.svc.changes_since(&guest, &e.brain.id, 0, 100).unwrap();
    assert!(changes.iter().all(|c| !c.path.starts_with("Finance")));
    assert_eq!(cursor, e.svc.store.get_brain(&e.brain.id).unwrap().unwrap().seq);
    assert!(e.svc.search(&guest, &e.brain.id, "budget", 10).unwrap().is_empty());
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "budget", 10).unwrap().len(), 1);
}

#[test]
fn delegated_client_is_capped() {
    let e = env();
    put(&e, &e.admin, "Clients/a.md", "a");
    put(&e, &e.admin, "Process/p.md", "p");
    put(&e, &e.admin, "Finance/f.md", "f");
    let mut ai = delegate(&e.admin, &e.brain, "Clients", Level::Editor);
    ai.restrictions.as_mut().unwrap().push(Restriction {
        brain_id: e.brain.id.clone(),
        path: "Process".into(),
        level: Level::Read,
    });
    assert_eq!(paths(&e, &ai), vec!["Clients", "Clients/a.md", "Process", "Process/p.md"]);
    assert!(e.svc.write(&ai, &e.brain.id, "Clients/a.md", b"edited".to_vec(), WriteMode::Overwrite).is_ok());
    assert!(e.svc.write(&ai, &e.brain.id, "Process/p.md", b"x".to_vec(), WriteMode::Overwrite).is_err());
    assert!(e.svc.read(&ai, &e.brain.id, "Finance/f.md").is_err());
    assert!(e.svc.list_grants(&ai, &e.brain.id).is_err());
    // The change is attributed to the user and the client.
    let c = &e.svc.history(&e.admin, &e.brain.id, "Clients/a.md", 1).unwrap()[0];
    assert_eq!(
        (c.via.as_str(), c.client.as_deref(), c.author_name.as_str()),
        ("mcp", Some("Claude"), "admin")
    );
    // Read-only scope.
    ai.can_write = false;
    assert!(e.svc.write(&ai, &e.brain.id, "Clients/a.md", b"again".to_vec(), WriteMode::Overwrite).is_err());
    // A cap on another brain gives nothing here.
    let other = Brain { id: "other".into(), ..e.brain.clone() };
    let stranger = delegate(&e.admin, &other, "", Level::Editor);
    assert!(e.svc.open_brain(&stranger, &e.brain.id).is_err());
}

#[test]
fn concurrent_edits_merge_or_conflict() {
    let e = env();
    let base = "# Brief\n\none\n\ntwo\n\nthree\n";
    let h0 = put(&e, &e.admin, "n.md", base).meta().hash.clone();
    // Someone else edits the end.
    put(&e, &e.admin, "n.md", "# Brief\n\none\n\ntwo\n\nthree (server)\n");
    // We edited the beginning, starting from h0.
    let ours = "# Brief\n\none (mine)\n\ntwo\n\nthree\n";
    let out = e
        .svc
        .write(
            &e.admin,
            &e.brain.id,
            "n.md",
            ours.as_bytes().to_vec(),
            WriteMode::Merge { base: Some(h0.clone()) },
        )
        .unwrap();
    let WriteOutcome::Merged { content, meta } = out else { panic!("expected a merge, got {out:?}") };
    assert_eq!(String::from_utf8(content).unwrap(), "# Brief\n\none (mine)\n\ntwo\n\nthree (server)\n");
    assert_eq!(e.svc.read(&e.admin, &e.brain.id, "n.md").unwrap().meta.hash, meta.hash);

    // Overlapping edit from the same stale base: both versions are kept.
    let out = e
        .svc
        .write(
            &e.admin,
            &e.brain.id,
            "n.md",
            b"# Brief\n\nONE\n\ntwo\n\nthree\n".to_vec(),
            WriteMode::Merge { base: Some(h0) },
        )
        .unwrap();
    let WriteOutcome::Conflict { conflict_path, meta: kept, .. } = out else { panic!("expected a conflict") };
    assert!(
        conflict_path.starts_with("n (conflict admin ") && conflict_path.ends_with(").md"),
        "{conflict_path}"
    );
    assert_eq!(kept.hash, meta.hash, "server version must be untouched");
    assert_eq!(
        e.svc.read(&e.admin, &e.brain.id, &conflict_path).unwrap().bytes,
        b"# Brief\n\nONE\n\ntwo\n\nthree\n"
    );

    // Up-to-date base is a plain write; binary files never merge.
    let cur = e.svc.stat(&e.admin, &e.brain.id, "n.md").unwrap().hash;
    let out = e
        .svc
        .write(&e.admin, &e.brain.id, "n.md", b"new".to_vec(), WriteMode::Merge { base: Some(cur) })
        .unwrap();
    assert!(matches!(out, WriteOutcome::Written { .. }));
    put(&e, &e.admin, "img.png", "v1");
    let out = e
        .svc
        .write(&e.admin, &e.brain.id, "img.png", b"v2".to_vec(), WriteMode::Merge { base: None })
        .unwrap();
    assert!(matches!(out, WriteOutcome::Conflict { .. }));
}

#[test]
fn move_folder_carries_files_grants_and_empty_dirs() {
    let e = env();
    put(&e, &e.admin, "Clients/Martin/brief.md", "brief");
    put(&e, &e.admin, "Clients/root.md", "root");
    e.svc.mkdir(&e.admin, &e.brain.id, "Clients/Empty").unwrap();
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Read).unwrap();

    assert!(e.svc.rename(&e.admin, &e.brain.id, "Clients", "Clients/Sub").is_err());
    e.svc.rename(&e.admin, &e.brain.id, "Clients", "Archive/Clients").unwrap();
    assert_eq!(
        paths(&e, &e.admin),
        vec![
            "Archive",
            "Archive/Clients",
            "Archive/Clients/Empty",
            "Archive/Clients/Martin",
            "Archive/Clients/Martin/brief.md",
            "Archive/Clients/root.md"
        ]
    );
    assert!(e.svc.read(&guest, &e.brain.id, "Archive/Clients/Martin/brief.md").is_ok());
    assert!(e.svc.read(&guest, &e.brain.id, "Archive/Clients/root.md").is_err());
    // History follows the new path from now on; the move is one commit.
    assert_eq!(e.svc.vault(&e.brain).unwrap().commit_count().unwrap(), 3);

    // File rename, then refusing to overwrite.
    e.svc.rename(&e.admin, &e.brain.id, "Archive/Clients/root.md", "top.md").unwrap();
    put(&e, &e.admin, "other.md", "o");
    assert_eq!(e.svc.rename(&e.admin, &e.brain.id, "top.md", "other.md").unwrap_err().code, "error-exists");

    // Deleting a folder removes its grants.
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "Archive", None).unwrap(), 1);
    assert!(e.svc.store.user_grants(&e.brain.id, &guest.user_id).unwrap().is_empty());
    assert_eq!(paths(&e, &e.admin), vec!["other.md", "top.md"]);
    assert_eq!(
        e.svc.delete(&e.admin, &e.brain.id, "top.md", Some("stale")).unwrap_err().code,
        "error-conflict"
    );
}

#[test]
fn graph_and_backlinks_do_not_leak() {
    let e = env();
    put(&e, &e.admin, "Clients/brief.md", "See [[contrat]] and [[budget]] and [[missing]].");
    put(&e, &e.admin, "Clients/contrat.md", "Back to [[brief]].");
    put(&e, &e.admin, "Finance/budget.md", "Mentions [[brief]].");
    let g = e.svc.graph(&e.admin, &e.brain.id).unwrap();
    assert_eq!(g.nodes.len(), 3);
    assert_eq!(g.edges.len(), 4);
    let l = e.svc.links(&e.admin, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(l.outgoing, vec!["Clients/contrat.md", "Finance/budget.md"]);
    assert_eq!(l.incoming, vec!["Clients/contrat.md", "Finance/budget.md"]);
    assert_eq!(l.unresolved, vec!["missing"]);

    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Read).unwrap();
    let g = e.svc.graph(&guest, &e.brain.id).unwrap();
    assert_eq!(g.nodes.len(), 2);
    assert!(g.edges.iter().all(|x| !x.source.contains("Finance") && !x.target.contains("Finance")));
    let l = e.svc.links(&guest, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(l.outgoing, vec!["Clients/contrat.md"]);
    assert_eq!(l.incoming, vec!["Clients/contrat.md"]);
    // A hidden note is indistinguishable from a missing one.
    assert_eq!(l.unresolved, vec!["budget", "missing"]);
    assert!(e.svc.links(&guest, &e.brain.id, "Finance/budget.md").is_err());
}

#[test]
fn events_are_emitted() {
    let e = env();
    let mut rx = e.svc.subscribe();
    put(&e, &e.admin, "a.md", "a");
    match rx.try_recv().unwrap() {
        Event::Changed { brain_id, change } => {
            assert_eq!(brain_id, e.brain.id);
            assert_eq!((change.path.as_str(), change.seq), ("a.md", 1));
        }
        other => panic!("unexpected {other:?}"),
    }
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &guest.user_id, Level::Read).unwrap();
    assert!(
        matches!(rx.try_recv().unwrap(), Event::ScopeChanged { user_id: Some(u), .. } if u == guest.user_id)
    );
}

fn search_paths(e: &Env, brain: &Brain, query: &str) -> Vec<String> {
    let mut paths: Vec<String> =
        e.svc.search(&e.admin, &brain.id, query, 50).unwrap().into_iter().map(|h| h.path).collect();
    paths.sort();
    paths
}

#[test]
fn an_idle_index_is_closed_and_opens_again_whole() {
    use std::time::Duration;
    let e = env();
    let limits = |idle: Duration, writer_idle: Duration| IndexLimits { idle, writer_idle, max_open: 100 };
    let hour = Duration::from_secs(3600);
    e.svc.forget(&e.brain.id);
    assert_eq!(e.svc.open_index_count(), (0, 0));

    // A search opens the index without a writer; a write makes one.
    assert!(search_paths(&e, &e.brain, "zebre").is_empty());
    assert_eq!(e.svc.open_index_count(), (1, 0));
    put(&e, &e.admin, "a.md", "zebre un");
    assert_eq!(e.svc.open_index_count(), (1, 1));

    // Within the delays nothing is closed.
    assert_eq!(e.svc.close_idle_indexes(), 0);
    assert_eq!(e.svc.open_index_count(), (1, 1));
    // The writer goes first; the index still answers.
    e.svc.set_index_limits(limits(hour, Duration::ZERO));
    assert_eq!(e.svc.close_idle_indexes(), 0);
    assert_eq!(e.svc.open_index_count(), (1, 0));
    assert_eq!(search_paths(&e, &e.brain, "zebre"), ["a.md"]);
    put(&e, &e.admin, "b.md", "zebre deux");
    assert_eq!(e.svc.open_index_count(), (1, 1));

    // An index someone holds is not closed under them.
    e.svc.set_index_limits(limits(Duration::ZERO, Duration::ZERO));
    let held = e.svc.index(&e.brain).unwrap();
    assert_eq!(e.svc.close_idle_indexes(), 0);
    assert_eq!(e.svc.open_index_count().0, 1);
    put(&e, &e.admin, "c.md", "zebre trois");
    drop(held);

    // Idle and free: closed, writer included. What was written stays.
    assert_eq!(e.svc.close_idle_indexes(), 1);
    assert_eq!(e.svc.open_index_count(), (0, 0));
    assert_eq!(search_paths(&e, &e.brain, "zebre"), ["a.md", "b.md", "c.md"]);
    assert_eq!(e.svc.open_index_count(), (1, 0));
    // And the lock of its directory was released: writes go on.
    assert_eq!(e.svc.close_idle_indexes(), 1);
    put(&e, &e.admin, "d.md", "zebre quatre");
    e.svc.delete(&e.admin, &e.brain.id, "a.md", None).unwrap();
    assert_eq!(search_paths(&e, &e.brain, "zebre"), ["b.md", "c.md", "d.md"]);
}

#[test]
fn no_more_indexes_stay_open_than_the_limit() {
    use std::time::Duration;
    let e = env();
    let hour = Duration::from_secs(3600);
    e.svc.set_index_limits(IndexLimits { idle: hour, writer_idle: hour, max_open: 3 });
    let brains: Vec<Brain> =
        (0..6).map(|n| e.svc.create_brain(&e.admin, &format!("Brain {n}")).unwrap()).collect();
    for (n, brain) in brains.iter().enumerate() {
        let text = format!("zebre numero{n}");
        e.svc.write(&e.admin, &brain.id, "a.md", text.into_bytes(), WriteMode::Overwrite).unwrap();
        assert!(e.svc.open_index_count().0 <= 3);
    }
    assert_eq!(e.svc.open_index_count().0, 3);
    // The most recently used are the ones still open.
    let open: Vec<bool> = brains.iter().map(|b| e.svc.indexes.table().open.contains_key(&b.id)).collect();
    assert_eq!(open, [false, false, false, true, true, true]);
    // Using one keeps it; the least recently used goes instead.
    assert_eq!(search_paths(&e, &brains[3], "zebre"), ["a.md"]);
    assert_eq!(search_paths(&e, &brains[0], "numero0"), ["a.md"]);
    let open: Vec<bool> = brains.iter().map(|b| e.svc.indexes.table().open.contains_key(&b.id)).collect();
    assert_eq!(open, [true, false, false, true, false, true]);
    // An index in use does not count as closable: the limit yields.
    let held: Vec<_> = brains.iter().map(|b| e.svc.index(b).unwrap()).collect();
    assert_eq!(e.svc.open_index_count().0, 6);
    drop(held);
    // Every brain answers, closed or not, with what was written to it.
    for (n, brain) in brains.iter().enumerate() {
        assert_eq!(search_paths(&e, brain, &format!("numero{n}")), ["a.md"]);
        e.svc.write(&e.admin, &brain.id, "b.md", b"zebre encore".to_vec(), WriteMode::Overwrite).unwrap();
        assert_eq!(search_paths(&e, brain, "zebre"), ["a.md", "b.md"]);
    }
    // Back under the limit at the next upkeep.
    assert_eq!(e.svc.close_idle_indexes(), 3);
    assert_eq!(e.svc.open_index_count().0, 3);
}

/// The audience of a brain is who the event stream asks: leaving out
/// someone who has a right on it would lose their events.
#[test]
fn the_audience_of_a_brain_holds_everyone_with_a_right_on_it() {
    let e = env();
    let second_admin = user(&e.svc, "second", Role::Admin);
    let reader = user(&e.svc, "reader", Role::Member);
    let folder = user(&e.svc, "folder", Role::Guest);
    let stranger = user(&e.svc, "stranger", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &reader.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &folder.user_id, Level::Editor).unwrap();
    let everyone = [&e.admin, &second_admin, &reader, &folder, &stranger];
    let check = |expected: &[&Principal]| {
        let audience = e.svc.brain_audience(&e.brain.id).unwrap();
        for p in everyone {
            let has_right = e.svc.access(p, &e.brain).unwrap().any();
            assert!(
                !has_right || audience.contains(&p.user_id),
                "{} has a right and is not asked",
                p.user_name
            );
            assert_eq!(audience.contains(&p.user_id), expected.iter().any(|x| x.user_id == p.user_id));
        }
    };
    // Invitation-only instance: the role opens every brain.
    check(&[&e.admin, &second_admin, &reader, &folder]);
    // Open registration: grants only.
    e.svc.store.set_setting("registration", "open").unwrap();
    check(&[&e.admin, &reader, &folder]);
    e.svc.store.set_setting("registration", "closed").unwrap();
    e.svc.remove_grant(&e.admin, &e.brain.id, "", &reader.user_id).unwrap();
    check(&[&e.admin, &second_admin, &folder]);

    // Around an account: itself, those it shares a brain with, the admins.
    let mut around = e.svc.people_around(&folder.user_id).unwrap();
    around.sort();
    let mut expected = vec![e.admin.user_id.clone(), second_admin.user_id.clone(), folder.user_id.clone()];
    expected.sort();
    assert_eq!(around, expected);
    assert!(e.svc.people_around(&stranger.user_id).unwrap().contains(&stranger.user_id));
}

/// Events about the list of brains name the people it changed for.
#[test]
fn brain_list_events_name_their_audience() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let member = user(&e.svc, "member", Role::Member);
    let other = user(&e.svc, "other", Role::Member);
    let mut rx = e.svc.subscribe();
    let told = |rx: &mut broadcast::Receiver<Event>| match rx.try_recv().unwrap() {
        Event::BrainsChanged { users: Some(mut users) } => {
            users.sort();
            users
        }
        other => panic!("unexpected {other:?}"),
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let brain = e.svc.create_brain(&member, "Carnet").unwrap();
    assert_eq!(told(&mut rx), sorted(vec![e.admin.user_id.clone(), member.user_id.clone()]));
    e.svc.set_grant(&member, &brain.id, "", &other.user_id, Level::Read).unwrap();
    let _ = rx.try_recv().unwrap();
    // Deleted: asked before its grants went, or nobody would be told.
    e.svc.delete_brain(&member, &brain.id).unwrap();
    assert_eq!(
        told(&mut rx),
        sorted(vec![e.admin.user_id.clone(), member.user_id.clone(), other.user_id.clone()])
    );
    assert_eq!(
        serde_json::to_string(&Event::brains_changed_for(vec!["x".into()])).unwrap(),
        r#"{"type":"brains_changed"}"#
    );
}

#[test]
fn reconcile_picks_up_external_edits() {
    let e = env();
    put(&e, &e.admin, "kept.md", "kept");
    put(&e, &e.admin, "edited.md", "old");
    put(&e, &e.admin, "gone.md", "bye");
    let root = e.svc.brain_dir(&e.brain);
    std::fs::write(root.join("edited.md"), "new searchable-term").unwrap();
    std::fs::write(root.join("added.md"), "added").unwrap();
    std::fs::remove_file(root.join("gone.md")).unwrap();
    let r = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((r.added, r.modified, r.removed), (1, 1, 1));
    assert_eq!(paths(&e, &e.admin), vec!["added.md", "edited.md", "kept.md"]);
    let h = e.svc.history(&e.admin, &e.brain.id, "edited.md", 1).unwrap();
    assert_eq!(h[0].via, "external");
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "searchable-term", 5).unwrap().len(), 1);
    // Nothing left to do the second time.
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
    // A wiped index is rebuilt.
    e.svc.index(&e.brain).unwrap().clear().unwrap();
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap().indexed, 3);
}

#[test]
fn delete_brain_moves_data_to_trash() {
    let e = env();
    put(&e, &e.admin, "a.md", "a");
    let member = user(&e.svc, "member", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &member.user_id, Level::Editor).unwrap();
    assert!(e.svc.delete_brain(&member, &e.brain.id).is_err());
    assert!(e.svc.rename_brain(&member, &e.brain.id, "X").is_err());
    e.svc.delete_brain(&e.admin, &e.brain.id).unwrap();
    assert!(e.svc.list_brains(&e.admin).unwrap().is_empty());
    assert!(!e.svc.brain_dir(&e.brain).exists());
    let trashed: Vec<_> = std::fs::read_dir(e.svc.data_dir().join("trash")).unwrap().collect();
    assert_eq!(trashed.len(), 1);
    assert!(trashed[0].as_ref().unwrap().path().join("files/a.md").exists());
}

#[test]
fn look_alike_folder_names_cannot_remove_denies() {
    let e = env();
    put(&e, &e.admin, "Clients/Secret/plan.md", "plan");
    put(&e, &e.admin, "Clients/open.md", "open");
    let u = user(&e.svc, "editor", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &u.user_id, Level::Editor).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Secret", &u.user_id, Level::None).unwrap();
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    // Moving or deleting a folder whose name differs only by case.
    e.svc.mkdir(&u, &e.brain.id, "tmp").unwrap();
    e.svc.rename(&u, &e.brain.id, "tmp", "clients").unwrap();
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    assert_eq!(e.svc.delete(&u, &e.brain.id, "clients", None).unwrap(), 0);
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    assert!(e.svc.read(&e.admin, &e.brain.id, "Clients/open.md").is_ok(), "no collateral deletion");
    // A folder with a narrower right below it cannot be moved or deleted,
    // whether or not the hidden part holds files.
    assert!(e.svc.rename(&u, &e.brain.id, "Clients", "Mine").is_err());
    e.svc.delete(&e.admin, &e.brain.id, "Clients/Secret/plan.md", None).unwrap();
    assert!(e.svc.delete(&u, &e.brain.id, "Clients", None).is_err());
}

#[test]
fn history_of_a_moved_or_deleted_path_stays_hidden() {
    let e = env();
    put(&e, &e.admin, "HR/Salaries/pay.md", "SALARY v1");
    put(&e, &e.admin, "HR/Old/gone.md", "OLD");
    let g = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &g.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "HR/Salaries", &g.user_id, Level::None).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "HR/Old", &g.user_id, Level::None).unwrap();
    let hash = e.svc.stat(&e.admin, &e.brain.id, "HR/Salaries/pay.md").unwrap().hash;

    e.svc.rename(&e.admin, &e.brain.id, "HR/Salaries", "Private/Salaries").unwrap();
    e.svc.delete(&e.admin, &e.brain.id, "HR/Old", None).unwrap();

    for path in ["HR/Salaries/pay.md", "Private/Salaries/pay.md", "HR/Old/gone.md"] {
        assert!(e.svc.history(&g, &e.brain.id, path, 10).is_err(), "{path}");
        assert!(e.svc.read_version(&g, &e.brain.id, path, 1).is_err(), "{path}");
        assert!(e.svc.read_by_hash(&g, &e.brain.id, path, &hash).is_err(), "{path}");
    }
    let seen: Vec<_> =
        e.svc.recent_changes(&g, &e.brain.id, 50).unwrap().into_iter().map(|c| c.path).collect();
    assert!(seen.is_empty(), "{seen:?}");

    // Even without any deny, the past of a vacated path is for owners only.
    put(&e, &e.admin, "Pub/a.md", "public v1");
    e.svc.rename(&e.admin, &e.brain.id, "Pub/a.md", "Finance/a.md").unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Finance", &g.user_id, Level::None).unwrap();
    assert!(e.svc.history(&g, &e.brain.id, "Pub/a.md", 10).is_err());
    assert_eq!(e.svc.history(&e.admin, &e.brain.id, "Pub/a.md", 10).unwrap().len(), 2);
}

#[test]
fn conflict_copy_needs_a_writable_folder() {
    let e = env();
    let h0 = put(&e, &e.admin, "A/note.md", "one\n").meta().hash.clone();
    put(&e, &e.admin, "A/note.md", "two\n");
    let u = user(&e.svc, "narrow", Role::Guest);
    // Editor on the single file only.
    e.svc.set_grant(&e.admin, &e.brain.id, "A/note.md", &u.user_id, Level::Editor).unwrap();
    let out =
        e.svc.write(&u, &e.brain.id, "A/note.md", b"three\n".to_vec(), WriteMode::Merge { base: Some(h0) });
    assert_eq!(out.unwrap_err().code, "error-conflict");
    assert_eq!(paths(&e, &e.admin), vec!["A", "A/note.md"]);
}

#[cfg(unix)]
#[test]
fn database_is_private_to_the_service_user() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    put(&e, &e.admin, "a.md", "a");
    for name in ["memex.db", "memex.db-wal"] {
        let mode = std::fs::metadata(e.svc.data_dir().join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{name}");
    }
}

#[test]
fn a_write_racing_a_delete_never_fails_internally() {
    let e = env();
    let (svc, admin, brain) = (&e.svc, &e.admin, &e.brain.id);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for n in 0..150 {
                let text = format!("version {n}").into_bytes();
                match svc.write(admin, brain, "Notes/raced.md", text, WriteMode::Overwrite) {
                    Ok(outcome) => assert_eq!(outcome.meta().path, "Notes/raced.md"),
                    Err(err) => panic!("write failed: {err:?}"),
                }
            }
        });
        let deleter = scope.spawn(|| {
            for _ in 0..150 {
                match svc.delete(admin, brain, "Notes/raced.md", None) {
                    Ok(_) => {}
                    // Deleted twice in a row, or its folder is empty: fine.
                    Err(err) if err.kind == memex_core::ErrorKind::NotFound => {}
                    Err(err) => panic!("delete failed: {err:?}"),
                }
            }
        });
        writer.join().unwrap();
        deleter.join().unwrap();
    });
    // Index and folder agree whatever the interleaving was.
    let on_disk =
        svc.vault(&e.brain).unwrap().is_file(&memex_core::NotePath::parse("Notes/raced.md").unwrap());
    assert_eq!(svc.store.get_file(brain, "Notes/raced.md").unwrap().is_some(), on_disk);
    assert_eq!(svc.reconcile(brain).unwrap(), ReconcileReport::default());
}

fn brain_file(e: &Env, path: &str) -> std::path::PathBuf {
    e.svc.brains_dir().join(&e.brain.slug).join(path)
}

#[test]
fn reconcile_records_without_rewriting_files() {
    let e = env();
    put(&e, &e.admin, "kept.md", "v1");
    put(&e, &e.admin, "gone.md", "v1");
    let (kept, added) = (brain_file(&e, "kept.md"), brain_file(&e, "Notes/added.md"));
    std::fs::write(&kept, "edited outside").unwrap();
    std::fs::create_dir_all(added.parent().unwrap()).unwrap();
    std::fs::write(&added, "added outside").unwrap();
    std::fs::remove_file(brain_file(&e, "gone.md")).unwrap();
    // A write would replace the file: another inode, another timestamp.
    let identity = |p: &std::path::Path| {
        let meta = std::fs::metadata(p).unwrap();
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0u64;
        (inode, meta.modified().unwrap())
    };
    let before = (identity(&kept), identity(&added));

    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.modified, report.removed), (1, 1, 1));
    assert_eq!((identity(&kept), identity(&added)), before);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "edited outside");
    // History and index have the new state all the same.
    let history = e.svc.history(&e.admin, &e.brain.id, "kept.md", 5).unwrap();
    assert_eq!((history.len(), history[0].via.as_str()), (2, "external"));
    assert_eq!(
        e.svc.read_version(&e.admin, &e.brain.id, "kept.md", history[0].seq).unwrap(),
        b"edited outside"
    );
    assert_eq!(paths(&e, &e.admin), vec!["Notes", "Notes/added.md", "kept.md"]);
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
}

#[test]
fn synced_changes_keep_their_author_interface_and_time() {
    let e = env();
    put(&e, &e.admin, "old.md", "same content");
    put(&e, &e.admin, "local.md", "local");
    // What a sync pass leaves behind: files changed on disk, not indexed yet.
    std::fs::write(brain_file(&e, "note.md"), "written by Ada through an AI client").unwrap();
    std::fs::rename(brain_file(&e, "old.md"), brain_file(&e, "new.md")).unwrap();
    std::fs::write(brain_file(&e, "local.md"), "edited here meanwhile").unwrap();
    let hash = |text: &str| Some(memex_core::content_hash(text.as_bytes()));
    let by_ada = SyncedChange {
        author_name: Some("Ada".into()),
        via: Some("mcp".into()),
        client: Some("Claude".into()),
        at: Some(1_700_000_000),
        ..Default::default()
    };
    let changes = [
        SyncedChange {
            path: "note.md".into(),
            hash: hash("written by Ada through an AI client"),
            ..by_ada.clone()
        },
        SyncedChange {
            path: "old.md".into(),
            moved_to: Some("new.md".into()),
            via: Some("web".into()),
            ..by_ada.clone()
        },
        SyncedChange {
            path: "new.md".into(),
            hash: hash("same content"),
            moved_from: Some("old.md".into()),
            via: Some("web".into()),
            ..by_ada.clone()
        },
        // Not what the disk holds (edited again since): left to reconcile.
        SyncedChange { path: "local.md".into(), hash: hash("what the server sent"), ..by_ada.clone() },
        // Nobody to attribute it to.
        SyncedChange { path: "anonymous.md".into(), hash: hash("x"), ..Default::default() },
        SyncedChange { path: "../escape.md".into(), hash: hash("x"), ..by_ada.clone() },
    ];
    assert_eq!(e.svc.record_synced(&e.brain.id, &changes).unwrap(), 3);
    // Recording twice changes nothing.
    assert_eq!(e.svc.record_synced(&e.brain.id, &changes).unwrap(), 0);

    let note = &e.svc.history(&e.admin, &e.brain.id, "note.md", 5).unwrap()[0];
    assert_eq!(
        (note.author_name.as_str(), note.via.as_str(), note.client.as_deref()),
        ("Ada", "mcp", Some("Claude"))
    );
    assert_eq!((note.at, note.author_id.as_deref()), (1_700_000_000, None));
    let moved = &e.svc.history(&e.admin, &e.brain.id, "new.md", 5).unwrap()[0];
    assert_eq!(
        (moved.author_name.as_str(), moved.via.as_str(), moved.moved_from.as_deref()),
        ("Ada", "web", Some("old.md"))
    );
    assert_eq!(e.svc.stat(&e.admin, &e.brain.id, "new.md").unwrap().updated_by.as_deref(), Some("Ada"));
    assert!(e.svc.stat(&e.admin, &e.brain.id, "old.md").is_err());
    // The local edit is the user's own: reconcile attributes it to `external`.
    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.modified, report.removed), (0, 1, 0));
    assert_eq!(e.svc.history(&e.admin, &e.brain.id, "local.md", 1).unwrap()[0].via, "external");
    // Search follows synced changes like any other.
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "client", 5).unwrap()[0].path, "note.md");
}

#[test]
fn ignored_files_stay_out_of_index_tree_and_history() {
    let e = env();
    // Indexed before any rule existed.
    std::fs::write(brain_file(&e, ".DS_Store"), "finder").unwrap();
    std::fs::write(brain_file(&e, "note.md"), "a note").unwrap();
    e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!(paths(&e, &e.admin), vec![".DS_Store", "note.md"]);

    e.svc.set_ignore(Arc::new(|path: &str| path.ends_with(".DS_Store") || path.ends_with(".swp")));
    std::fs::write(brain_file(&e, "note.md.swp"), "swap").unwrap();
    std::fs::write(brain_file(&e, "other.md"), "another note").unwrap();
    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.removed), (1, 1));
    assert_eq!(paths(&e, &e.admin), vec!["note.md", "other.md"]);
    // Dropped from the index, never from the disk.
    assert!(brain_file(&e, ".DS_Store").exists() && brain_file(&e, "note.md.swp").exists());
    assert!(e.svc.search(&e.admin, &e.brain.id, "swap", 5).unwrap().is_empty());
    assert!(e.svc.recent_changes(&e.admin, &e.brain.id, 50).unwrap().iter().all(|c| c.path != "note.md.swp"));
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
    let ignored = SyncedChange {
        path: "note.md.swp".into(),
        hash: Some(memex_core::content_hash(b"swap")),
        author_name: Some("Ada".into()),
        ..Default::default()
    };
    assert_eq!(e.svc.record_synced(&e.brain.id, &[ignored]).unwrap(), 0);
}

#[test]
fn renames_are_recorded_as_moves() {
    let e = env();
    put(&e, &e.admin, "draft.md", "text");
    put(&e, &e.admin, "Dir/one.md", "one");
    put(&e, &e.admin, "Dir/sub/two.md", "two");
    e.svc.rename(&e.admin, &e.brain.id, "draft.md", "Notes/final.md").unwrap();
    let put_side = &e.svc.history(&e.admin, &e.brain.id, "Notes/final.md", 5).unwrap()[0];
    assert_eq!((put_side.moved_from.as_deref(), put_side.moved_to.as_deref()), (Some("draft.md"), None));
    let recent = e.svc.recent_changes(&e.admin, &e.brain.id, 2).unwrap();
    let delete_side = recent.iter().find(|c| c.path == "draft.md").unwrap();
    assert_eq!(
        (delete_side.moved_from.as_deref(), delete_side.moved_to.as_deref()),
        (None, Some("Notes/final.md"))
    );
    assert_eq!(delete_side.commit_oid, put_side.commit_oid);

    e.svc.rename(&e.admin, &e.brain.id, "Dir", "Moved").unwrap();
    let two = &e.svc.history(&e.admin, &e.brain.id, "Moved/sub/two.md", 5).unwrap()[0];
    assert_eq!(two.moved_from.as_deref(), Some("Dir/sub/two.md"));
    // Ordinary changes carry neither.
    let plain = put(&e, &e.admin, "Moved/one.md", "edited");
    let edit = &e.svc.history(&e.admin, &e.brain.id, &plain.meta().path, 1).unwrap()[0];
    assert_eq!((edit.moved_from.as_deref(), edit.moved_to.as_deref()), (None, None));
}

/// Limits follow the account that created the brain, whoever writes, and
/// never apply to administrators.
#[test]
fn quotas_bind_members_and_the_brains_they_created() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    e.svc.store.set_setting("max_brains_per_member", "2").unwrap();
    e.svc.store.set_setting("max_storage_mb_per_member", "1").unwrap();
    let member = user(&e.svc, "member", Role::Member);
    let first = e.svc.create_brain(&member, "One").unwrap();
    let second = e.svc.create_brain(&member, "Two").unwrap();
    let refused = e.svc.create_brain(&member, "Three").unwrap_err();
    assert_eq!(
        (refused.kind, refused.code.as_str()),
        (memex_core::ErrorKind::Forbidden, "error-quota-brains")
    );
    for n in 0..4 {
        e.svc.create_brain(&e.admin, &format!("Admin {n}")).unwrap();
    }

    let write = |p: &Principal, brain: &Brain, path: &str, size: usize| {
        e.svc.write(p, &brain.id, path, vec![b'x'; size], WriteMode::Overwrite)
    };
    const KIB: usize = 1024;
    write(&member, &first, "a.bin", 600 * KIB).unwrap();
    // The limit counts both brains together.
    let over = write(&member, &second, "b.bin", 500 * KIB).unwrap_err();
    assert_eq!((over.kind, over.code.as_str()), (memex_core::ErrorKind::TooLarge, "error-quota-storage"));
    assert!(e.svc.stat(&member, &second.id, "b.bin").is_err(), "nothing was written");
    write(&member, &second, "b.bin", 400 * KIB).unwrap();
    // Someone else writing in the member's brain uses the member's space,
    // an administrator included.
    assert_eq!(write(&e.admin, &first, "c.bin", 100 * KIB).unwrap_err().code, "error-quota-storage");
    // Replacing a file counts the difference only; moving and deleting
    // always work.
    write(&member, &first, "a.bin", 610 * KIB).unwrap();
    assert_eq!(write(&member, &first, "a.bin", 700 * KIB).unwrap_err().code, "error-quota-storage");
    e.svc.rename(&member, &first.id, "a.bin", "moved.bin").unwrap();
    e.svc.delete(&member, &second.id, "b.bin", None).unwrap();
    write(&member, &first, "d.bin", 300 * KIB).unwrap();

    let usage = e.svc.usage(&member).unwrap();
    assert_eq!((usage.brains, usage.max_brains), (2, 2));
    assert_eq!((usage.storage_bytes, usage.max_storage_bytes), (910 * KIB as i64, 1024 * KIB as i64));
    assert_eq!(usage.owned.iter().map(|b| b.bytes).collect::<Vec<_>>(), vec![910 * KIB as i64, 0]);

    // The administrator's own brains have no limit.
    write(&e.admin, &e.brain, "big.bin", 2048 * KIB).unwrap();
    let admin_usage = e.svc.usage(&e.admin).unwrap();
    assert_eq!((admin_usage.max_brains, admin_usage.max_storage_bytes), (0, 0));
    assert_eq!(admin_usage.brains, 5);

    // A lowered limit blocks growth, not tidying up.
    e.svc.store.set_setting("max_storage_mb_per_member", "0").unwrap();
    write(&member, &first, "e.bin", 900 * KIB).unwrap();
    e.svc.store.set_setting("max_storage_mb_per_member", "1").unwrap();
    assert!(write(&member, &first, "f.bin", 1).is_err());
    write(&member, &first, "e.bin", 10).unwrap();
    e.svc.delete(&member, &first.id, "d.bin", None).unwrap();
}

/// Files that appeared on disk are recorded even over the limit: they are
/// there already, and hiding them from the index would lose track of them.
#[test]
fn files_found_on_disk_are_recorded_over_the_limit() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let member = user(&e.svc, "member", Role::Member);
    let brain = e.svc.create_brain(&member, "Mine").unwrap();
    e.svc.store.set_setting("max_storage_mb_per_member", "1").unwrap();
    std::fs::write(e.svc.brain_dir(&brain).join("dropped.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    assert_eq!(e.svc.reconcile(&brain.id).unwrap().added, 1);
    assert_eq!(e.svc.usage(&member).unwrap().storage_bytes, 2 * 1024 * 1024);
    assert_eq!(
        e.svc.write(&member, &brain.id, "n.md", b"x".to_vec(), WriteMode::Overwrite).unwrap_err().code,
        "error-quota-storage"
    );
}

/// Where anyone can sign up, the address of a member's brain does not tell
/// whether someone else already used the name.
#[test]
fn slugs_reveal_nothing_between_strangers() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let (ada, bob) = (user(&e.svc, "ada", Role::Member), user(&e.svc, "bob", Role::Member));
    // A team instance keeps its readable addresses.
    assert_eq!(e.svc.create_brain(&ada, "Notes").unwrap().slug, "notes");
    assert_eq!(e.svc.create_brain(&bob, "Notes").unwrap().slug, "notes-2");

    e.svc.store.set_setting("registration", "open").unwrap();
    let (first, second) =
        (e.svc.create_brain(&ada, "Plans").unwrap().slug, e.svc.create_brain(&bob, "Plans").unwrap().slug);
    for slug in [&first, &second] {
        let suffix = slug.strip_prefix("plans-").unwrap();
        assert!(suffix.len() == 6 && suffix.chars().all(|c| c.is_ascii_hexdigit()), "{slug}");
    }
    assert_ne!(first, second);
    assert!(e.svc.create_brain(&bob, &"x".repeat(80)).unwrap().slug.len() <= 48);
    assert_eq!(e.svc.create_brain(&e.admin, "Plans").unwrap().slug, "plans");
}

/// The trash is emptied only when a retention is set, and only of what has
/// been there longer; the history of the brain goes with its files.
#[test]
fn the_trash_is_emptied_after_the_retention() {
    let e = env();
    put(&e, &e.admin, "secret-project.md", "gone for good");
    let other = e.svc.create_brain(&e.admin, "Other").unwrap();
    e.svc.write(&e.admin, &other.id, "kept.md", b"kept".to_vec(), WriteMode::Overwrite).unwrap();
    let deleted_at = memex_core::now();
    e.svc.delete_brain(&e.admin, &e.brain.id).unwrap();
    let trash = e.svc.data_dir().join("trash");
    let trashed = || std::fs::read_dir(&trash).unwrap().count();
    let day = 86_400;

    // No retention: nothing is ever destroyed, however old.
    assert_eq!(e.svc.purge_trash(deleted_at + 10_000 * day).unwrap(), 0);
    assert_eq!(trashed(), 1);

    e.svc.store.set_setting(crate::TRASH_RETENTION_DAYS, "90").unwrap();
    assert_eq!(e.svc.purge_trash(deleted_at + 89 * day).unwrap(), 0);
    assert_eq!(trashed(), 1);
    // A folder that does not carry its date is aged by the file system's.
    std::fs::create_dir_all(trash.join("unnamed")).unwrap();
    let later = std::time::UNIX_EPOCH + std::time::Duration::from_secs((deleted_at + 100 * day) as u64);
    std::fs::File::open(trash.join("unnamed")).unwrap().set_modified(later).unwrap();
    assert_eq!(e.svc.purge_trash(deleted_at + 90 * day + 5).unwrap(), 1);
    assert_eq!(trashed(), 1);
    assert!(trash.join("unnamed").exists());
    assert_eq!(e.svc.purge_trash(deleted_at + 200 * day).unwrap(), 1);
    assert_eq!(trashed(), 0);

    // Files, history, index and rows of the deleted brain are gone; the
    // brain that was not deleted is untouched.
    assert!(!e.svc.history_dir(&e.brain).exists());
    assert!(!e.svc.index_dir(&e.brain).exists());
    assert!(e.svc.store.get_brain(&e.brain.id).unwrap().is_none());
    assert!(e.svc.store.list_files(&e.brain.id).unwrap().is_empty());
    assert_eq!(e.svc.read(&e.admin, &other.id, "kept.md").unwrap().bytes, b"kept");

    // The audit log says that it happened, not what was destroyed.
    let audit = e.svc.store.list_audit(None, 50).unwrap();
    let purges: Vec<_> = audit.iter().filter(|a| a.action == "trash.purged").collect();
    assert_eq!(purges.len(), 2);
    for entry in purges {
        assert_eq!(entry.target, "");
        assert!(entry.detail.starts_with("1 brain(s)"), "{}", entry.detail);
        assert!(!entry.detail.contains(&e.brain.slug));
    }
    // Nothing left: no further trace.
    assert_eq!(e.svc.purge_trash(deleted_at + 300 * day).unwrap(), 0);
    assert_eq!(e.svc.store.list_audit(None, 50).unwrap().len(), audit.len());
}

/// Deleting an account takes the brains it created to the trash, where an
/// administrator can still find them, and leaves the others alone.
#[test]
fn the_brains_of_a_deleted_account_go_to_the_trash() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let member = user(&e.svc, "member", Role::Member);
    let mine = e.svc.create_brain(&member, "Mine").unwrap();
    e.svc.write(&member, &mine.id, "n.md", b"kept".to_vec(), WriteMode::Overwrite).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "", &member.user_id, Level::Editor).unwrap();
    put(&e, &member, "theirs.md", "written in someone else's brain");

    let client = delegate(&member, &mine, "", Level::Editor);
    assert!(e.svc.trash_brains_created_by(&client).is_err(), "not something a client can do");
    assert_eq!(e.svc.trash_brains_created_by(&member).unwrap(), vec!["mine".to_string()]);
    assert!(e.svc.store.get_brain(&mine.id).unwrap().is_none());
    assert!(!e.svc.brain_dir(&mine).exists());
    let trashed: Vec<_> = std::fs::read_dir(e.svc.data_dir().join("trash"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("mine-"))
        .collect();
    assert_eq!(trashed.len(), 1);
    assert_eq!(std::fs::read(trashed[0].join("files/n.md")).unwrap(), b"kept");
    assert!(trashed[0].join("history.git").exists());
    assert!(e.svc.read(&e.admin, &e.brain.id, "theirs.md").is_ok());
    assert!(e.svc.trash_brains_created_by(&member).unwrap().is_empty());
}

#[test]
fn an_export_holds_what_the_caller_can_read() {
    let e = env();
    put(&e, &e.admin, "Clients/Martin/brief.md", "# Brief");
    put(&e, &e.admin, "Finance/budget.md", "secret");
    e.svc.write(&e.admin, &e.brain.id, "logo.bin", vec![0, 159, 146, 150], WriteMode::Overwrite).unwrap();
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Read).unwrap();

    let entries = |p: &Principal| {
        let mut archive = Vec::new();
        let count = e.svc.export(p, &e.brain.id, &mut archive).unwrap();
        let mut found = Vec::new();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
        for entry in tar.entries().unwrap() {
            let mut entry = entry.unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            found.push((entry.path().unwrap().to_string_lossy().into_owned(), bytes));
        }
        assert_eq!(count, found.len());
        found
    };
    let all = entries(&e.admin);
    assert_eq!(
        all.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(),
        vec!["mon-agence/Clients/Martin/brief.md", "mon-agence/Finance/budget.md", "mon-agence/logo.bin"]
    );
    assert_eq!(all[2].1, vec![0, 159, 146, 150]);
    let partial = entries(&guest);
    assert_eq!(partial, vec![("mon-agence/Clients/Martin/brief.md".to_string(), b"# Brief".to_vec())]);
    let stranger = user(&e.svc, "stranger", Role::Member);
    assert_eq!(e.svc.export(&stranger, &e.brain.id, Vec::new()).unwrap_err().code, "error-not-found");
}

/// On an open instance a folder is shared by typing an exact address; the
/// answer never depends on a lookup the owner could not make otherwise.
#[test]
fn sharing_by_e_mail_grants_or_waits() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let owner = user(&e.svc, "owner", Role::Member);
    let mate = user(&e.svc, "mate", Role::Member);
    let brain = e.svc.create_brain(&owner, "Clients").unwrap();
    e.svc.write(&owner, &brain.id, "Martin/brief.md", b"# Brief".to_vec(), WriteMode::Overwrite).unwrap();
    let share = |who: &Principal, path: &str, email: &str, level| {
        e.svc.share_by_email(who, &brain.id, path, email, level)
    };

    // A closed instance has a directory and nobody to wait for.
    assert_eq!(share(&owner, "", "new@example.test", Level::Read).unwrap_err().code, "error-not-found");
    e.svc.store.set_setting("registration", "open").unwrap();

    // Only owners share, only as reader or editor, only with an address.
    assert!(share(&mate, "", "x@example.test", Level::Read).is_err());
    assert_eq!(share(&owner, "", "mate@example.test", Level::Owner).unwrap_err().code, "error-invalid");
    assert_eq!(share(&owner, "", "not an address", Level::Read).unwrap_err().code, "error-invalid");
    assert_eq!(share(&owner, "", "Owner@Example.test", Level::Read).unwrap(), Shared::Nothing);

    // An account: the folder is theirs to read at once.
    let Shared::Granted(found) = share(&owner, "Martin", " Mate@Example.test ", Level::Read).unwrap() else {
        panic!("a confirmed account gets the grant")
    };
    assert_eq!(found.id, mate.user_id);
    assert!(e.svc.read(&mate, &brain.id, "Martin/brief.md").is_ok());
    assert!(e.svc.write(&mate, &brain.id, "Martin/x.md", b"x".to_vec(), WriteMode::Overwrite).is_err());
    assert!(e.svc.list_brains(&mate).unwrap().iter().any(|b| b.brain.id == brain.id));

    // No account: the share waits, and sharing again replaces it.
    assert_eq!(
        share(&owner, "", "new@example.test", Level::Read).unwrap(),
        Shared::Pending { email: "new@example.test".into() }
    );
    share(&owner, "", "NEW@example.test", Level::Editor).unwrap();
    let waiting = e.svc.list_pending_shares(&owner, &brain.id).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!((waiting[0].email.as_str(), waiting[0].level), ("new@example.test", Level::Editor));
    assert_eq!(waiting[0].expires_at - waiting[0].created_at, PENDING_SHARE_TTL);
    // A reader of the brain sees neither the grants nor what waits.
    assert!(e.svc.list_pending_shares(&mate, &brain.id).unwrap().is_empty());
    assert!(e.svc.cancel_pending_share(&mate, &brain.id, &waiting[0].id).is_err());
    e.svc.cancel_pending_share(&owner, &brain.id, &waiting[0].id).unwrap();
    assert!(e.svc.list_pending_shares(&owner, &brain.id).unwrap().is_empty());

    // An account id is no way around the address: it only works for
    // people who are in the brain already.
    let stranger = user(&e.svc, "stranger", Role::Member);
    assert_eq!(
        e.svc.set_grant(&owner, &brain.id, "", &stranger.user_id, Level::Read).unwrap_err().code,
        "error-not-found"
    );
    e.svc.set_grant(&owner, &brain.id, "Martin", &mate.user_id, Level::Editor).unwrap();
}

/// What is shared with someone counts for the owner of the brain only.
#[test]
fn a_collaborator_uses_the_owner_s_quota() {
    let e = env();
    for (key, value) in [
        ("allow_member_brains", "true"),
        ("registration", "open"),
        ("max_brains_per_member", "1"),
        ("max_storage_mb_per_member", "1"),
    ] {
        e.svc.store.set_setting(key, value).unwrap();
    }
    let owner = user(&e.svc, "owner", Role::Member);
    let mate = user(&e.svc, "mate", Role::Member);
    let shared = e.svc.create_brain(&owner, "Clients").unwrap();
    e.svc.share_by_email(&owner, &shared.id, "", "mate@example.test", Level::Editor).unwrap();

    // Owning nothing, the collaborator works in the shared brain.
    e.svc.write(&mate, &shared.id, "a.bin", vec![0; 700 * 1024], WriteMode::Overwrite).unwrap();
    let (mine, theirs) = (e.svc.usage(&mate).unwrap(), e.svc.usage(&owner).unwrap());
    assert_eq!((mine.brains, mine.storage_bytes), (0, 0));
    assert_eq!((theirs.brains, theirs.storage_bytes), (1, 700 * 1024));
    // The shared brain takes none of the collaborator's own allowance…
    let own = e.svc.create_brain(&mate, "Mine").unwrap();
    e.svc.write(&mate, &own.id, "b.bin", vec![0; 900 * 1024], WriteMode::Overwrite).unwrap();
    // …and what they write there is limited by the owner's.
    assert_eq!(
        e.svc.write(&mate, &shared.id, "c.bin", vec![0; 400 * 1024], WriteMode::Overwrite).unwrap_err().code,
        "error-quota-storage"
    );
    assert_eq!(e.svc.create_brain(&owner, "Second").unwrap_err().code, "error-quota-brains");
}

/// Where anyone can sign up, the administrator role opens no brain: an
/// administrator holds what was shared with them, like a member. Closing
/// registration gives the role its reach back, at once.
#[test]
fn an_administrator_of_an_open_instance_reads_only_their_brains() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let owner = user(&e.svc, "owner", Role::Member);
    let theirs = e.svc.create_brain(&owner, "Private").unwrap();
    e.svc
        .write(&owner, &theirs.id, "Journal/secret.md", b"# Secret\n\nzebra".to_vec(), WriteMode::Overwrite)
        .unwrap();
    e.svc
        .write(&owner, &theirs.id, "Shared/plan.md", b"# Plan\n\nzebra".to_vec(), WriteMode::Overwrite)
        .unwrap();
    put(&e, &e.admin, "mine.md", "# Mine");
    let b = theirs.id.as_str();
    let slugs = |p: &Principal| -> Vec<String> {
        e.svc.list_brains(p).unwrap().into_iter().map(|i| i.brain.slug).collect()
    };
    let hidden = |err: memex_core::Error| assert_eq!(err.kind, memex_core::ErrorKind::NotFound, "{err:?}");

    // Closed: the role opens everything.
    assert_eq!(slugs(&e.admin).len(), 2);
    assert!(e.svc.read(&e.admin, b, "Journal/secret.md").is_ok());

    e.svc.store.set_setting("registration", "open").unwrap();
    assert_eq!(slugs(&e.admin), vec![e.brain.slug.clone()]);
    hidden(e.svc.open_brain(&e.admin, b).unwrap_err());
    hidden(e.svc.open_brain(&e.admin, &theirs.slug).unwrap_err());
    hidden(e.svc.tree(&e.admin, b).unwrap_err());
    hidden(e.svc.read(&e.admin, b, "Journal/secret.md").unwrap_err());
    hidden(e.svc.stat(&e.admin, b, "Journal/secret.md").unwrap_err());
    hidden(e.svc.history(&e.admin, b, "Journal/secret.md", 10).unwrap_err());
    hidden(e.svc.read_version(&e.admin, b, "Journal/secret.md", 1).unwrap_err());
    hidden(e.svc.recent_changes(&e.admin, b, 10).unwrap_err());
    hidden(e.svc.changes_since(&e.admin, b, 0, 100).unwrap_err());
    hidden(e.svc.search(&e.admin, b, "zebra", 10).unwrap_err());
    hidden(e.svc.search_with(&e.admin, b, "zebra", 10, None).unwrap_err());
    hidden(e.svc.retrieve(&e.admin, b, "zebra", &RetrieveOptions::default()).unwrap_err());
    hidden(e.svc.graph(&e.admin, b).unwrap_err());
    hidden(e.svc.links(&e.admin, b, "Journal/secret.md").unwrap_err());
    hidden(e.svc.export(&e.admin, b, Vec::new()).unwrap_err());
    hidden(e.svc.list_grants(&e.admin, b).unwrap_err());
    hidden(e.svc.list_pending_shares(&e.admin, b).unwrap_err());
    hidden(e.svc.write(&e.admin, b, "x.md", b"x".to_vec(), WriteMode::Overwrite).unwrap_err());
    hidden(e.svc.mkdir(&e.admin, b, "Dir").unwrap_err());
    hidden(e.svc.delete(&e.admin, b, "Journal", None).unwrap_err());
    hidden(e.svc.rename(&e.admin, b, "Journal", "Diary").unwrap_err());
    hidden(e.svc.rename_brain(&e.admin, b, "Seen").unwrap_err());
    hidden(e.svc.set_grant(&e.admin, b, "", &e.admin.user_id, Level::Owner).unwrap_err());
    hidden(e.svc.share_by_email(&e.admin, b, "", "admin@example.test", Level::Editor).unwrap_err());
    // An AI client acting for the administrator is held to the same.
    let client = delegate(&e.admin, &theirs, "", Level::Editor);
    assert_eq!(slugs(&client), Vec::<String>::new());
    hidden(e.svc.read(&client, b, "Journal/secret.md").unwrap_err());
    // Their own brain is untouched.
    assert_eq!(paths(&e, &e.admin), vec!["mine.md"]);

    // Shared with them, a folder is theirs to read, and nothing else is.
    e.svc.share_by_email(&owner, b, "Shared", "admin@example.test", Level::Read).unwrap();
    assert_eq!(slugs(&e.admin).len(), 2);
    let seen: Vec<String> = e.svc.tree(&e.admin, b).unwrap().into_iter().map(|t| t.path).collect();
    assert_eq!(seen, vec!["Shared", "Shared/plan.md"]);
    hidden(e.svc.read(&e.admin, b, "Journal/secret.md").unwrap_err());
    let hits = e.svc.search(&e.admin, b, "zebra", 10).unwrap();
    assert_eq!(hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), vec!["Shared/plan.md"]);
    assert_eq!(
        e.svc.write(&e.admin, b, "Shared/plan.md", b"x".to_vec(), WriteMode::Overwrite).unwrap_err().kind,
        memex_core::ErrorKind::Forbidden
    );
    // A folder holding something they cannot write is not theirs to delete.
    assert!(e.svc.delete(&e.admin, b, "Shared", None).is_err());

    // Closed again: unchanged from before, with no migration.
    e.svc.store.set_setting("registration", "closed").unwrap();
    assert_eq!(slugs(&e.admin).len(), 2);
    assert!(e.svc.read(&e.admin, b, "Journal/secret.md").is_ok());
    assert_eq!(e.svc.open_brain(&e.admin, b).unwrap().1.level(""), Level::Owner);
}

/// Handling abuse does not take reading: an administrator of an open
/// instance deletes a brain, or an account with its brains, unseen.
#[test]
fn an_administrator_removes_what_they_cannot_open() {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    e.svc.store.set_setting("registration", "open").unwrap();
    let owner = user(&e.svc, "owner", Role::Member);
    let first = e.svc.create_brain(&owner, "First").unwrap();
    let second = e.svc.create_brain(&owner, "Second").unwrap();
    e.svc.write(&owner, &first.id, "a.md", b"a".to_vec(), WriteMode::Overwrite).unwrap();

    assert!(e.svc.open_brain(&e.admin, &first.id).is_err());
    // Not through an AI client, and not by a member who is not the owner.
    assert!(e.svc.delete_brain(&delegate(&e.admin, &first, "", Level::Editor), &first.id).is_err());
    let other = user(&e.svc, "other", Role::Member);
    assert_eq!(e.svc.delete_brain(&other, &first.id).unwrap_err().kind, memex_core::ErrorKind::NotFound);
    e.svc.delete_brain(&e.admin, &first.slug).unwrap();
    assert!(e.svc.store.get_brain(&first.id).unwrap().is_none());
    assert_eq!(
        e.svc.delete_brain(&e.admin, "no-such-brain").unwrap_err().kind,
        memex_core::ErrorKind::NotFound
    );

    assert!(e.svc.trash_brains_of_deleted_account(&other, &owner.user_id).is_err());
    assert_eq!(e.svc.trash_brains_of_deleted_account(&e.admin, &owner.user_id).unwrap(), vec![second.slug]);
    assert!(e.svc.store.get_brain(&second.id).unwrap().is_none());
    // The files are in the trash, not destroyed.
    let trashed = std::fs::read_dir(e.svc.data_dir().join("trash")).unwrap().count();
    assert_eq!(trashed, 2);
}
