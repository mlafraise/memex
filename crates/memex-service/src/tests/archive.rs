//! Soft forgetting: archived notes and passages, "superseded by", reads.

use super::*;
use memex_archive::{END_MARKER, START_MARKER};

fn text(e: &Env, path: &str) -> String {
    let file = e.svc.brains_dir().join(&e.brain.slug).join(path);
    std::fs::read_to_string(file).unwrap()
}

fn archive(e: &Env, p: &Principal, paths: &[&str], archived: bool) -> Result<Vec<FileMeta>> {
    let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    e.svc.set_archived(p, &e.brain.id, &paths, archived)
}

fn entries(e: &Env, path: &str) -> Vec<Change> {
    e.svc.history(&e.admin, &e.brain.id, path, 100).unwrap()
}

fn found(e: &Env, p: &Principal, query: &str, include_archived: bool) -> Vec<String> {
    let mut hits: Vec<String> = e
        .svc
        .search_in(p, &e.brain.id, query, 20, None, include_archived)
        .unwrap()
        .hits
        .into_iter()
        .map(|h| h.path)
        .collect();
    hits.sort();
    hits
}

fn graph_nodes(e: &Env, include_archived: bool) -> Vec<String> {
    e.svc
        .graph_with(&e.admin, &e.brain.id, include_archived)
        .unwrap()
        .nodes
        .into_iter()
        .map(|n| n.path)
        .collect()
}

#[test]
fn an_archived_note_stays_put_and_leaves_search_and_the_graph() {
    let e = env();
    let original = "# Plan 2019\n\nThe zanzibar plan, see [[Now]].\n";
    put(&e, &e.admin, "Old/plan.md", original);
    put(&e, &e.admin, "Now.md", "# Now\n\nThe zanzibar plan of today, after [[plan]].\n");
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Now.md", "Old/plan.md"]);

    let meta = archive(&e, &e.admin, &["Old/plan.md"], true).unwrap().remove(0);
    // The state is in the note, where sync, export and other editors find it.
    assert_eq!(text(&e, "Old/plan.md"), format!("---\narchived: true\n---\n{original}"));
    assert_eq!(meta.hash, memex_core::content_hash(text(&e, "Old/plan.md").as_bytes()));
    // Still listed (marked), readable and editable.
    let tree = e.svc.tree(&e.admin, &e.brain.id).unwrap();
    let flags: Vec<(&str, bool)> = tree.iter().map(|t| (t.path.as_str(), t.archived)).collect();
    assert_eq!(flags, [("Now.md", false), ("Old", false), ("Old/plan.md", true)]);
    assert!(e.svc.read(&e.admin, &e.brain.id, "Old/plan.md").is_ok());
    // Out of search and of the graph, unless asked for.
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Now.md"]);
    assert_eq!(found(&e, &e.admin, "zanzibar", true), ["Now.md", "Old/plan.md"]);
    assert_eq!(graph_nodes(&e, false), ["Now.md"]);
    assert!(e.svc.graph(&e.admin, &e.brain.id).unwrap().edges.is_empty());
    let whole = e.svc.graph_with(&e.admin, &e.brain.id, true).unwrap();
    assert_eq!(
        whole.nodes.iter().filter(|n| n.archived).map(|n| n.path.as_str()).collect::<Vec<_>>(),
        ["Old/plan.md"]
    );
    assert_eq!(whole.edges.len(), 2);
    // Backlinks of a live note still name the archived one.
    assert_eq!(e.svc.links(&e.admin, &e.brain.id, "Now.md").unwrap().incoming, ["Old/plan.md"]);

    // One action, one entry of the history; asking again adds none.
    assert_eq!(entries(&e, "Old/plan.md").len(), 2);
    archive(&e, &e.admin, &["Old/plan.md"], true).unwrap();
    assert_eq!(entries(&e, "Old/plan.md").len(), 2);

    // Editing an archived note keeps it archived.
    put(&e, &e.admin, "Old/plan.md", &text(&e, "Old/plan.md").replace("2019", "2018"));
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Now.md"]);

    // Restoring is one action too, and gives the note back as it was.
    archive(&e, &e.admin, &["Old/plan.md"], false).unwrap();
    assert_eq!(text(&e, "Old/plan.md"), original.replace("2019", "2018"));
    assert_eq!(entries(&e, "Old/plan.md").len(), 4);
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Now.md", "Old/plan.md"]);
    assert_eq!(graph_nodes(&e, false), ["Now.md", "Old/plan.md"]);
    assert!(e.svc.tree(&e.admin, &e.brain.id).unwrap().iter().all(|t| !t.archived));
}

#[test]
fn several_notes_are_archived_as_one_entry_or_not_at_all() {
    let e = env();
    for name in ["a.md", "b.md", "Private/c.md"] {
        put(&e, &e.admin, name, "zanzibar\n");
    }
    put(&e, &e.admin, "logo.png", "not a note");
    let changed = archive(&e, &e.admin, &["a.md", "b.md", "a.md"], true).unwrap();
    assert_eq!(changed.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["a.md", "b.md"]);
    let (a, b) = (entries(&e, "a.md"), entries(&e, "b.md"));
    assert_eq!(a[0].commit_oid, b[0].commit_oid);
    assert!(a[0].commit_oid.is_some());
    assert_eq!((a.len(), b.len()), (2, 2));

    // One path that cannot be archived refuses the whole call.
    archive(&e, &e.admin, &["a.md", "b.md"], false).unwrap();
    for bad in ["missing.md", "logo.png"] {
        assert!(archive(&e, &e.admin, &["a.md", bad], true).is_err(), "{bad}");
        assert!(!text(&e, "a.md").contains("archived"), "{bad}");
    }
    assert_eq!(archive(&e, &e.admin, &["logo.png"], true).unwrap_err().code, "error-not-a-note");
}

#[test]
fn archiving_needs_the_right_to_write_the_note() {
    let e = env();
    put(&e, &e.admin, "Shared/a.md", "zanzibar\n");
    put(&e, &e.admin, "Private/b.md", "zanzibar\n");
    let reader = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "Shared", &reader.user_id, Level::Read).unwrap();
    let err = archive(&e, &reader, &["Shared/a.md"], true).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);
    // What the caller cannot read answers as if it were not there.
    let err = archive(&e, &reader, &["Private/b.md"], true).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::NotFound);
    let err = e.svc.set_superseded_by(&reader, &e.brain.id, "Shared/a.md", Some("Shared/a.md")).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);
    let sel = PassageSelector::Lines { first: 1, last: 1 };
    let err = e.svc.archive_passage(&reader, &e.brain.id, "Shared/a.md", &sel, None).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);

    // An AI client connected read-only is refused like any other write;
    // one allowed to edit archives under its own name.
    let read_only = delegate(&e.admin, &e.brain, "", Level::Read);
    assert_eq!(
        archive(&e, &read_only, &["Shared/a.md"], true).unwrap_err().kind,
        memex_core::ErrorKind::Forbidden
    );
    let editor = delegate(&e.admin, &e.brain, "Shared", Level::Editor);
    archive(&e, &editor, &["Shared/a.md"], true).unwrap();
    let entry = &entries(&e, "Shared/a.md")[0];
    assert_eq!((entry.via.as_str(), entry.client.as_deref()), ("mcp", Some("Claude")));
    assert_eq!(
        archive(&e, &editor, &["Private/b.md"], true).unwrap_err().kind,
        memex_core::ErrorKind::NotFound
    );
    assert_eq!(text(&e, "Private/b.md"), "zanzibar\n");

    // A reader sees the state, in the tree and by leaving search alone.
    assert!(e.svc.tree(&reader, &e.brain.id).unwrap().iter().any(|t| t.path == "Shared/a.md" && t.archived));
    assert!(found(&e, &reader, "zanzibar", false).is_empty());
    assert_eq!(found(&e, &reader, "zanzibar", true), ["Shared/a.md"]);
}

#[test]
fn a_note_replaced_by_another_says_so_and_leaves_search() {
    let e = env();
    put(&e, &e.admin, "Clients/brief v1.md", "# Brief\n\nzanzibar, first version.\n");
    put(&e, &e.admin, "Clients/brief v2.md", "# Brief\n\nzanzibar, second version.\n");
    put(&e, &e.admin, "Private/secret.md", "zanzibar\n");
    let (old, new) = ("Clients/brief v1.md", "Clients/brief v2.md");

    e.svc.set_superseded_by(&e.admin, &e.brain.id, old, Some(new)).unwrap();
    let stored = text(&e, old);
    assert!(stored.starts_with("---\nsuperseded_by: \"[[Clients/brief v2]]\"\n---\n# Brief"), "{stored}");
    assert_eq!(e.svc.superseding_note(&e.admin, &e.brain.id, old, &stored).unwrap().as_deref(), Some(new));
    assert_eq!(entries(&e, old).len(), 2);
    // Treated as archived, without being marked archived.
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Clients/brief v2.md", "Private/secret.md"]);
    assert!(found(&e, &e.admin, "zanzibar", true).contains(&old.to_string()));
    assert!(e.svc.tree(&e.admin, &e.brain.id).unwrap().iter().any(|t| t.path == old && t.archived));
    assert!(!graph_nodes(&e, false).contains(&old.to_string()));

    // The replacement follows a rename of its folder as wiki links do not;
    // the link is then broken, and nobody is told a wrong path.
    let refused = |by: &str| e.svc.set_superseded_by(&e.admin, &e.brain.id, old, Some(by)).unwrap_err().code;
    assert_eq!(refused(old), "error-supersede-target");
    assert_eq!(refused("missing.md"), "error-not-found");
    assert_eq!(refused("Clients"), "error-not-found");

    // Someone who cannot read the replacement learns nothing about it.
    let guest = user(&e.svc, "guest", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Editor).unwrap();
    e.svc.set_superseded_by(&e.admin, &e.brain.id, new, Some("Private/secret.md")).unwrap();
    let stored = text(&e, new);
    assert_eq!(e.svc.superseding_note(&guest, &e.brain.id, new, &stored).unwrap(), None);
    let err = e.svc.set_superseded_by(&guest, &e.brain.id, old, Some("Private/secret.md")).unwrap_err();
    assert_eq!(err.code, "error-not-found");

    // Removing the mark gives the note back as it was.
    e.svc.set_superseded_by(&e.admin, &e.brain.id, old, None).unwrap();
    assert_eq!(text(&e, old), "# Brief\n\nzanzibar, first version.\n");
    assert!(found(&e, &e.admin, "zanzibar", false).contains(&old.to_string()));
}

#[test]
fn a_passage_is_archived_inside_its_note() {
    let e = env();
    let note =
        "# Trip\n\nBudget is 900.\n\n## Former budget\n\nIt was 400 zanzibar.\n\n## Dates\n\nIn May.\n";
    put(&e, &e.admin, "trip.md", note);
    let before = entries(&e, "trip.md").len();

    let section = PassageSelector::Section("Former budget".into());
    let meta = e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &section, None).unwrap();
    let archived = text(&e, "trip.md");
    assert_eq!(
        archived,
        format!(
            "# Trip\n\nBudget is 900.\n\n{START_MARKER}\n## Former budget\n\nIt was 400 zanzibar.\n{END_MARKER}\n\n## Dates\n\nIn May.\n"
        )
    );
    assert_eq!(entries(&e, "trip.md").len(), before + 1);
    // The note itself is not archived; the passage no longer matches.
    assert!(e.svc.tree(&e.admin, &e.brain.id).unwrap().iter().all(|t| !t.archived));
    assert_eq!(found(&e, &e.admin, "budget", false), ["trip.md"]);
    assert!(found(&e, &e.admin, "zanzibar", false).is_empty());
    assert_eq!(found(&e, &e.admin, "zanzibar", true), ["trip.md"]);
    let hits = e.svc.search_with(&e.admin, &e.brain.id, "budget", 5, None).unwrap().hits;
    assert!(!hits[0].snippet.contains("400"), "{}", hits[0].snippet);

    // Archiving it again is refused; a stale hash is a conflict.
    let again = e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &section, None).unwrap_err();
    assert_eq!(again.code, "error-already-archived");
    let lines = PassageSelector::Lines { first: 3, last: 3 };
    let stale = e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &lines, Some("stale")).unwrap_err();
    assert_eq!(stale.code, "error-conflict");
    assert_eq!(text(&e, "trip.md"), archived);

    // By lines and by exact text; then everything is restored in one go.
    e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &lines, Some(&meta.hash)).unwrap();
    let by_text = PassageSelector::Text("In May".into());
    e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &by_text, None).unwrap();
    assert_eq!(memex_archive::passages(&text(&e, "trip.md")).len(), 3);
    assert_eq!(memex_archive::visible(&text(&e, "trip.md")), "# Trip\n\n\n\n## Dates\n\n");
    let one = PassageSelector::Text("400 zanzibar".into());
    e.svc.restore_passage(&e.admin, &e.brain.id, "trip.md", &one, None).unwrap();
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["trip.md"]);
    let visible = PassageSelector::Text("## Dates".into());
    let err = e.svc.restore_passage(&e.admin, &e.brain.id, "trip.md", &visible, None).unwrap_err();
    assert_eq!(err.code, "error-not-archived");
    e.svc.restore_passage(&e.admin, &e.brain.id, "trip.md", &PassageSelector::All, None).unwrap();
    assert_eq!(text(&e, "trip.md"), note);

    for (sel, code) in [
        (PassageSelector::Section("Nope".into()), "error-no-section"),
        (PassageSelector::Text("nowhere".into()), "error-no-match"),
        (PassageSelector::Text("udget".into()), "error-ambiguous-match"),
        (PassageSelector::Lines { first: 0, last: 1 }, "error-invalid"),
        (PassageSelector::Lines { first: 40, last: 41 }, "error-archive-empty"),
        (PassageSelector::All, "error-invalid"),
    ] {
        let err = e.svc.archive_passage(&e.admin, &e.brain.id, "trip.md", &sel, None).unwrap_err();
        assert_eq!(err.code, code, "{sel:?}");
    }
    assert_eq!(text(&e, "trip.md"), note);
}

#[test]
fn archived_passages_have_no_vectors() {
    use memex_embed::testing::HashEmbedder;
    let e = env();
    let note = format!("# Trip\n\nBudget is 900.\n\n{START_MARKER}\nquagga quagga quagga\n{END_MARKER}\n");
    put(&e, &e.admin, "trip.md", &note);
    put(&e, &e.admin, "old.md", "---\narchived: true\n---\nokapi okapi okapi\n");
    let embedder: std::sync::Arc<dyn memex_embed::Embedder> =
        std::sync::Arc::new(HashEmbedder::new("hash-v1", 256));
    e.svc.semantic_configure(|c| c.embedder = Some(embedder));
    e.svc.store.set_setting(crate::semantic::SETTING_ENABLED, "true").unwrap();
    e.svc.semantic_sync().unwrap();
    let by_meaning = |query: &str, include: bool| -> Vec<String> {
        let mode = Some(SearchMode::Semantic);
        let results = e.svc.search_in(&e.admin, &e.brain.id, query, 10, mode, include).unwrap();
        assert_eq!(results.mode, SearchMode::Semantic);
        results.hits.into_iter().map(|h| format!("{}: {}", h.path, h.snippet)).collect()
    };
    assert!(by_meaning("quagga", false).is_empty());
    assert!(by_meaning("quagga", true).is_empty());
    assert!(by_meaning("okapi", false).is_empty());
    assert_eq!(by_meaning("okapi", true).len(), 1);
    // The excerpt of the note is cut from its visible text.
    let hits = by_meaning("budget", true);
    assert!(hits[0].starts_with("trip.md: ") && !hits[0].contains("quagga"), "{hits:?}");
}

#[test]
fn reads_are_noted_in_memory_and_written_in_batches() {
    let e = env();
    put(&e, &e.admin, "a.md", "a\n");
    put(&e, &e.admin, "b.md", "b\n");
    put(&e, &e.admin, "logo.png", "png");
    assert!(e.svc.store.reads(&e.brain.id).unwrap().is_empty());
    for _ in 0..500 {
        e.svc.read(&e.admin, &e.brain.id, "a.md").unwrap();
    }
    let ai = delegate(&e.admin, &e.brain, "", Level::Read);
    e.svc.read(&ai, &e.brain.id, "a.md").unwrap();
    // A sync client downloading a note does not consult it; nor is a
    // picture read.
    let sync = Principal { via: Via::Sync, ..e.admin.clone() };
    e.svc.read(&sync, &e.brain.id, "b.md").unwrap();
    e.svc.read(&e.admin, &e.brain.id, "logo.png").unwrap();
    // Nothing reached the database, yet the reads are known.
    assert!(e.svc.store.reads(&e.brain.id).unwrap().is_empty());
    let brain = e.svc.store.get_brain(&e.brain.id).unwrap().unwrap();
    let known = e.svc.reads_of(&brain, None).unwrap();
    assert_eq!(known.keys().collect::<Vec<_>>(), ["a.md"]);
    assert_eq!(known["a.md"].1, 501);
    assert_eq!(e.svc.reads_of(&brain, Some(&["a.md", "b.md"])).unwrap()["a.md"].1, 501);

    assert_eq!(e.svc.flush_reads().unwrap(), 1);
    assert_eq!(e.svc.flush_reads().unwrap(), 0);
    let stored = e.svc.store.reads(&e.brain.id).unwrap();
    assert_eq!(stored["a.md"].1, 501);
    assert!((memex_core::now() - stored["a.md"].0).abs() < 60);
    e.svc.read(&e.admin, &e.brain.id, "a.md").unwrap();
    assert_eq!(e.svc.reads_of(&brain, None).unwrap()["a.md"].1, 502);

    // The reads of a note follow it when it moves and go when it is deleted.
    e.svc.rename(&e.admin, &e.brain.id, "a.md", "Kept/a.md").unwrap();
    let brain = e.svc.store.get_brain(&e.brain.id).unwrap().unwrap();
    let known = e.svc.reads_of(&brain, None).unwrap();
    assert_eq!(known.keys().collect::<Vec<_>>(), ["Kept/a.md"]);
    assert_eq!(known["Kept/a.md"].1, 502);
    e.svc.delete(&e.admin, &e.brain.id, "Kept/a.md", None).unwrap();
    assert!(e.svc.reads_of(&brain, None).unwrap().is_empty());
    e.svc.flush_reads().unwrap();
    assert!(e.svc.store.reads(&e.brain.id).unwrap().is_empty());
}

#[test]
fn pending_reads_are_written_when_the_service_stops() {
    let dir = scratch();
    let brain_id;
    {
        let svc = Service::open(dir.path()).unwrap();
        let admin = user(&svc, "admin", Role::Admin);
        let brain = svc.create_brain(&admin, "Kept").unwrap();
        svc.write(&admin, &brain.id, "a.md", b"a".to_vec(), WriteMode::Overwrite).unwrap();
        svc.read(&admin, &brain.id, "a.md").unwrap();
        brain_id = brain.id;
    }
    let svc = Service::open(dir.path()).unwrap();
    assert_eq!(svc.store.reads(&brain_id).unwrap()["a.md"].1, 1);
}

/// Stores a note as if it had last been modified `age_days` ago.
fn put_aged(e: &Env, path: &str, text: &str, age_days: i64) {
    let file = e.svc.brains_dir().join(&e.brain.slug).join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    let change = crate::maintenance::SyncedChange {
        path: path.to_string(),
        hash: Some(memex_core::content_hash(text.as_bytes())),
        author_name: Some("admin".into()),
        at: Some(memex_core::now() - age_days * 86_400),
        ..Default::default()
    };
    assert_eq!(e.svc.record_synced(&e.brain.id, &[change]).unwrap(), 1, "{path}");
}

#[test]
fn notes_left_alone_for_long_are_proposed_for_sorting() {
    let e = env();
    put_aged(&e, "ancient.md", "a\n", 900);
    put_aged(&e, "old.md", "b\n", 400);
    put_aged(&e, "old-but-read.md", "c\n", 400);
    put_aged(&e, "recent.md", "d\n", 30);
    put_aged(&e, "old-archived.md", "---\narchived: true\n---\ne\n", 400);
    put_aged(&e, "old.png", "f", 400);
    // A day older than old.md: two notes aged alike would be ordered by
    // the second each of them was written in.
    put_aged(&e, "Private/hidden.md", "g\n", 401);
    e.svc.read(&e.admin, &e.brain.id, "old-but-read.md").unwrap();
    let now = memex_core::now();
    let listed = |p: &Principal, days: Option<i64>| -> Vec<String> {
        e.svc.to_sort(p, &e.brain.id, days, 100, now).unwrap().notes.into_iter().map(|n| n.path).collect()
    };
    // Least recently used first; archived notes, files and what was read
    // lately are not proposed.
    assert_eq!(listed(&e.admin, None), ["ancient.md", "Private/hidden.md", "old.md"]);
    assert_eq!(listed(&e.admin, Some(800)), ["ancient.md"]);
    assert_eq!(listed(&e.admin, Some(10)), ["ancient.md", "Private/hidden.md", "old.md", "recent.md"]);
    let answer = e.svc.to_sort(&e.admin, &e.brain.id, None, 1, now).unwrap();
    assert_eq!((answer.notes.len(), answer.total, answer.older_than_days), (1, 3, TO_SORT_DAYS));
    assert!(answer.reads_recorded);
    assert_eq!((answer.notes[0].reads, answer.notes[0].read_at), (0, None));
    assert_eq!(answer.notes[0].level, Level::Owner);

    // Only what the caller can read, with the level it holds there.
    let reader = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &reader.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Private", &reader.user_id, Level::None).unwrap();
    assert_eq!(listed(&reader, None), ["ancient.md", "old.md"]);
    let answer = e.svc.to_sort(&reader, &e.brain.id, None, 100, now).unwrap();
    assert!(answer.notes.iter().all(|n| n.level == Level::Read));

    // Archiving what was proposed takes it off the list.
    archive(&e, &e.admin, &["ancient.md", "old.md"], true).unwrap();
    assert_eq!(listed(&e.admin, None), ["Private/hidden.md"]);
}

/// The format of the search index changes with this version: an index
/// written by the previous one is recreated empty when it is opened, and
/// must be fed again without anyone asking.
#[test]
fn an_index_recreated_empty_is_fed_again_at_the_next_request() {
    let dir = scratch();
    let brain_id;
    {
        let svc = Service::open(dir.path()).unwrap();
        let admin = user(&svc, "admin", Role::Admin);
        let brain = svc.create_brain(&admin, "Kept").unwrap();
        svc.write(&admin, &brain.id, "a.md", b"zanzibar".to_vec(), WriteMode::Overwrite).unwrap();
        svc.write(
            &admin,
            &brain.id,
            "b.md",
            b"---\narchived: true\n---\nzanzibar".to_vec(),
            WriteMode::Overwrite,
        )
        .unwrap();
        brain_id = brain.id;
    }
    std::fs::write(dir.path().join("index").join(&brain_id).join("meta.json"), b"{ from another version")
        .unwrap();
    let svc = Service::open(dir.path()).unwrap();
    let admin = Principal { ..user(&svc, "second", Role::Admin) };
    let hits = svc.search_with(&admin, &brain_id, "zanzibar", 10, None).unwrap().hits;
    assert_eq!(hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), ["a.md"]);
    assert!(svc.tree(&admin, &brain_id).unwrap().iter().any(|t| t.path == "b.md" && t.archived));
    assert!(!memex_search::needs_rebuild(&dir.path().join("index").join(&brain_id)));
}

fn pin(e: &Env, p: &Principal, paths: &[&str], pinned: bool) -> Result<Vec<FileMeta>> {
    let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    e.svc.set_pinned(p, &e.brain.id, &paths, pinned)
}

#[test]
fn a_pinned_note_is_marked_and_cannot_be_archived_or_replaced() {
    let e = env();
    let original = "# Allergies\n\nPeanuts: zanzibar.\n\nAn old line.\n";
    put(&e, &e.admin, "Health/allergies.md", original);
    put(&e, &e.admin, "other.md", "# Other\n\nzanzibar\n");

    let meta = pin(&e, &e.admin, &["Health/allergies.md"], true).unwrap().remove(0);
    // The state is in the note, like the archived one.
    assert_eq!(text(&e, "Health/allergies.md"), format!("---\npinned: true\n---\n{original}"));
    assert_eq!(meta.hash, memex_core::content_hash(text(&e, "Health/allergies.md").as_bytes()));
    let tree = e.svc.tree(&e.admin, &e.brain.id).unwrap();
    let flags: Vec<(&str, bool, bool)> =
        tree.iter().map(|t| (t.path.as_str(), t.pinned, t.archived)).collect();
    assert_eq!(
        flags,
        [("Health", false, false), ("Health/allergies.md", true, false), ("other.md", false, false)]
    );
    // Search finds it as before, and says it is pinned to who retrieves it.
    assert_eq!(found(&e, &e.admin, "zanzibar", false), ["Health/allergies.md", "other.md"]);
    let options = crate::retrieve::RetrieveOptions::default();
    let passages = e.svc.retrieve(&e.admin, &e.brain.id, "zanzibar", &options).unwrap().results;
    let pinned: Vec<&str> = passages.iter().filter(|r| r.pinned).map(|r| r.path.as_str()).collect();
    assert_eq!(pinned, ["Health/allergies.md"]);

    // One action, one attributed entry of the history; asking again adds none.
    let history = entries(&e, "Health/allergies.md");
    assert_eq!(history.len(), 2);
    assert_eq!(
        (history[0].author_name.as_str(), history[0].via.as_str()),
        (history[1].author_name.as_str(), "web")
    );
    pin(&e, &e.admin, &["Health/allergies.md"], true).unwrap();
    assert_eq!(entries(&e, "Health/allergies.md").len(), 2);

    // Neither archived nor replaced while pinned, alone or among others.
    let before = text(&e, "Health/allergies.md");
    let err = archive(&e, &e.admin, &["Health/allergies.md"], true).unwrap_err();
    assert_eq!((err.kind, err.code.as_str()), (memex_core::ErrorKind::Conflict, "error-pinned"));
    let err = archive(&e, &e.admin, &["other.md", "Health/allergies.md"], true).unwrap_err();
    assert_eq!(err.code, "error-pinned");
    assert_eq!(text(&e, "other.md"), "# Other\n\nzanzibar\n");
    let err =
        e.svc.set_superseded_by(&e.admin, &e.brain.id, "Health/allergies.md", Some("other.md")).unwrap_err();
    assert_eq!((err.kind, err.code.as_str()), (memex_core::ErrorKind::Conflict, "error-pinned"));
    assert_eq!(text(&e, "Health/allergies.md"), before);
    assert_eq!(entries(&e, "Health/allergies.md").len(), 2);
    // An AI client is refused the same way.
    let editor = delegate(&e.admin, &e.brain, "", Level::Editor);
    assert_eq!(archive(&e, &editor, &["Health/allergies.md"], true).unwrap_err().code, "error-pinned");

    // A passage of it can still be archived: the note stays, pinned.
    let sel = PassageSelector::Text("An old line.".into());
    e.svc.archive_passage(&e.admin, &e.brain.id, "Health/allergies.md", &sel, None).unwrap();
    assert!(text(&e, "Health/allergies.md").contains(START_MARKER));
    assert!(e.svc.tree(&e.admin, &e.brain.id).unwrap().iter().any(|t| t.pinned));
    e.svc.restore_passage(&e.admin, &e.brain.id, "Health/allergies.md", &PassageSelector::All, None).unwrap();

    // Unpinned, it is the note it was, and can be archived.
    pin(&e, &e.admin, &["Health/allergies.md"], false).unwrap();
    assert_eq!(text(&e, "Health/allergies.md"), original);
    assert!(e.svc.tree(&e.admin, &e.brain.id).unwrap().iter().all(|t| !t.pinned));
    archive(&e, &e.admin, &["Health/allergies.md"], true).unwrap();

    // An archived or replaced note is restored first, by its own action.
    let err = pin(&e, &e.admin, &["Health/allergies.md"], true).unwrap_err();
    assert_eq!((err.kind, err.code.as_str()), (memex_core::ErrorKind::Conflict, "error-pin-archived"));
    e.svc.set_superseded_by(&e.admin, &e.brain.id, "other.md", Some("Health/allergies.md")).unwrap();
    assert_eq!(pin(&e, &e.admin, &["other.md"], true).unwrap_err().code, "error-pin-archived");
    archive(&e, &e.admin, &["Health/allergies.md"], false).unwrap();
    pin(&e, &e.admin, &["Health/allergies.md"], true).unwrap();
    assert_eq!(pin(&e, &e.admin, &["missing.md"], true).unwrap_err().kind, memex_core::ErrorKind::NotFound);
}

#[test]
fn pinning_needs_the_right_to_write_the_note() {
    let e = env();
    put(&e, &e.admin, "Shared/a.md", "zanzibar\n");
    put(&e, &e.admin, "Private/b.md", "zanzibar\n");
    let reader = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "Shared", &reader.user_id, Level::Read).unwrap();
    assert_eq!(pin(&e, &reader, &["Shared/a.md"], true).unwrap_err().kind, memex_core::ErrorKind::Forbidden);
    assert_eq!(pin(&e, &reader, &["Private/b.md"], true).unwrap_err().kind, memex_core::ErrorKind::NotFound);
    let read_only = delegate(&e.admin, &e.brain, "", Level::Read);
    assert_eq!(
        pin(&e, &read_only, &["Shared/a.md"], true).unwrap_err().kind,
        memex_core::ErrorKind::Forbidden
    );

    // An AI client allowed to edit pins under its own name.
    let editor = delegate(&e.admin, &e.brain, "Shared", Level::Editor);
    pin(&e, &editor, &["Shared/a.md"], true).unwrap();
    let entry = &entries(&e, "Shared/a.md")[0];
    assert_eq!((entry.via.as_str(), entry.client.as_deref()), ("mcp", Some("Claude")));
    assert_eq!(pin(&e, &editor, &["Private/b.md"], true).unwrap_err().kind, memex_core::ErrorKind::NotFound);

    // A reader sees the mark and cannot remove it.
    assert!(e.svc.tree(&reader, &e.brain.id).unwrap().iter().any(|t| t.path == "Shared/a.md" && t.pinned));
    assert_eq!(pin(&e, &reader, &["Shared/a.md"], false).unwrap_err().kind, memex_core::ErrorKind::Forbidden);
    assert!(text(&e, "Shared/a.md").starts_with("---\npinned: true\n---\n"));
}

#[test]
fn pinned_notes_are_never_proposed_for_sorting() {
    let e = env();
    put_aged(&e, "ancient.md", "a\n", 900);
    put_aged(&e, "old.md", "b\n", 400);
    // Pinned in another editor long ago: the key alone is enough.
    put_aged(&e, "old-pinned.md", "---\npinned: true\n---\nc\n", 2000);
    let now = memex_core::now();
    let listed = |days: i64| -> Vec<String> {
        let answer = e.svc.to_sort(&e.admin, &e.brain.id, None, 100, now + days * 86_400).unwrap();
        assert_eq!(answer.total, answer.notes.len());
        answer.notes.into_iter().map(|n| n.path).collect()
    };
    assert_eq!(listed(0), ["ancient.md", "old.md"]);
    // Pinning is a change of the note; what counts is that it stays off
    // the list however long it is then left alone.
    pin(&e, &e.admin, &["ancient.md"], true).unwrap();
    assert_eq!(listed(0), ["old.md"]);
    assert_eq!(listed(5000), ["old.md"]);
    // Unpinned, it is a note like any other again.
    pin(&e, &e.admin, &["ancient.md", "old-pinned.md"], false).unwrap();
    assert_eq!(listed(0), ["old.md"]);
    let mut all = listed(5000);
    all.sort();
    assert_eq!(all, ["ancient.md", "old-pinned.md", "old.md"]);
}

#[test]
fn a_pinned_note_is_not_deleted_alone_or_with_its_folder() {
    let e = env();
    put(&e, &e.admin, "Health/allergies.md", "# Allergies\n");
    put(&e, &e.admin, "Health/Old/visit.md", "# Visit\n");
    put(&e, &e.admin, "Healthy.md", "---\npinned: true\n---\n# Not in the folder\n");
    put(&e, &e.admin, "data.txt", "---\npinned: true\n---\nnot a note\n");
    pin(&e, &e.admin, &["Health/Old/visit.md"], true).unwrap();
    let refused = |p: &Principal, path: &str| {
        let err = e.svc.delete(p, &e.brain.id, path, None).unwrap_err();
        assert_eq!(
            (err.kind, err.code.as_str()),
            (memex_core::ErrorKind::Conflict, "error-pinned"),
            "{path}"
        );
        err.message
    };
    // The note, and every folder above it, naming the note.
    assert!(refused(&e.admin, "Health/Old/visit.md").starts_with("Health/Old/visit.md is pinned"));
    assert!(refused(&e.admin, "Health/Old").starts_with("Health/Old/visit.md is pinned"));
    assert!(refused(&e.admin, "Health").starts_with("Health/Old/visit.md is pinned"));
    let editor = delegate(&e.admin, &e.brain, "", Level::Editor);
    refused(&editor, "Health/Old/visit.md");
    refused(&editor, "Health");
    refused(&e.admin, "Healthy.md");
    // Nothing went, not even the notes beside it.
    assert!(text(&e, "Health/allergies.md").starts_with("# Allergies"));
    assert_eq!(entries(&e, "Health/Old/visit.md").len(), 2);
    // What is not pinned is deleted as before; front matter means nothing outside notes.
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "Health/allergies.md", None).unwrap(), 1);
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "data.txt", None).unwrap(), 1);

    // A pinned note the caller cannot read is not named: the rights answer.
    let guest = user(&e.svc, "guest", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "Health", &guest.user_id, Level::Editor).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Health/Old", &guest.user_id, Level::None).unwrap();
    let err = e.svc.delete(&guest, &e.brain.id, "Health", None).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);

    // A deletion pushed by a device is let through: a rename made there
    // arrives as a deletion and a creation.
    let device = Principal { via: memex_core::Via::Sync, ..e.admin.clone() };
    assert_eq!(e.svc.delete(&device, &e.brain.id, "Healthy.md", None).unwrap(), 1);

    // Unpinned, the folder goes.
    pin(&e, &e.admin, &["Health/Old/visit.md"], false).unwrap();
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "Health", None).unwrap(), 1);
}

#[test]
fn a_pinned_note_is_moved_and_stays_pinned() {
    let e = env();
    put(&e, &e.admin, "Health/allergies.md", "# Allergies\n");
    pin(&e, &e.admin, &["Health/allergies.md"], true).unwrap();
    let pinned = || -> Vec<String> {
        let tree = e.svc.tree(&e.admin, &e.brain.id).unwrap();
        tree.into_iter().filter(|t| t.pinned).map(|t| t.path).collect()
    };
    // Renamed, then moved with its folder: the pin is in the note and follows it.
    e.svc.rename(&e.admin, &e.brain.id, "Health/allergies.md", "Health/Allergies 2026.md").unwrap();
    assert_eq!(pinned(), ["Health/Allergies 2026.md"]);
    e.svc.rename(&e.admin, &e.brain.id, "Health", "Me/Health").unwrap();
    assert_eq!(pinned(), ["Me/Health/Allergies 2026.md"]);
    assert_eq!(text(&e, "Me/Health/Allergies 2026.md"), "---\npinned: true\n---\n# Allergies\n");
    let editor = delegate(&e.admin, &e.brain, "", Level::Editor);
    e.svc.rename(&editor, &e.brain.id, "Me/Health/Allergies 2026.md", "Allergies.md").unwrap();
    assert_eq!(pinned(), ["Allergies.md"]);
    // Still protected where it now is.
    assert_eq!(archive(&e, &e.admin, &["Allergies.md"], true).unwrap_err().code, "error-pinned");
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "Allergies.md", None).unwrap_err().code, "error-pinned");
}
