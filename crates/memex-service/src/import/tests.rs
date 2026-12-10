use super::*;
use crate::tests::scratch;
use crate::{Event, WriteMode};
use memex_core::{Level, Restriction, Role, User, Via, BRAIN_ENCRYPTION};
use std::io::Write;

struct Env {
    dir: tempfile::TempDir,
    svc: Service,
    admin: Principal,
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

fn env() -> Env {
    let dir = scratch();
    let svc = Service::open(dir.path()).unwrap();
    let admin = user(&svc, "Ada", Role::Admin);
    Env { dir, svc, admin }
}

fn code<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().code
}

fn folder(brain: &Brain, path: &str) -> ImportTarget {
    ImportTarget::Folder { brain: brain.id.clone(), folder: path.into() }
}

/// What a browser does with a chosen folder: announce the files, send
/// those that are wanted, finish.
fn import(
    svc: &Service,
    p: &Principal,
    target: ImportTarget,
    name: &str,
    files: &[(&str, &str)],
) -> Result<ImportStatus> {
    let listed = files.iter().map(|(path, text)| SourceFile::new(*path, text.len() as u64)).collect();
    let begun = svc.import_begin(p, target, name, Some(listed), 0)?;
    for index in &begun.upload {
        svc.import_file(p, &begun.id, *index, files[*index].1.as_bytes().to_vec())?;
    }
    svc.import_finish(p, &begun.id)
}

fn report(status: &ImportStatus) -> &ImportReport {
    assert_eq!(status.state, ImportState::Done, "{status:?}");
    status.report.as_ref().unwrap()
}

fn brain_of(svc: &Service, status: &ImportStatus) -> Brain {
    svc.store.get_brain(&status.brain.as_ref().unwrap().id).unwrap().unwrap()
}

fn paths(svc: &Service, p: &Principal, brain: &Brain) -> Vec<String> {
    svc.tree(p, &brain.id).unwrap().into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect()
}

fn text(svc: &Service, p: &Principal, brain: &Brain, path: &str) -> String {
    String::from_utf8(svc.read(p, &brain.id, path).unwrap().bytes).unwrap()
}

fn skipped(report: &ImportReport) -> Vec<(&str, &str)> {
    report.skipped_files.iter().map(|s| (s.path.as_str(), s.reason)).collect()
}

fn zip_of(build: impl FnOnce(&mut zip::ZipWriter<std::fs::File>)) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
    build(&mut writer);
    writer.finish().unwrap();
    file
}

fn entry(writer: &mut zip::ZipWriter<std::fs::File>, name: &str, content: &[u8]) {
    writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(content).unwrap();
}

fn import_zip(
    svc: &Service,
    p: &Principal,
    target: ImportTarget,
    name: &str,
    zip: &Path,
) -> Result<ImportStatus> {
    let begun = svc.import_begin(p, target, name, None, 0)?;
    svc.import_zip(p, &begun.id, zip)
}

/// Every file below `root` whose content or name holds `marker`.
fn places(root: &Path, marker: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            } else if path.to_string_lossy().contains(marker)
                || std::fs::read(&path).is_ok_and(|b| String::from_utf8_lossy(&b).contains(marker))
            {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn a_folder_becomes_a_brain_in_one_entry_of_the_history() {
    let e = env();
    let mut events = e.svc.subscribe();
    let files = [
        ("Notes/Idea.md", "# Idea\n\nA zqplanmarker with [[Other]].\n"),
        ("Notes/Other.md", "Other note\n"),
        ("img/logo.png", "not really a picture"),
        ("todo.txt", "buy zqmilkmarker"),
        (".obsidian/app.json", "{}"),
        ("Notes/.trash/old.md", "old"),
        (".git/HEAD", "ref"),
        ("Notes/.DS_Store", "x"),
        ("img/Thumbs.db", "x"),
        (".hidden.md", "x"),
    ];
    let status = import(&e.svc, &e.admin, ImportTarget::NewBrain, "My vault", &files).unwrap();
    let brain = brain_of(&e.svc, &status);
    assert_eq!((brain.name.as_str(), brain.slug.as_str()), ("My vault", "my-vault"));
    assert_eq!(
        paths(&e.svc, &e.admin, &brain),
        ["Notes/Idea.md", "Notes/Other.md", "img/logo.png", "todo.txt"]
    );
    let report = report(&status);
    assert_eq!((report.imported, report.skipped, report.renamed), (4, 6, 0));
    assert_eq!(report.skipped_reasons, BTreeMap::from([("hidden", 5), ("system", 1)]));
    // Hidden and housekeeping files are counted, not listed.
    assert!(report.skipped_files.is_empty() && !report.truncated);
    assert_eq!((status.total, status.done), (4, 4));
    assert_eq!(report.bytes, files[..4].iter().map(|f| f.1.len() as u64).sum::<u64>());

    // One entry of the history, in the name of who imported.
    assert_eq!(report.history_entries, 1);
    assert_eq!(e.svc.vault(&brain).unwrap().commit_count().unwrap(), 1);
    for path in paths(&e.svc, &e.admin, &brain) {
        let history = e.svc.history(&e.admin, &brain.id, &path, 10).unwrap();
        assert_eq!(history.len(), 1, "{path}");
        assert_eq!(history[0].author_id.as_deref(), Some(e.admin.user_id.as_str()));
        assert_eq!(history[0].author_name, "Ada");
    }

    // Search and links are fed like after any write.
    let found = |query: &str| -> Vec<String> {
        e.svc.search(&e.admin, &brain.id, query, 10).unwrap().into_iter().map(|h| h.path).collect()
    };
    assert_eq!(found("zqplanmarker"), ["Notes/Idea.md"]);
    assert_eq!(found("zqmilkmarker"), ["todo.txt"]);
    assert_eq!(
        e.svc.store.all_links(&brain.id).unwrap(),
        [("Notes/Idea.md".to_string(), "Other".to_string())]
    );
    // Each file is announced: that is what embeddings and the pages follow.
    let mut changed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::Changed { brain_id, change } = event {
            assert_eq!(brain_id, brain.id);
            changed.push(change.path);
        }
    }
    changed.sort();
    assert_eq!(changed, paths(&e.svc, &e.admin, &brain));
}

#[test]
fn semantic_search_embeds_what_was_imported() {
    use memex_embed::testing::HashEmbedder;
    let e = env();
    let embedder: Arc<dyn memex_embed::Embedder> = Arc::new(HashEmbedder::new("hash-v1", 64));
    e.svc.semantic_configure(|c| c.embedder = Some(embedder));
    e.svc.store.set_setting("semantic_enabled", "true").unwrap();
    let files = [("a.md", "alpha beta gamma\n"), ("b/c.md", "delta epsilon\n"), ("pic.png", "x")];
    let status = import(&e.svc, &e.admin, ImportTarget::NewBrain, "Vault", &files).unwrap();
    let brain = brain_of(&e.svc, &status);
    e.svc.semantic_sync().unwrap();
    let mut embedded: Vec<String> =
        e.svc.store.embedding_states(&brain.id).unwrap().into_iter().map(|s| s.path).collect();
    embedded.sort();
    assert_eq!(embedded, ["a.md", "b/c.md"]);
}

#[test]
fn an_import_into_a_folder_never_replaces_what_is_there() {
    let e = env();
    let brain = e.svc.create_brain(&e.admin, "Work").unwrap();
    let write = |path: &str, text: &str| {
        e.svc.write(&e.admin, &brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
    };
    write("Inbox/Vault/kept.md", "mine");
    write("Inbox/Vault/same.md", "same");
    // A note where the import wants a folder.
    write("Inbox/Vault/sub", "a file");
    let files = [("kept.md", "theirs"), ("same.md", "same"), ("new.md", "new"), ("sub/deep.md", "deep")];
    let status = import(&e.svc, &e.admin, folder(&brain, "Inbox"), "Vault", &files).unwrap();
    let report = report(&status);
    assert_eq!(status.brain.as_ref().unwrap().id, brain.id);
    assert_eq!(report.folder, "Inbox/Vault");
    assert_eq!((report.imported, report.skipped), (1, 3));
    assert_eq!(skipped(report), [("kept.md", "exists"), ("same.md", "identical"), ("sub/deep.md", "exists")]);
    assert_eq!(text(&e.svc, &e.admin, &brain, "Inbox/Vault/kept.md"), "mine");
    assert_eq!(text(&e.svc, &e.admin, &brain, "Inbox/Vault/new.md"), "new");
    assert_eq!(text(&e.svc, &e.admin, &brain, "Inbox/Vault/sub"), "a file");
    assert_eq!(e.svc.history(&e.admin, &brain.id, "Inbox/Vault/kept.md", 10).unwrap().len(), 1);

    // The same import again brings nothing and breaks nothing.
    let again = import(&e.svc, &e.admin, folder(&brain, "Inbox"), "Vault", &files).unwrap();
    assert_eq!((report_of(&again).imported, report_of(&again).skipped), (0, 4));
    assert_eq!(report_of(&again).history_entries, 0);

    // At the root of the brain, the folder is named after the source.
    let root = import(&e.svc, &e.admin, folder(&brain, ""), "Q: 1?", &[("a.md", "a")]).unwrap();
    assert_eq!(report_of(&root).folder, "Q- 1-");
    assert_eq!(text(&e.svc, &e.admin, &brain, "Q- 1-/a.md"), "a");
}

fn report_of(status: &ImportStatus) -> &ImportReport {
    report(status)
}

#[test]
fn refused_names_are_cleaned_and_links_follow() {
    let e = env();
    let files = [
        ("Home.md", "[[What is this?]] [[Q: a/Why?|why]] ![[pic*.png]] [md](What%20is%20this%3F.md)\n`[[What is this?]]`\n"),
        ("What is this?.md", "Back to [[Home]].\n"),
        ("Q: a/Why?.md", "[up](../Home.md) [[What is this?#top]]\n"),
        ("Q: a/pic*.png", "png"),
        ("CON.md", "device"),
        ("plain.md", "[[Home]] [[Nowhere?]]\n"),
    ];
    let status = import(&e.svc, &e.admin, ImportTarget::NewBrain, "Vault", &files).unwrap();
    let brain = brain_of(&e.svc, &status);
    let report = report(&status);
    assert_eq!(
        paths(&e.svc, &e.admin, &brain),
        ["Home.md", "Q- a/Why-.md", "Q- a/pic-.png", "What is this-.md", "_CON.md", "plain.md"]
    );
    assert_eq!((report.imported, report.renamed, report.skipped), (6, 4, 0));
    let renamed: Vec<(&str, &str)> =
        report.renamed_files.iter().map(|r| (r.from.as_str(), r.to.as_str())).collect();
    assert_eq!(
        renamed,
        [
            ("What is this?.md", "What is this-.md"),
            ("Q: a/Why?.md", "Q- a/Why-.md"),
            ("Q: a/pic*.png", "Q- a/pic-.png"),
            ("CON.md", "_CON.md"),
        ]
    );
    assert_eq!(
        text(&e.svc, &e.admin, &brain, "Home.md"),
        "[[What is this-]] [[Q- a/Why-|why]] ![[pic-.png]] [md](What%20is%20this-.md)\n`[[What is this?]]`\n"
    );
    assert_eq!(text(&e.svc, &e.admin, &brain, "Q- a/Why-.md"), "[up](../Home.md) [[What is this-#top]]\n");
    // Nothing to follow: left exactly as written.
    assert_eq!(text(&e.svc, &e.admin, &brain, "plain.md"), "[[Home]] [[Nowhere?]]\n");
    assert_eq!((report.links_rewritten, report.links_left), (5, 0));
    // The graph sees the links of the notes as they are now.
    let graph = e.svc.graph(&e.admin, &brain.id).unwrap();
    let edge = |from: &str, to: &str| graph.edges.iter().any(|g| g.source == from && g.target == to);
    assert!(edge("Home.md", "What is this-.md") && edge("Home.md", "Q- a/Why-.md"), "{:?}", graph.edges);
    assert!(edge("Q- a/Why-.md", "What is this-.md") && edge("Q- a/Why-.md", "Home.md"));
}

#[test]
fn the_right_to_import_is_the_right_to_write_there() {
    let e = env();
    let brain = e.svc.create_brain(&e.admin, "Work").unwrap();
    let files = [("a.md", "a")];

    // A new brain takes the right to create brains.
    let member = user(&e.svc, "Max", Role::Member);
    let guest = user(&e.svc, "Guy", Role::Guest);
    for p in [&member, &guest] {
        assert_eq!(
            code(import(&e.svc, p, ImportTarget::NewBrain, "Vault", &files)),
            "error-brain-creation-disabled"
        );
    }
    assert_eq!(e.svc.store.list_brains().unwrap().len(), 1);
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let own = import(&e.svc, &member, ImportTarget::NewBrain, "Vault", &files).unwrap();
    assert_eq!(e.svc.open_brain(&member, &brain_of(&e.svc, &own).id).unwrap().1.level(""), Level::Owner);
    // And room for one more.
    e.svc.store.set_setting("max_brains_per_member", "1").unwrap();
    assert_eq!(code(import(&e.svc, &member, ImportTarget::NewBrain, "More", &files)), "error-quota-brains");

    // A brain one cannot see does not exist; one that is only read is refused.
    assert_eq!(code(import(&e.svc, &member, folder(&brain, ""), "Vault", &files)), "error-not-found");
    let grant = |path: &str, level: Level| {
        e.svc.set_grant(&e.admin, &brain.id, path, &member.user_id, level).unwrap();
    };
    grant("", Level::Read);
    assert_eq!(code(import(&e.svc, &member, folder(&brain, ""), "Vault", &files)), "error-forbidden");
    // Editor of one folder: there, and nowhere else.
    grant("Team", Level::Editor);
    assert_eq!(code(import(&e.svc, &member, folder(&brain, "Other"), "Vault", &files)), "error-forbidden");
    let done = import(&e.svc, &member, folder(&brain, "Team"), "Vault", &files).unwrap();
    assert_eq!(report(&done).imported, 1);
    assert_eq!(text(&e.svc, &e.admin, &brain, "Team/Vault/a.md"), "a");
    assert_eq!(
        e.svc.history(&e.admin, &brain.id, "Team/Vault/a.md", 1).unwrap()[0].author_id.as_deref(),
        Some(member.user_id.as_str())
    );

    // A right taken away while files are on their way: nothing more is written.
    let listed = vec![SourceFile::new("late.md", 4)];
    let begun = e.svc.import_begin(&member, folder(&brain, "Team"), "Later", Some(listed), 0).unwrap();
    grant("Team", Level::Read);
    e.svc.import_file(&member, &begun.id, 0, b"late".to_vec()).unwrap();
    let late = e.svc.import_finish(&member, &begun.id).unwrap();
    assert_eq!((report(&late).imported, skipped(report(&late))), (0, vec![("late.md", "forbidden")]));
    assert!(e.svc.read(&e.admin, &brain.id, "Team/Later/late.md").is_err());

    // An AI client acting for the administrator, limited to reading.
    let client = Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction {
            brain_id: brain.id.clone(),
            path: String::new(),
            level: Level::Read,
        }]),
        ..e.admin.clone()
    };
    assert_eq!(code(import(&e.svc, &client, folder(&brain, ""), "Vault", &files)), "error-forbidden");
    assert_eq!(
        code(import(&e.svc, &client, ImportTarget::NewBrain, "Vault", &files)),
        "error-brain-creation-disabled"
    );

    // An import belongs to who began it.
    let begun =
        e.svc.import_begin(&e.admin, folder(&brain, ""), "Mine", Some(vec![SourceFile::new("a.md", 1)]), 0);
    let id = begun.unwrap().id;
    assert_eq!(code(e.svc.import_status(&member, &id)), "error-not-found");
    assert_eq!(code(e.svc.import_file(&member, &id, 0, b"a".to_vec())), "error-not-found");
    assert_eq!(code(e.svc.import_finish(&member, &id)), "error-not-found");
    assert_eq!(code(e.svc.import_cancel(&member, &id)), "error-not-found");
    e.svc.import_cancel(&e.admin, &id).unwrap();
    assert_eq!(code(e.svc.import_status(&e.admin, &id)), "error-not-found");
}

#[test]
fn an_import_has_bounds() {
    let e = env();
    let brains = || e.svc.store.list_brains().unwrap().len();
    let small = |change: &dyn Fn(&mut ImportLimits)| {
        let mut limits = ImportLimits::default();
        change(&mut limits);
        e.svc.set_import_limits(limits);
    };
    let defaults = ImportLimits::default();
    assert_eq!((defaults.max_files, defaults.max_bytes), (50_000, 2 * 1024 * 1024 * 1024));

    // Too many files, or too much, is refused before anything is created.
    small(&|l| l.max_files = 2);
    let three = [("a.md", "a"), ("b.md", "b"), ("c.md", "c"), (".git/x", "x")];
    assert_eq!(code(import(&e.svc, &e.admin, ImportTarget::NewBrain, "V", &three)), "error-import-too-many");
    assert!(import(&e.svc, &e.admin, ImportTarget::NewBrain, "Two", &three[1..]).is_ok());
    small(&|l| l.max_bytes = 5);
    let six = [("a.md", "abc"), ("b.md", "def")];
    assert_eq!(code(import(&e.svc, &e.admin, ImportTarget::NewBrain, "V", &six)), "error-import-too-large");
    assert_eq!(
        code(import(&e.svc, &e.admin, ImportTarget::NewBrain, "V", &[(".git/x", "x")])),
        "error-import-empty"
    );
    small(&|l| l.max_entries = 3);
    assert_eq!(code(import(&e.svc, &e.admin, ImportTarget::NewBrain, "V", &three)), "error-import-too-many");
    assert_eq!(brains(), 1);

    // Sizes are counted as they arrive, whatever was announced.
    small(&|l| l.max_bytes = 5);
    let listed = vec![SourceFile::new("a.md", 1), SourceFile::new("b.md", 1)];
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Liar", Some(listed), 0).unwrap();
    e.svc.import_file(&e.admin, &begun.id, 0, b"abc".to_vec()).unwrap();
    assert_eq!(code(e.svc.import_file(&e.admin, &begun.id, 1, b"def".to_vec())), "error-import-too-large");
    let failed = e.svc.import_status(&e.admin, &begun.id).unwrap();
    assert_eq!(failed.state, ImportState::Failed);
    assert_eq!(failed.error.as_ref().unwrap().code, "error-import-too-large");
    assert_eq!(code(e.svc.import_file(&e.admin, &begun.id, 1, b"d".to_vec())), "error-import-closed");
    assert_eq!(code(e.svc.import_finish(&e.admin, &begun.id)), "error-import-closed");
    assert!(paths(&e.svc, &e.admin, &brain_of(&e.svc, &failed)).is_empty());

    // The size limit of a file is the one of any upload: such a file is
    // left out, announced or not.
    small(&|_| {});
    let listed = vec![
        SourceFile::new("big.bin", MAX_FILE_SIZE + 1),
        SourceFile::new("lied.bin", 3),
        SourceFile::new("ok.md", 2),
    ];
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Big", Some(listed), 7).unwrap();
    assert_eq!(begun.upload, [1, 2]);
    assert_eq!(code(e.svc.import_file(&e.admin, &begun.id, 0, b"x".to_vec())), "error-invalid");
    assert_eq!(code(e.svc.import_file(&e.admin, &begun.id, 9, b"x".to_vec())), "error-invalid");
    e.svc.import_file(&e.admin, &begun.id, 1, vec![0; MAX_FILE_SIZE as usize + 1]).unwrap();
    let done = e.svc.import_finish(&e.admin, &begun.id).unwrap();
    let report = report(&done);
    // The file that was never sent is told apart.
    assert_eq!(
        skipped(report),
        [("big.bin", "too-large"), ("lied.bin", "too-large"), ("ok.md", "not-received")]
    );
    // Hidden files the browser did not even list are counted.
    assert_eq!(report.skipped_reasons["hidden"], 7);
    assert_eq!((report.imported, report.skipped), (0, 10));
    // Asking twice for the end gives the same answer.
    assert_eq!(e.svc.import_finish(&e.admin, &begun.id).unwrap(), done);

    // The lists of the report are capped, the counts are not.
    small(&|l| l.report_list = 2);
    let many = [("a?.md", "1"), ("b?.md", "2"), ("c?.md", "3")];
    let capped = import(&e.svc, &e.admin, ImportTarget::NewBrain, "Capped", &many).unwrap();
    let report = report_of(&capped);
    assert_eq!((report.renamed, report.renamed_files.len(), report.truncated), (3, 2, true));
}

#[test]
fn large_imports_are_written_in_batches() {
    let e = env();
    e.svc.set_import_limits(ImportLimits { batch_files: 2, ..Default::default() });
    let files = [("1.md", "1"), ("2.md", "2"), ("3.md", "3"), ("4.md", "4"), ("5.md", "5")];
    let listed = files.iter().map(|(path, text)| SourceFile::new(*path, text.len() as u64)).collect();
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Batches", Some(listed), 0).unwrap();
    assert_eq!((begun.state, begun.total, begun.done), (ImportState::Open, 5, 0));
    let brain = brain_of(&e.svc, &begun);
    let mut seen = Vec::new();
    // In any order.
    for index in [4, 0, 2, 1, 3] {
        let status =
            e.svc.import_file(&e.admin, &begun.id, index, files[index].1.as_bytes().to_vec()).unwrap();
        seen.push((status.done, paths(&e.svc, &e.admin, &brain).len()));
    }
    assert_eq!(seen, [(0, 0), (2, 2), (2, 2), (4, 4), (4, 4)]);
    let done = e.svc.import_finish(&e.admin, &begun.id).unwrap();
    assert_eq!((done.done, report(&done).imported, report(&done).history_entries), (5, 5, 3));
    assert_eq!(e.svc.vault(&brain).unwrap().commit_count().unwrap(), 3);

    e.svc.set_import_limits(ImportLimits { batch_bytes: 4, ..Default::default() });
    let by_size =
        import(&e.svc, &e.admin, ImportTarget::NewBrain, "Sizes", &[("a", "123"), ("b", "45"), ("c", "6")]);
    assert_eq!(report(&by_size.unwrap()).history_entries, 2);
}

#[test]
fn an_archive_is_read_with_its_folders() {
    let e = env();
    let zip = zip_of(|z| {
        z.add_directory("Vault/", zip::write::SimpleFileOptions::default()).unwrap();
        entry(z, "Vault/Home.md", b"# Home\n[[Why?]]\n");
        entry(z, "Vault/deep/Why?.md", b"because zqzipmarker\n");
        entry(z, "Vault/.obsidian/app.json", b"{}");
        entry(z, "Vault/img/pic.png", &[0, 159, 146, 150]);
        entry(z, "__MACOSX/Vault/._Home.md", b"fork");
    });
    let status = import_zip(&e.svc, &e.admin, ImportTarget::NewBrain, "Export", zip.path()).unwrap();
    let brain = brain_of(&e.svc, &status);
    assert_eq!(brain.name, "Export");
    // The folder everything was in is not repeated inside the brain.
    assert_eq!(paths(&e.svc, &e.admin, &brain), ["Home.md", "deep/Why-.md", "img/pic.png"]);
    assert_eq!(text(&e.svc, &e.admin, &brain, "Home.md"), "# Home\n[[Why-]]\n");
    assert_eq!(e.svc.read(&e.admin, &brain.id, "img/pic.png").unwrap().bytes, [0, 159, 146, 150]);
    let report = report(&status);
    assert_eq!((report.imported, report.skipped, report.renamed, report.history_entries), (3, 2, 1, 1));
    assert_eq!(e.svc.search(&e.admin, &brain.id, "zqzipmarker", 5).unwrap()[0].path, "deep/Why-.md");
    assert_eq!((status.total, status.done), (3, 3));
    // A session is read once.
    assert_eq!(code(e.svc.import_zip(&e.admin, &status.id, zip.path())), "error-import-closed");

    // Into a folder; without a common folder nothing is stripped.
    let flat = zip_of(|z| {
        entry(z, "a.md", b"a");
        entry(z, "b/c.md", b"c");
    });
    let status = import_zip(&e.svc, &e.admin, folder(&brain, "deep"), "flat", flat.path()).unwrap();
    assert_eq!(report_of(&status).folder, "deep/flat");
    assert_eq!(text(&e.svc, &e.admin, &brain, "deep/flat/b/c.md"), "c");

    // Not an archive at all.
    let junk = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(junk.path(), b"PK\x03\x04 not really").unwrap();
    let brains = e.svc.store.list_brains().unwrap().len();
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Junk", None, 0).unwrap();
    assert_eq!(code(e.svc.import_zip(&e.admin, &begun.id, junk.path())), "error-import-zip");
    let failed = e.svc.import_status(&e.admin, &begun.id).unwrap();
    assert_eq!(
        (failed.state, failed.error.unwrap().code.as_str()),
        (ImportState::Failed, "error-import-zip")
    );
    // The brain of a refused archive was never created.
    assert_eq!(e.svc.store.list_brains().unwrap().len(), brains);
}

#[test]
fn an_archive_cannot_write_outside_the_brain() {
    let e = env();
    let outside = e.dir.path().join("zqescaped.md");
    let zip = zip_of(|z| {
        entry(z, "ok.md", b"fine");
        entry(z, "../zqescaped.md", b"zqescaped");
        entry(z, "a/../../zqescaped.md", b"zqescaped");
        entry(z, "/tmp/zqescaped.md", b"zqescaped");
        entry(z, "..\\zqescaped.md", b"zqescaped");
        entry(z, "C:\\zqescaped.md", b"zqescaped");
        entry(z, &outside.to_string_lossy(), b"zqescaped");
        z.add_symlink("zqescaped-link.md", "/etc/passwd", zip::write::SimpleFileOptions::default()).unwrap();
        z.add_symlink("dir-link", "../..", zip::write::SimpleFileOptions::default()).unwrap();
    });
    let status = import_zip(&e.svc, &e.admin, ImportTarget::NewBrain, "Hostile", zip.path()).unwrap();
    let brain = brain_of(&e.svc, &status);
    assert_eq!(paths(&e.svc, &e.admin, &brain), ["ok.md"]);
    let report = report(&status);
    assert_eq!(report.skipped_reasons, BTreeMap::from([("unsafe-path", 6), ("symlink", 2)]));
    assert_eq!((report.imported, report.skipped), (1, 8));
    // Neither the names nor the contents went anywhere.
    assert_eq!(places(e.dir.path(), "zqescaped"), Vec::<PathBuf>::new());
    assert!(!outside.exists());
    #[cfg(unix)]
    assert!(std::fs::symlink_metadata(e.svc.brains_dir().join(&brain.slug).join("dir-link")).is_err());
}

#[test]
fn an_archive_that_unpacks_to_too_much_is_not_read() {
    let e = env();
    let brains = || e.svc.store.list_brains().unwrap().len();
    let refused = |zip: &Path| {
        let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Bomb", None, 0).unwrap();
        code(e.svc.import_zip(&e.admin, &begun.id, zip))
    };
    // Four megabytes of zeros in a few kilobytes.
    let bomb = zip_of(|z| {
        for n in 0..4 {
            entry(z, &format!("zeros-{n}.md"), &vec![0u8; 1024 * 1024]);
        }
    });
    assert!(std::fs::metadata(bomb.path()).unwrap().len() < 32 * 1024);
    e.svc.set_import_limits(ImportLimits { zip_ratio_floor: 1024 * 1024, ..Default::default() });
    assert_eq!(refused(bomb.path()), "error-import-zip-bomb");
    // What it announces, in total.
    e.svc.set_import_limits(ImportLimits { max_bytes: 3 * 1024 * 1024, ..Default::default() });
    assert_eq!(refused(bomb.path()), "error-import-too-large");
    // The number of its entries, whatever they are.
    e.svc.set_import_limits(ImportLimits { max_entries: 3, ..Default::default() });
    assert_eq!(refused(bomb.path()), "error-import-too-many");
    e.svc.set_import_limits(ImportLimits { max_files: 3, ..Default::default() });
    assert_eq!(refused(bomb.path()), "error-import-too-many");
    // The archive itself.
    e.svc.set_import_limits(ImportLimits { max_bytes: 1024, ..Default::default() });
    assert_eq!(refused(bomb.path()), "error-import-too-large");
    assert_eq!(brains(), 0);
    // Under the floor a compact archive is only a compact archive.
    e.svc.set_import_limits(ImportLimits::default());
    let status = import_zip(&e.svc, &e.admin, ImportTarget::NewBrain, "Zeros", bomb.path()).unwrap();
    assert_eq!(report(&status).imported, 4);
}

/// A Notion export as the "Markdown & CSV" option makes it: every page and
/// folder ends with a space and the identifier of the page, sub-pages and
/// attachments are in a folder named like their page, links are relative
/// paths with their characters encoded.
fn notion_export() -> tempfile::NamedTempFile {
    let root = "5f2c0d1e9a8b4c7d8e6f1a2b3c4d5e6f";
    let roadmap = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";
    let notes = "11112222333344445555666677778888";
    let tasks = "9f8e7d6c5b4a39281706f5e4d3c2b1a0";
    let task = "aaaabbbbccccddddeeeeffff00001111";
    zip_of(|z| {
        entry(
            z,
            &format!("Product wiki {root}.md"),
            format!(
                "# Product wiki\n\n[Roadmap 2025](Product%20wiki%20{root}/Roadmap%202025%20{roadmap}.md)\n\n\
                 [Meeting notes: Q1?](Product%20wiki%20{root}/Meeting%20notes%20Q1%20{notes}.md)\n\n\
                 [Tasks](Product%20wiki%20{root}/Tasks%20{tasks}.csv)\n\n[Notion](https://www.notion.so/{root})\n"
            )
            .as_bytes(),
        );
        entry(
            z,
            &format!("Product wiki {root}/Roadmap 2025 {roadmap}.md"),
            format!(
                "# Roadmap 2025\n\n![Timeline](Roadmap%202025%20{roadmap}/Time%20line%20(v2).png)\n\n\
                 See [Meeting notes: Q1?](Meeting%20notes%20Q1%20{notes}.md) and \
                 [the wiki](../Product%20wiki%20{root}.md).\n"
            )
            .as_bytes(),
        );
        entry(z, &format!("Product wiki {root}/Roadmap 2025 {roadmap}/Time line (v2).png"), b"png");
        entry(
            z,
            &format!("Product wiki {root}/Meeting notes Q1 {notes}.md"),
            format!("# Meeting notes: Q1?\n\n[Roadmap](Roadmap%202025%20{roadmap}.md)\n").as_bytes(),
        );
        entry(z, &format!("Product wiki {root}/Tasks {tasks}.csv"), b"Name,Status\nShip,Done\n");
        entry(z, &format!("Product wiki {root}/Tasks {tasks}_all.csv"), b"Name,Status\nShip,Done\n");
        entry(
            z,
            &format!("Product wiki {root}/Tasks {tasks}/Ship {task}.md"),
            format!("# Ship\n\nStatus: Done\n\n[Roadmap](../Roadmap%202025%20{roadmap}.md)\n").as_bytes(),
        );
    })
}

#[test]
fn a_notion_export_loses_its_identifiers_and_keeps_its_links() {
    let e = env();
    let zip = notion_export();
    let status = import_zip(&e.svc, &e.admin, ImportTarget::NewBrain, "Notion", zip.path()).unwrap();
    let brain = brain_of(&e.svc, &status);
    assert_eq!(
        paths(&e.svc, &e.admin, &brain),
        [
            "Product wiki.md",
            "Product wiki/Meeting notes Q1.md",
            "Product wiki/Roadmap 2025.md",
            "Product wiki/Roadmap 2025/Time line (v2).png",
            "Product wiki/Tasks.csv",
            "Product wiki/Tasks/Ship.md",
            "Product wiki/Tasks_all.csv",
        ]
    );
    let report = report(&status);
    assert!(report.notion);
    // Dropping the identifier is not reported file by file.
    assert_eq!((report.imported, report.renamed, report.skipped, report.links_left), (7, 0, 0, 0));
    assert_eq!(report.links_rewritten, 8);
    assert_eq!(
        text(&e.svc, &e.admin, &brain, "Product wiki.md"),
        "# Product wiki\n\n[Roadmap 2025](Product%20wiki/Roadmap%202025.md)\n\n\
         [Meeting notes: Q1?](Product%20wiki/Meeting%20notes%20Q1.md)\n\n\
         [Tasks](Product%20wiki/Tasks.csv)\n\n[Notion](https://www.notion.so/5f2c0d1e9a8b4c7d8e6f1a2b3c4d5e6f)\n"
    );
    assert_eq!(
        text(&e.svc, &e.admin, &brain, "Product wiki/Roadmap 2025.md"),
        "# Roadmap 2025\n\n![Timeline](Roadmap%202025/Time%20line%20%28v2%29.png)\n\n\
         See [Meeting notes: Q1?](Meeting%20notes%20Q1.md) and [the wiki](../Product%20wiki.md).\n"
    );
    assert_eq!(
        text(&e.svc, &e.admin, &brain, "Product wiki/Tasks/Ship.md"),
        "# Ship\n\nStatus: Done\n\n[Roadmap](../Roadmap%202025.md)\n"
    );
    // Every link Memex sees between the pages leads somewhere.
    let graph = e.svc.graph(&e.admin, &brain.id).unwrap();
    let edges: Vec<(&str, &str)> =
        graph.edges.iter().map(|g| (g.source.as_str(), g.target.as_str())).collect();
    for wanted in [
        ("Product wiki.md", "Product wiki/Roadmap 2025.md"),
        ("Product wiki.md", "Product wiki/Meeting notes Q1.md"),
        ("Product wiki/Roadmap 2025.md", "Product wiki/Meeting notes Q1.md"),
        ("Product wiki/Roadmap 2025.md", "Product wiki.md"),
        ("Product wiki/Meeting notes Q1.md", "Product wiki/Roadmap 2025.md"),
        ("Product wiki/Tasks/Ship.md", "Product wiki/Roadmap 2025.md"),
    ] {
        assert!(edges.contains(&wanted), "{wanted:?} not in {edges:?}");
    }
}

#[test]
fn a_folder_of_the_computer_is_read_and_left_as_it_is() {
    let e = env();
    let outside = tempfile::tempdir().unwrap();
    let source = outside.path().join("My notes");
    let write = |path: &str, text: &str| {
        let full = source.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    write("Home.md", "[[sub/Why?]]");
    write("sub/Why?.md", "why");
    write("sub/data.bin", "\u{0}\u{1}");
    write(".obsidian/plugins/x/main.js", "js");
    write(".git/objects/aa/bb", "blob");
    write("sub/.DS_Store", "x");
    std::fs::write(outside.path().join("secret.txt"), "zqsecret").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), source.join("link.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), source.join("loop")).unwrap();
    }
    let listing = |dir: &Path| {
        let mut all: Vec<String> = places(dir, "").iter().map(|p| p.to_string_lossy().into_owned()).collect();
        all.sort();
        all
    };
    let before = listing(&source);

    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "My notes", None, 0).unwrap();
    let status = e.svc.import_folder(&e.admin, &begun.id, &source).unwrap();
    let brain = brain_of(&e.svc, &status);
    assert_eq!(paths(&e.svc, &e.admin, &brain), ["Home.md", "sub/Why-.md", "sub/data.bin"]);
    assert_eq!(text(&e.svc, &e.admin, &brain, "Home.md"), "[[sub/Why-]]");
    let report = report(&status);
    assert_eq!(report.imported, 3);
    // A hidden folder is one thing left out, whatever it holds.
    let links = if cfg!(unix) { 2 } else { 0 };
    assert_eq!(report.skipped_reasons.get("hidden"), Some(&3));
    assert_eq!(report.skipped_reasons.get("symlink").copied().unwrap_or(0), links);
    assert_eq!(places(e.dir.path(), "zqsecret"), Vec::<PathBuf>::new());
    // The source is only read.
    assert_eq!(listing(&source), before);
    assert_eq!(std::fs::read_to_string(source.join("Home.md")).unwrap(), "[[sub/Why?]]");

    // Never the notes of Memex themselves, nor a folder holding them.
    for inside in [e.svc.brains_dir(), e.svc.brains_dir().join(&brain.slug), e.dir.path().to_path_buf()] {
        let begun = e.svc.import_begin(&e.admin, folder(&brain, ""), "Again", None, 0).unwrap();
        assert_eq!(code(e.svc.import_folder(&e.admin, &begun.id, &inside)), "error-import-source");
    }
    let begun = e.svc.import_begin(&e.admin, folder(&brain, ""), "Gone", None, 0).unwrap();
    assert_eq!(
        code(e.svc.import_folder(&e.admin, &begun.id, &outside.path().join("nope"))),
        "error-import-source"
    );
    let begun = e.svc.import_begin(&e.admin, folder(&brain, ""), "File", None, 0).unwrap();
    assert_eq!(
        code(e.svc.import_folder(&e.admin, &begun.id, &source.join("Home.md"))),
        "error-import-source"
    );
}

#[test]
fn an_encrypted_brain_takes_files_but_no_archive() {
    use memex_core::KeyHandle;
    use memex_crypt::AccountSecret;
    use memex_store::AccountKeys;
    let e = env();
    e.svc.store.set_setting(BRAIN_ENCRYPTION, "optional").unwrap();
    let mut owner = user(&e.svc, "Eve", Role::Admin);
    let secret = AccountSecret::generate();
    e.svc
        .store
        .set_account_keys(
            &owner.user_id,
            &AccountKeys {
                public_key: secret.public().0.to_vec(),
                key_salt: vec![0; 16],
                wrapped_key: vec![0; 16],
                recovery_wrapped_key: Some(vec![0; 16]),
                recovery_confirmed: true,
            },
        )
        .unwrap();
    owner.keys = Some(KeyHandle::account(secret));
    let brain = e.svc.create_brain_with(&owner, "Sealed", true).unwrap();

    // File by file, the normal way in: nothing readable reaches the disk.
    let files = [("zqsealedname.md", "zqsealedbody with [[Other?]]"), ("Other?.md", "x")];
    let status = import(&e.svc, &owner, folder(&brain, ""), "Vault", &files).unwrap();
    assert_eq!(report(&status).imported, 2);
    assert_eq!(text(&e.svc, &owner, &brain, "Vault/zqsealedname.md"), "zqsealedbody with [[Other-]]");
    assert_eq!(places(e.dir.path(), "zqsealed"), Vec::<PathBuf>::new());

    // An archive would wait on the disk in clear: refused before it is sent.
    let begun = e.svc.import_begin(&owner, folder(&brain, ""), "Zip", None, 0).unwrap();
    assert_eq!(code(e.svc.import_zip_file(&owner, &begun.id)), "error-import-encrypted");
    assert!(!e.dir.path().join("imports").join(format!("{}.zip", begun.id)).exists());
}

#[test]
fn an_uploaded_archive_is_kept_private_and_removed() {
    let e = env();
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Up", None, 0).unwrap();
    let (path, limit) = e.svc.import_zip_file(&e.admin, &begun.id).unwrap();
    assert_eq!(limit, ImportLimits::default().max_bytes);
    assert!(path.starts_with(e.dir.path().join("imports")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    let zip = zip_of(|z| entry(z, "a.md", b"a"));
    std::fs::copy(zip.path(), &path).unwrap();
    let status = e.svc.import_zip(&e.admin, &begun.id, &path).unwrap();
    assert_eq!(report(&status).imported, 1);
    assert!(!path.exists());

    // Given up before it was read: the archive goes with the session.
    let begun = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "Up", None, 0).unwrap();
    let (path, _) = e.svc.import_zip_file(&e.admin, &begun.id).unwrap();
    std::fs::copy(zip.path(), &path).unwrap();
    e.svc.import_cancel(&e.admin, &begun.id).unwrap();
    assert!(!path.exists());
    // A member's archive is no larger than what their account may store.
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    e.svc.store.set_setting("max_storage_mb_per_member", "3").unwrap();
    let member = user(&e.svc, "Max", Role::Member);
    let begun = e.svc.import_begin(&member, ImportTarget::NewBrain, "Up", None, 0).unwrap();
    assert_eq!(e.svc.import_zip_file(&member, &begun.id).unwrap().1, 3 * 1024 * 1024);
    // One user keeps a few sessions at most: the oldest gives way.
    let first = e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "S", None, 0).unwrap();
    for _ in 0..SESSIONS_PER_USER {
        e.svc.import_begin(&e.admin, ImportTarget::NewBrain, "S", None, 0).unwrap();
    }
    assert_eq!(code(e.svc.import_status(&e.admin, &first.id)), "error-not-found");
}
