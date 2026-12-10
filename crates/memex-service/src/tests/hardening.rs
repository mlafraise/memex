//! Regression tests of the security review: what a path's past, a folder
//! move, a grant, a link or the administrator role must not give away.

use super::*;
use memex_core::ChangeOp;
use std::sync::Arc;

fn member_env() -> (Env, Principal) {
    let e = env();
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let owner = user(&e.svc, "owner", Role::Member);
    (e, owner)
}

fn code<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().code
}

/// The files a replica ends with after applying `changes` in order.
fn replay(changes: &[Change]) -> std::collections::BTreeMap<String, String> {
    let mut files = std::collections::BTreeMap::new();
    for change in changes {
        match &change.hash {
            Some(hash) if change.op == ChangeOp::Put => files.insert(change.path.clone(), hash.clone()),
            _ => files.remove(&change.path),
        };
    }
    files
}

#[test]
fn a_recreated_path_does_not_unlock_its_earlier_life() {
    let e = env();
    let b = e.brain.id.as_str();
    let secret = put(&e, &e.admin, "Drafts/merger.md", "CONFIDENTIAL v1").meta().hash.clone();
    e.svc.rename(&e.admin, b, "Drafts/merger.md", "Private/merger.md").unwrap();
    let kept_v1 = put(&e, &e.admin, "Drafts/kept.md", "kept v1").meta().clone();
    put(&e, &e.admin, "Drafts/kept.md", "kept v2");
    put(&e, &e.admin, "Drafts/gone.md", "bye");
    e.svc.delete(&e.admin, b, "Drafts/gone.md", None).unwrap();

    // Arrives afterwards, with the right to edit the folder.
    let editor = user(&e.svc, "editor", Role::Member);
    e.svc.set_grant(&e.admin, b, "Drafts", &editor.user_id, Level::Editor).unwrap();

    // The log tells of the emptied paths only that they are empty.
    let (log, _) = e.svc.changes_since(&editor, b, 0, 1000).unwrap();
    assert!(log.iter().all(|c| c.hash.as_deref() != Some(secret.as_str())), "{log:?}");
    assert!(log.iter().all(|c| c.prev_hash.as_deref() != Some(secret.as_str())), "{log:?}");
    let about = |log: &[Change], path: &str| -> Vec<(ChangeOp, Option<String>)> {
        log.iter().filter(|c| c.path == path).map(|c| (c.op, c.prev_hash.clone())).collect()
    };
    assert_eq!(about(&log, "Drafts/merger.md"), vec![(ChangeOp::Delete, None)]);
    assert_eq!(about(&log, "Drafts/gone.md"), vec![(ChangeOp::Delete, None)]);
    assert!(log.iter().all(|c| c.moved_to.is_none()), "{log:?}");
    assert_eq!(about(&log, "Drafts/kept.md").len(), 2);
    let recent = e.svc.recent_changes(&editor, b, 100).unwrap();
    assert!(recent.iter().all(|c| c.hash.as_deref() != Some(secret.as_str())));
    assert!(code(e.svc.history(&editor, b, "Drafts/merger.md", 10)) == "error-not-found");

    // Putting a file back at the old path opens nothing of what stood there.
    put(&e, &editor, "Drafts/merger.md", "");
    let history = e.svc.history(&editor, b, "Drafts/merger.md", 10).unwrap();
    assert_eq!(history.len(), 1, "{history:?}");
    assert_eq!(history[0].seq, e.svc.stat(&editor, b, "Drafts/merger.md").unwrap().seq);
    assert!(e.svc.read_version(&editor, b, "Drafts/merger.md", 1).is_err());
    assert!(e.svc.read_by_hash(&editor, b, "Drafts/merger.md", &secret).is_err());
    let (log, _) = e.svc.changes_since(&editor, b, 0, 1000).unwrap();
    assert_eq!(about(&log, "Drafts/merger.md").len(), 1, "{log:?}");
    assert!(log.iter().all(|c| c.hash.as_deref() != Some(secret.as_str())), "{log:?}");
    // Same with a path that was deleted, not moved.
    put(&e, &editor, "Drafts/gone.md", "again");
    assert_eq!(e.svc.history(&editor, b, "Drafts/gone.md", 10).unwrap().len(), 1);
    let bye = memex_core::content_hash(b"bye");
    assert!(e.svc.read_by_hash(&editor, b, "Drafts/gone.md", &bye).is_err());

    // The history of a file that never left its path is whole.
    assert_eq!(e.svc.history(&editor, b, "Drafts/kept.md", 10).unwrap().len(), 2);
    assert_eq!(e.svc.read_version(&editor, b, "Drafts/kept.md", kept_v1.seq).unwrap(), b"kept v1");
    assert_eq!(e.svc.read_by_hash(&editor, b, "Drafts/kept.md", &kept_v1.hash).unwrap(), b"kept v1");

    // A replica reading the log from the start ends with what exists.
    let (log, _) = e.svc.changes_since(&editor, b, 0, 1000).unwrap();
    let tree: std::collections::BTreeMap<String, String> =
        e.svc.tree(&editor, b).unwrap().into_iter().filter_map(|t| Some((t.path, t.hash?))).collect();
    assert_eq!(replay(&log), tree);

    // An owner of the path still reads all of it.
    assert_eq!(e.svc.history(&e.admin, b, "Drafts/merger.md", 10).unwrap().len(), 3);
    assert_eq!(e.svc.read_by_hash(&e.admin, b, "Drafts/merger.md", &secret).unwrap(), b"CONFIDENTIAL v1");
    assert_eq!(e.svc.read_version(&e.admin, b, "Drafts/merger.md", 1).unwrap(), b"CONFIDENTIAL v1");
    let (all, _) = e.svc.changes_since(&e.admin, b, 0, 1000).unwrap();
    assert!(all.iter().any(|c| c.hash.as_deref() == Some(secret.as_str())));
}

#[test]
fn a_move_that_would_build_an_invalid_path_is_refused_whole() {
    let e = env();
    let b = e.brain.id.as_str();
    let deep = |c: char| (0..4).map(|_| c.to_string().repeat(200)).collect::<Vec<_>>().join("/");
    let file = format!("src/{}/n.md", deep('a'));
    put(&e, &e.admin, &file, "n");
    put(&e, &e.admin, "src/top.md", "top");
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, b, "src", &guest.user_id, Level::Read).unwrap();
    let before = (paths(&e, &e.admin), e.svc.store.get_brain(b).unwrap().unwrap().seq);

    let err = e.svc.rename(&e.admin, b, "src", &deep('b')).unwrap_err();
    assert_eq!((err.kind, err.code.as_str()), (memex_core::ErrorKind::Invalid, "error-path-invalid"));
    // Nothing was written: same files, same log, same rights.
    assert_eq!((paths(&e, &e.admin), e.svc.store.get_brain(b).unwrap().unwrap().seq), before);
    assert_eq!(e.svc.store.user_grants(b, &guest.user_id).unwrap(), vec![("src".to_string(), Level::Read)]);
    assert!(e.svc.read(&guest, b, "src/top.md").is_ok());
    // A destination that fits is fine.
    e.svc.rename(&e.admin, b, "src", "dst").unwrap();
    assert!(e.svc.read(&guest, b, &file.replacen("src", "dst", 1)).is_ok());
}

/// A row with a path that is not one any more, as an earlier version
/// could leave behind, with its file.
fn plant_unusable(e: &Env, path: &str) {
    let file = e.svc.brains_dir().join(&e.brain.slug).join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "stray").unwrap();
    let row = memex_store::NewChange {
        path: path.to_string(),
        op: ChangeOp::Put,
        hash: Some(memex_core::content_hash(b"stray")),
        size: 5,
        blob_oid: None,
        author_id: None,
        author_name: "old".into(),
        via: "web".into(),
        client: None,
        commit_oid: None,
        at: None,
        moved_from: None,
        moved_to: None,
    };
    e.svc.store.record_changes(&e.brain.id, &[row]).unwrap();
    assert!(memex_core::NotePath::parse(path).is_err());
}

#[test]
fn a_brain_holding_an_unusable_path_stays_usable() {
    let e = env();
    let b = e.brain.id.as_str();
    put(&e, &e.admin, "Old/fine.md", "fine");
    put(&e, &e.admin, "Other/a.md", "a");
    let long = format!("Old/{}/n.md", (0..6).map(|_| "x".repeat(200)).collect::<Vec<_>>().join("/"));
    assert!(long.len() > 1024);
    plant_unusable(&e, &long);
    plant_unusable(&e, "Old/a\\b.md");

    // Listed without the rows that cannot be named.
    let files = |p: &Principal| -> Vec<String> {
        e.svc.tree(p, b).unwrap().into_iter().filter(|t| !t.is_dir).map(|t| t.path).collect()
    };
    assert_eq!(files(&e.admin), vec!["Old/fine.md", "Other/a.md"]);
    let (log, _) = e.svc.changes_since(&e.admin, b, 0, 100).unwrap();
    assert_eq!(log.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), vec!["Old/fine.md", "Other/a.md"]);
    e.svc.reconcile(b).unwrap();
    assert_eq!(e.svc.store.list_files(b).unwrap().len(), 4);

    // Other folders move, and the folder holding them is deleted with them.
    e.svc.rename(&e.admin, b, "Other", "Moved").unwrap();
    assert_eq!(e.svc.delete(&e.admin, b, "Old", None).unwrap(), 3);
    assert_eq!(paths(&e, &e.admin), vec!["Moved", "Moved/a.md"]);
    let left: Vec<String> = e.svc.store.list_files(b).unwrap().into_iter().map(|f| f.path).collect();
    assert_eq!(left, vec!["Moved/a.md"]);
    assert!(!e.svc.brains_dir().join(&e.brain.slug).join("Old").exists());
}

#[test]
fn moving_a_folder_leaves_its_unusable_rows_and_their_rights_in_place() {
    let e = env();
    let b = e.brain.id.as_str();
    put(&e, &e.admin, "Hidden/a.md", "a");
    plant_unusable(&e, "Hidden/a\\b.md");
    let reader = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, b, "", &reader.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, b, "Hidden", &reader.user_id, Level::None).unwrap();

    e.svc.rename(&e.admin, b, "Hidden", "Elsewhere").unwrap();
    // The old folder still holds the file that could not be moved.
    assert_eq!(paths(&e, &e.admin), vec!["Elsewhere", "Elsewhere/a.md", "Hidden"]);
    let mut grants = e.svc.store.user_grants(b, &reader.user_id).unwrap();
    grants.sort();
    assert_eq!(
        grants,
        vec![
            (String::new(), Level::Read),
            ("Elsewhere".to_string(), Level::None),
            ("Hidden".to_string(), Level::None)
        ]
    );
}

#[test]
fn a_moved_folder_is_never_announced_before_its_rights() {
    let e = env();
    let b = e.brain.id.clone();
    put(&e, &e.admin, "Hidden/Deep/secret.md", "secret");
    put(&e, &e.admin, "Hidden/plan.md", "plan");
    let reader = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &b, "", &reader.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &b, "Hidden", &reader.user_id, Level::None).unwrap();
    let partner = user(&e.svc, "partner", Role::Guest);
    e.svc.set_grant(&e.admin, &b, "Hidden/Deep", &partner.user_id, Level::Read).unwrap();

    // What a listener of the events would be allowed to read of each
    // change, judged at the very moment the change is announced.
    let announced = Arc::new(Mutex::new(Vec::new()));
    let (seen, who, brain) = (announced.clone(), reader.clone(), e.brain.clone());
    *e.svc.emit_observer.lock().unwrap() = Some(Box::new(move |svc, event| {
        if let Event::Changed { change, .. } = event {
            let readable = svc.access(&who, &brain).unwrap().can_read(&change.path);
            seen.lock().unwrap().push((change.path.clone(), readable));
        }
    }));
    e.svc.rename(&e.admin, &b, "Hidden", "Shown").unwrap();
    *e.svc.emit_observer.lock().unwrap() = None;

    let announced = announced.lock().unwrap().clone();
    assert_eq!(announced.len(), 4, "{announced:?}");
    assert!(announced.iter().any(|(path, _)| path == "Shown/Deep/secret.md"));
    let leaked: Vec<_> = announced.iter().filter(|(_, readable)| *readable).collect();
    assert!(leaked.is_empty(), "announced while readable: {leaked:?}");

    // Afterwards the rights are where the folder is; the deny stays on
    // the old path too, whose history it keeps hiding.
    assert!(e.svc.read(&reader, &b, "Shown/plan.md").is_err());
    assert!(e.svc.read(&partner, &b, "Shown/Deep/secret.md").is_ok());
    assert_eq!(
        e.svc.store.user_grants(&b, &partner.user_id).unwrap(),
        vec![("Shown/Deep".into(), Level::Read)]
    );
    let mut denied = e.svc.store.user_grants(&b, &reader.user_id).unwrap();
    denied.sort();
    assert_eq!(
        denied,
        vec![(String::new(), Level::Read), ("Hidden".into(), Level::None), ("Shown".into(), Level::None)]
    );
}

#[test]
fn an_owner_above_keeps_the_say_below() {
    let (e, owner) = member_env();
    let brain = e.svc.create_brain(&owner, "Studio").unwrap();
    let b = brain.id.as_str();
    e.svc.write(&owner, b, "Team/plan.md", b"plan".to_vec(), WriteMode::Overwrite).unwrap();
    let lead = user(&e.svc, "lead", Role::Member);
    let mate = user(&e.svc, "mate", Role::Member);
    e.svc.set_grant(&owner, b, "Team", &lead.user_id, Level::Owner).unwrap();
    e.svc.set_grant(&lead, b, "Team", &mate.user_id, Level::Read).unwrap();

    // The person a folder was delegated to cannot shut its owner out.
    for level in [Level::None, Level::Read, Level::Editor] {
        assert_eq!(code(e.svc.set_grant(&lead, b, "Team", &owner.user_id, level)), "error-grant-owner-above");
        assert_eq!(
            code(e.svc.set_grant(&lead, b, "Team/Sub", &owner.user_id, level)),
            "error-grant-owner-above"
        );
    }
    assert_eq!(
        e.svc.share_by_email(&lead, b, "Team", "owner@example.test", Level::Read).unwrap(),
        Shared::Nothing
    );
    assert_eq!(e.svc.store.user_grants(b, &owner.user_id).unwrap(), vec![(String::new(), Level::Owner)]);
    assert!(e.svc.read(&owner, b, "Team/plan.md").is_ok());

    // A deny left by an earlier version does not take the folder away
    // from its owner: they still list its grants and remove that one.
    let deny = |path: &str| {
        let grant = memex_core::Grant {
            brain_id: b.into(),
            path: path.into(),
            user_id: owner.user_id.clone(),
            level: Level::None,
        };
        e.svc.store.set_grant(&grant).unwrap();
    };
    deny("Team");
    assert!(e.svc.read(&owner, b, "Team/plan.md").is_err());
    let listed = e.svc.list_grants(&owner, b).unwrap();
    assert!(listed.iter().any(|g| g.path == "Team" && g.user_id == mate.user_id), "{listed:?}");
    assert!(listed.iter().any(|g| g.path == "Team" && g.user_id == owner.user_id && g.level == Level::None));
    e.svc.set_grant(&owner, b, "Team", &mate.user_id, Level::Editor).unwrap();
    e.svc.remove_grant(&owner, b, "Team", &owner.user_id).unwrap();
    assert!(e.svc.read(&owner, b, "Team/plan.md").is_ok());

    // Owning a folder gives no say above or beside it.
    assert_eq!(code(e.svc.set_grant(&lead, b, "", &mate.user_id, Level::Read)), "error-forbidden");
    assert_eq!(code(e.svc.set_grant(&lead, b, "Other", &mate.user_id, Level::Read)), "error-forbidden");
    assert!(e.svc.list_grants(&lead, b).unwrap().iter().all(|g| g.path == "Team"));
    assert_eq!(code(e.svc.set_grant(&mate, b, "Team", &mate.user_id, Level::Owner)), "error-forbidden");
}

#[test]
fn a_brain_keeps_an_owner() {
    let (e, owner) = member_env();
    let brain = e.svc.create_brain(&owner, "Studio").unwrap();
    let b = brain.id.as_str();
    let other = user(&e.svc, "other", Role::Member);
    e.svc.set_grant(&owner, b, "", &other.user_id, Level::Editor).unwrap();

    assert_eq!(code(e.svc.remove_grant(&owner, b, "", &owner.user_id)), "error-last-owner");
    for level in [Level::None, Level::Read, Level::Editor] {
        assert_eq!(code(e.svc.set_grant(&owner, b, "", &owner.user_id, level)), "error-last-owner");
    }
    // An administrator who opens the brain cannot orphan it either.
    assert_eq!(code(e.svc.remove_grant(&e.admin, b, "", &owner.user_id)), "error-last-owner");
    assert_eq!(
        e.svc.share_by_email(&e.admin, b, "", "owner@example.test", Level::Read).unwrap(),
        Shared::Nothing
    );
    assert_eq!(e.svc.store.root_owner_ids(b).unwrap(), vec![owner.user_id.clone()]);
    // Grants that are not the last owner's go as before.
    e.svc.remove_grant(&owner, b, "", &other.user_id).unwrap();

    // With a second owner, the first may step down or leave.
    e.svc.set_grant(&owner, b, "", &other.user_id, Level::Owner).unwrap();
    e.svc.set_grant(&owner, b, "", &owner.user_id, Level::Editor).unwrap();
    assert_eq!(code(e.svc.remove_grant(&other, b, "", &other.user_id)), "error-last-owner");
    e.svc.remove_grant(&other, b, "", &owner.user_id).unwrap();
    assert_eq!(e.svc.store.root_owner_ids(b).unwrap(), vec![other.user_id.clone()]);
}

#[test]
fn a_link_resolves_among_what_the_caller_reads() {
    let e = env();
    let b = e.brain.id.as_str();
    // For someone who reads everything, `plan` is the note closest to the
    // root; the one in `Clients` comes second.
    put(&e, &e.admin, "HR/plan.md", "# Plan\n\nredundancies");
    put(&e, &e.admin, "Clients/Archive/plan.md", "# Plan\n\nold client plan");
    put(&e, &e.admin, "Clients/brief.md", "# Brief\n\nzanzibar, see [[plan]] and [[missing]].");
    put(&e, &e.admin, "Clients/old.md", "---\nsuperseded_by: \"[[plan]]\"\n---\n# Old\n");
    let all = e.svc.links(&e.admin, b, "Clients/brief.md").unwrap();
    assert_eq!(all.outgoing, vec!["HR/plan.md"]);

    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, b, "Clients", &guest.user_id, Level::Read).unwrap();
    // Reading `Clients` only, the link reaches the plan found there. Were
    // it reported as broken, the guest would learn that a better placed
    // `plan` exists where they cannot look.
    let seen = e.svc.links(&guest, b, "Clients/brief.md").unwrap();
    assert_eq!(seen.outgoing, vec!["Clients/Archive/plan.md"]);
    assert_eq!(seen.unresolved, vec!["missing"]);
    let back = e.svc.links(&guest, b, "Clients/Archive/plan.md").unwrap();
    assert_eq!(back.incoming, vec!["Clients/brief.md"]);
    let graph = e.svc.graph_with(&guest, b, true).unwrap();
    assert!(graph
        .edges
        .iter()
        .any(|x| x.source == "Clients/brief.md" && x.target == "Clients/Archive/plan.md"));
    assert!(graph.nodes.iter().all(|n| n.path.starts_with("Clients/")));
    let old = "---\nsuperseded_by: \"[[plan]]\"\n---\n# Old\n";
    assert_eq!(
        e.svc.superseding_note(&guest, b, "Clients/old.md", old).unwrap().as_deref(),
        Some("Clients/Archive/plan.md")
    );
    assert_eq!(
        e.svc.superseding_note(&e.admin, b, "Clients/old.md", old).unwrap().as_deref(),
        Some("HR/plan.md")
    );
    // The linked notes search lists follow the same rule.
    let options = RetrieveOptions { neighbors: 5, ..Default::default() };
    let found = e.svc.retrieve(&guest, b, "zanzibar", &options).unwrap();
    let brief = found.results.iter().find(|r| r.path == "Clients/brief.md").unwrap();
    assert_eq!(
        brief.links.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(),
        vec!["Clients/Archive/plan.md"]
    );
    let found = e.svc.retrieve(&e.admin, b, "zanzibar", &options).unwrap();
    let brief = found.results.iter().find(|r| r.path == "Clients/brief.md").unwrap();
    assert_eq!(brief.links.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), vec!["HR/plan.md"]);
}

#[test]
fn what_came_while_registration_was_open_stays_closed_to_administrators() {
    let (e, _) = member_env();
    let hidden = |err: memex_core::Error| assert_eq!(err.kind, memex_core::ErrorKind::NotFound, "{err:?}");
    // Before anyone could sign up: the role opens the brain, and will again.
    let early = user(&e.svc, "early", Role::Member);
    let team = e.svc.create_brain(&early, "Team").unwrap();

    e.svc.store.set_setting("registration", "open").unwrap();
    let lin = user(&e.svc, "lin", Role::Member);
    let journal = e.svc.create_brain(&lin, "Journal").unwrap();
    let b = journal.id.as_str();
    e.svc.write(&lin, b, "Private/secret.md", b"# Secret\n\nzebra".to_vec(), WriteMode::Overwrite).unwrap();
    e.svc.store.set_setting("registration", "closed").unwrap();
    // Created once registration closed again, by someone who came while
    // it was open: theirs like the first.
    let later = e.svc.create_brain(&lin, "Later").unwrap();
    e.svc.write(&lin, &later.id, "n.md", b"zebra".to_vec(), WriteMode::Overwrite).unwrap();

    assert!(e.svc.admin_reads_all(&e.admin));
    assert!(e.svc.admin_reads(&e.admin, &team.id) && e.svc.open_brain(&e.admin, &team.id).is_ok());
    for brain in [b, later.id.as_str()] {
        assert!(!e.svc.admin_reads(&e.admin, brain));
        hidden(e.svc.open_brain(&e.admin, brain).unwrap_err());
        hidden(e.svc.tree(&e.admin, brain).unwrap_err());
        hidden(e.svc.search(&e.admin, brain, "zebra", 10).unwrap_err());
        hidden(e.svc.retrieve(&e.admin, brain, "zebra", &RetrieveOptions::default()).unwrap_err());
        hidden(e.svc.recent_changes(&e.admin, brain, 10).unwrap_err());
        hidden(e.svc.changes_since(&e.admin, brain, 0, 100).unwrap_err());
        hidden(e.svc.graph(&e.admin, brain).unwrap_err());
        hidden(e.svc.export(&e.admin, brain, Vec::new()).unwrap_err());
        hidden(e.svc.list_grants(&e.admin, brain).unwrap_err());
        hidden(e.svc.list_pending_shares(&e.admin, brain).unwrap_err());
        hidden(e.svc.rename_brain(&e.admin, brain, "Seen").unwrap_err());
        hidden(e.svc.set_grant(&e.admin, brain, "", &e.admin.user_id, Level::Owner).unwrap_err());
        hidden(e.svc.write(&e.admin, brain, "x.md", b"x".to_vec(), WriteMode::Overwrite).unwrap_err());
        assert!(!e.svc.brain_audience(brain).unwrap().contains(&e.admin.user_id));
    }
    hidden(e.svc.read(&e.admin, b, "Private/secret.md").unwrap_err());
    hidden(e.svc.history(&e.admin, b, "Private/secret.md", 10).unwrap_err());
    hidden(e.svc.read_version(&e.admin, b, "Private/secret.md", 1).unwrap_err());
    let slugs: Vec<String> = e.svc.list_brains(&e.admin).unwrap().into_iter().map(|i| i.brain.slug).collect();
    assert!(!slugs.contains(&journal.slug) && !slugs.contains(&later.slug) && slugs.contains(&team.slug));
    assert!(e.svc.account_is_private(&lin.user_id).unwrap());
    assert!(!e.svc.account_is_private(&early.user_id).unwrap());
    assert!(e.svc.store.registration_was_open() && !e.svc.registration_open());

    // What the role still shows: that the brain exists, and whose it is.
    let listed = e.svc.admin_brains(&e.admin).unwrap();
    let of = |name: &str| listed.iter().find(|x| x.name == name).unwrap();
    assert_eq!(listed.len(), 4);
    assert!(of("Journal").private && of("Later").private && !of("Team").private);
    assert_eq!(
        of("Journal").owners.iter().map(|o| o.email.as_str()).collect::<Vec<_>>(),
        vec!["lin@example.test"]
    );
    let shown = serde_json::to_value(of("Journal")).unwrap();
    let mut keys: Vec<&String> = shown.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["id", "name", "owners", "private"]);
    assert!(e.svc.admin_brains(&lin).is_err());
    assert!(e.svc.admin_brains(&delegate(&e.admin, &journal, "", Level::Editor)).is_err());

    // A folder shared with the administrator is theirs like anyone's, and
    // the role still removes what it cannot open.
    e.svc.share_by_email(&lin, b, "Shared", "admin@example.test", Level::Read).unwrap();
    assert!(e.svc.open_brain(&e.admin, b).is_ok());
    hidden(e.svc.read(&e.admin, b, "Private/secret.md").unwrap_err());
    e.svc.delete_brain(&e.admin, &later.id).unwrap();
}
