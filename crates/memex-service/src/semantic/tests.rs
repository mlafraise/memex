use super::*;
use crate::{WriteMode, WriteOutcome};
use memex_core::{Level, Restriction, Role, User, Via};
use memex_embed::testing::{self, HashEmbedder};

const DIM: usize = 256;

struct Env {
    dir: tempfile::TempDir,
    svc: Arc<Service>,
    admin: Principal,
    brain: Brain,
    embedder: Arc<HashEmbedder>,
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

/// A service with semantic search switched on and a test embedder, but no
/// background worker: tests call `semantic_sync` and see exact counts.
fn env() -> Env {
    let dir = crate::tests::scratch();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Agency").unwrap();
    let embedder = Arc::new(HashEmbedder::new("hash-v1", DIM));
    use_embedder(&svc, &embedder);
    svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
    svc.semantic_sync().unwrap();
    Env { dir, svc, admin, brain, embedder }
}

fn use_embedder(svc: &Service, embedder: &Arc<HashEmbedder>) {
    let embedder: Arc<dyn Embedder> = embedder.clone();
    svc.semantic_configure(|c| c.embedder = Some(embedder));
}

fn put(e: &Env, path: &str, text: &str) -> WriteOutcome {
    e.svc.write(&e.admin, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap()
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

fn search(e: &Env, p: &Principal, query: &str, mode: Option<SearchMode>) -> SearchResults {
    e.svc.search_with(p, &e.brain.id, query, 20, mode).unwrap()
}

fn paths(results: &SearchResults) -> Vec<&str> {
    results.hits.iter().map(|h| h.path.as_str()).collect()
}

fn semantic_paths(e: &Env, p: &Principal, query: &str) -> Vec<String> {
    e.svc.semantic_search(p, &e.brain.id, query, 20).unwrap().into_iter().map(|h| h.path).collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn disabled_or_without_a_model_search_is_keyword_only_and_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Agency").unwrap();
    for (path, text) in
        [("a.md", "# Zebras\n\nZebras graze."), ("b.md", "# Budget\n\nThe <b>budget</b> & zebras.")]
    {
        svc.write(&admin, &brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap();
    }
    let plain = svc.search(&admin, &brain.id, "zebras", 20).unwrap();
    assert_eq!(plain.len(), 2);

    let check_fallback = |svc: &Service| {
        assert!(!svc.semantic_available());
        for mode in [None, Some(SearchMode::Keyword), Some(SearchMode::Semantic), Some(SearchMode::Hybrid)] {
            let results = svc.search_with(&admin, &brain.id, "zebras", 20, mode).unwrap();
            assert_eq!(results.mode, SearchMode::Keyword, "{mode:?}");
            assert!(!results.semantic_available);
            // Same hits, same order, same snippets and scores as the plain search.
            assert_eq!(results.hits.len(), plain.len());
            for (hit, expected) in results.hits.iter().zip(&plain) {
                assert_eq!(
                    (&hit.path, &hit.title, &hit.snippet, hit.score, hit.matched),
                    (&expected.path, &expected.title, &expected.snippet, expected.score, MatchKind::Keyword)
                );
            }
        }
        let err = svc.semantic_search(&admin, &brain.id, "zebras", 5).unwrap_err();
        assert_eq!((err.kind, err.code.as_str()), (ErrorKind::Conflict, "error-semantic-unavailable"));
    };

    // Never enabled.
    check_fallback(&svc);
    assert_eq!(svc.semantic_sync().unwrap(), PassReport::default());
    let status = svc.semantic_status().unwrap();
    assert!(!status.enabled && !status.installed);
    assert_eq!(status.model.as_ref().unwrap().id, memex_embed::DEFAULT_MODEL_ID);
    assert_eq!((status.index.notes_total, status.index.notes_indexed, status.index.chunks), (2, 0, 0));

    // Enabled, but the model is not installed.
    svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
    svc.semantic_sync().unwrap();
    check_fallback(&svc);
    assert!(svc.semantic_status().unwrap().enabled);

    // With a model: available. Disabled again: back to keywords, vectors kept.
    let embedder = Arc::new(HashEmbedder::new("hash-v1", DIM));
    use_embedder(&svc, &embedder);
    assert_eq!(svc.semantic_sync().unwrap().embedded, 2);
    assert!(svc.semantic_available());
    assert_eq!(svc.search_with(&admin, &brain.id, "zebras", 20, None).unwrap().mode, SearchMode::Hybrid);
    // An explicit keyword search stays what it was.
    let keyword = svc.search_with(&admin, &brain.id, "zebras", 20, Some(SearchMode::Keyword)).unwrap();
    assert!(keyword.semantic_available && keyword.mode == SearchMode::Keyword);
    assert_eq!(
        keyword.hits.iter().map(|h| (&h.path, &h.snippet)).collect::<Vec<_>>(),
        plain.iter().map(|h| (&h.path, &h.snippet)).collect::<Vec<_>>()
    );

    let status = svc.semantic_set_enabled(false).unwrap();
    assert!(!status.enabled && status.installed);
    assert_eq!(status.index.chunks, 2, "disabling keeps the vectors");
    check_fallback(&svc);
    // Nothing is embedded while disabled.
    svc.write(&admin, &brain.id, "c.md", b"new note".to_vec(), WriteMode::Overwrite).unwrap();
    assert_eq!(svc.semantic_sync().unwrap(), PassReport::default());
    assert_eq!(embedder.texts_embedded(), 2);
    // Purge drops them.
    assert_eq!(svc.semantic_purge().unwrap().index.chunks, 0);
}

#[test]
fn hybrid_says_which_side_matched() {
    let e = env();
    put(
        &e,
        "zebra.md",
        "# Zebra facts\n\nZebras have stripes. Zebras live in a herd on the savanna grassland.",
    );
    put(&e, "herd.md", "# Herd animals\n\nAntelopes and wildebeest form a herd on the savanna grassland.");
    put(
        &e,
        "long.md",
        &format!("# Meeting minutes\n\n{}\n\nOne zebra was mentioned.", "Filler sentence here. ".repeat(40)),
    );
    put(&e, "other.md", "# Invoices\n\nPayment terms and overdue reminders.");
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 4);

    // "zebras": a keyword match for zebra.md (word present), and the closest in meaning.
    let results = search(&e, &e.admin, "zebras stripes", None);
    assert_eq!(results.mode, SearchMode::Hybrid);
    assert!(results.semantic_available);
    assert_eq!(results.hits[0].path, "zebra.md");
    assert_eq!(results.hits[0].matched, MatchKind::Both);
    assert!(results.hits[0].snippet.contains("<mark>"), "{}", results.hits[0].snippet);

    // The words "herd savanna grassland antelopes" all occur in herd.md only
    // (keyword side requires every word), but zebra.md shares two of them.
    let results = search(&e, &e.admin, "antelopes herd savanna grassland", Some(SearchMode::Hybrid));
    let by_path: HashMap<&str, &SearchHit> = results.hits.iter().map(|h| (h.path.as_str(), h)).collect();
    assert_eq!(results.hits[0].path, "herd.md");
    assert_eq!(by_path["herd.md"].matched, MatchKind::Both);
    let zebra = by_path["zebra.md"];
    assert_eq!(zebra.matched, MatchKind::Semantic);
    assert!(!zebra.snippet.contains("<mark>"));
    assert!(zebra.snippet.starts_with("Zebras have stripes."), "{}", zebra.snippet);
    assert!(!by_path.contains_key("other.md"), "unrelated notes are not results");
    assert!(results.hits.windows(2).all(|w| w[0].score >= w[1].score));

    // A keyword-only hit: the word sits in a chunk dominated by other text,
    // far from the query in the vector space.
    let results = search(&e, &e.admin, "zebra", Some(SearchMode::Hybrid));
    let long = results.hits.iter().find(|h| h.path == "long.md").unwrap();
    assert!(matches!(long.matched, MatchKind::Keyword | MatchKind::Both));
    let results = search(&e, &e.admin, "mentioned", Some(SearchMode::Hybrid));
    assert_eq!(paths(&results), ["long.md"]);

    // Semantic mode: cosine scores, best passage as snippet, no marks.
    let results = search(&e, &e.admin, "savanna herd", Some(SearchMode::Semantic));
    assert_eq!(results.mode, SearchMode::Semantic);
    assert_eq!(paths(&results)[..2], ["herd.md", "zebra.md"]);
    assert!(results.hits.iter().all(|h| h.matched == MatchKind::Semantic && !h.snippet.contains("<mark>")));
    assert!(results.hits.iter().all(|h| h.score > 0.2 && h.score <= 1.0001));
    assert_eq!(results.hits[0].title, "Herd animals");

    // JSON shape of a hit.
    let json = serde_json::to_value(&results).unwrap();
    assert_eq!(json["mode"], "semantic");
    assert_eq!(json["semantic_available"], true);
    assert_eq!(json["hits"][0]["match"], "semantic");
    let keys: Vec<&String> = json["hits"][0].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["match", "path", "score", "snippet", "title"]);

    // Empty queries find nothing in any mode.
    for mode in [None, Some(SearchMode::Semantic), Some(SearchMode::Hybrid), Some(SearchMode::Keyword)] {
        assert!(search(&e, &e.admin, "  ", mode).hits.is_empty());
    }
    assert!(e.svc.semantic_search(&e.admin, &e.brain.id, "", 5).unwrap().is_empty());
    // A query made only of words no note contains matches nothing.
    assert!(search(&e, &e.admin, "xylophone quartz", Some(SearchMode::Semantic)).hits.is_empty());
}

#[test]
fn semantic_snippets_are_escaped_and_bounded() {
    let e = env();
    put(
        &e,
        "html.md",
        "# Markup\n\nUse <script>alert('x')</script> & \"quotes\"\nacross   lines for tomatoes.",
    );
    put(&e, "big.md", &format!("# Big\n\n{}", "tomatoes ripen slowly in the garden ".repeat(30)));
    put(&e, "bare.md", "---\ntitle: Tomatoes harvest plan\n---\n");
    e.svc.semantic_sync().unwrap();

    let results = search(&e, &e.admin, "tomatoes", Some(SearchMode::Semantic));
    let hit = |path: &str| results.hits.iter().find(|h| h.path == path).unwrap();
    assert_eq!(
        hit("html.md").snippet,
        "Use &lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt; &amp; &quot;quotes&quot; across lines for tomatoes."
    );
    let big = &hit("big.md").snippet;
    assert!(big.chars().count() <= SNIPPET_CHARS + 1 && big.ends_with('…'), "{big}");
    // A note that is only front matter is found by its title there; the
    // snippet is empty rather than made up.
    assert_eq!((hit("bare.md").title.as_str(), hit("bare.md").snippet.as_str()), ("bare", ""));

    // The MCP-style result carries the passage as plain text.
    let hits = e.svc.semantic_search(&e.admin, &e.brain.id, "tomatoes", 10).unwrap();
    let html = hits.iter().find(|h| h.path == "html.md").unwrap();
    assert!(
        html.excerpt.contains("<script>alert('x')</script> & \"quotes\"\nacross   lines"),
        "{}",
        html.excerpt
    );
    assert_eq!(html.title, "Markup");
    assert!(html.score > 0.2);
    assert_eq!(e.svc.semantic_search(&e.admin, &e.brain.id, "tomatoes", 1).unwrap().len(), 1);
}

#[test]
fn hidden_notes_never_appear_and_do_not_move_visible_ones() {
    let e = env();
    // Visible and hidden notes interleave in the ranking for this query.
    put(&e, "Clients/Martin/a.md", "# A\n\nzebra zebra zebra migration report");
    put(&e, "Finance/secret1.md", "# S1\n\nzebra zebra migration report budget");
    put(&e, "Clients/Martin/b.md", "# B\n\nzebra migration notes and other words here");
    put(&e, "Finance/secret2.md", "# S2\n\nzebra migration");
    put(&e, "Clients/Martin/c.md", "# C\n\nmigration of birds, mostly unrelated words in this note");
    put(&e, "Clients/Leroux/d.md", "# D\n\nzebra migration report for Leroux");
    put(&e, "Clients/Martin/unrelated.md", "# U\n\ninvoices and payment terms");
    e.svc.semantic_sync().unwrap();

    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Read).unwrap();
    let capped = delegate(&e.admin, &e.brain, "Clients/Martin", Level::Read);
    let member = user(&e.svc, "member", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &member.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Finance", &member.user_id, Level::None).unwrap();
    let stranger = user(&e.svc, "stranger", Role::Member);

    let query = "zebra migration report";
    let all = semantic_paths(&e, &e.admin, query);
    assert!(all.len() >= 6 && all.iter().any(|p| p.starts_with("Finance/")), "{all:?}");
    let visible_in_order =
        |keep: &dyn Fn(&str) -> bool| -> Vec<String> { all.iter().filter(|p| keep(p)).cloned().collect() };

    for (who, principal) in [("guest", &guest), ("capped client", &capped)] {
        let expected = visible_in_order(&|p| p.starts_with("Clients/Martin/"));
        assert!(expected.len() >= 3);
        assert_eq!(semantic_paths(&e, principal, query), expected, "{who}: semantic");
        for mode in [Some(SearchMode::Semantic), Some(SearchMode::Hybrid), None] {
            let results = search(&e, principal, query, mode);
            assert!(paths(&results).iter().all(|p| p.starts_with("Clients/Martin/")), "{who} {mode:?}");
        }
        assert_eq!(paths(&search(&e, principal, query, Some(SearchMode::Semantic))), expected, "{who}");
        // Scores of visible notes are exactly what an administrator sees.
        let admin_scores: HashMap<String, f32> = e
            .svc
            .semantic_search(&e.admin, &e.brain.id, query, 20)
            .unwrap()
            .into_iter()
            .map(|h| (h.path, h.score))
            .collect();
        for hit in e.svc.semantic_search(principal, &e.brain.id, query, 20).unwrap() {
            assert_eq!(hit.score, admin_scores[&hit.path], "{who}: {}", hit.path);
        }
        // A query that only a hidden note answers finds nothing.
        assert!(semantic_paths(&e, principal, "budget").is_empty(), "{who}");
        assert!(search(&e, principal, "budget", None).hits.is_empty(), "{who}");
    }
    // A hole punched in an otherwise readable brain.
    assert_eq!(semantic_paths(&e, &member, query), visible_in_order(&|p| !p.starts_with("Finance/")));
    // With a limit, hidden notes do not use up result slots.
    let top2: Vec<String> =
        e.svc.semantic_search(&guest, &e.brain.id, query, 2).unwrap().into_iter().map(|h| h.path).collect();
    assert_eq!(top2, visible_in_order(&|p| p.starts_with("Clients/Martin/"))[..2]);
    // A user with no right on the brain gets "not found", like everywhere else.
    assert_eq!(
        e.svc.semantic_search(&stranger, &e.brain.id, query, 5).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        e.svc.search_with(&stranger, &e.brain.id, query, 5, None).unwrap_err().kind,
        ErrorKind::NotFound
    );
    // A cap narrower than the user's own rights wins; a wider one does not widen them.
    let wide = delegate(&guest, &e.brain, "", Level::Editor);
    assert_eq!(semantic_paths(&e, &wide, query), semantic_paths(&e, &guest, query));

    // Rights changes apply to the very next query (the cache holds vectors, not decisions).
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::None).unwrap();
    assert!(e.svc.semantic_search(&guest, &e.brain.id, query, 5).is_err());
}

#[test]
fn indexing_follows_writes_deletes_and_moves() {
    let e = env();
    put(&e, "a.md", "# A\n\nzebra one");
    put(&e, "dir/b.md", "# B\n\nzebra two");
    put(&e, "image.png", "not a note");
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport { embedded: 2, ..Default::default() });
    assert_eq!(e.embedder.texts_embedded(), 2);
    let status = e.svc.semantic_status().unwrap();
    assert_eq!((status.index.notes_total, status.index.notes_indexed, status.index.chunks), (2, 2, 2));
    assert_eq!(status.index.state, IndexState::Idle);
    assert_eq!(status.model.unwrap().id, "hash-v1");

    // Nothing changed: nothing to do.
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport::default());
    assert_eq!(e.embedder.texts_embedded(), 2);

    // A changed note is embedded again, alone.
    put(&e, "a.md", "# A\n\ngiraffe now");
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 1);
    assert_eq!(e.embedder.texts_embedded(), 3);
    assert_eq!(semantic_paths(&e, &e.admin, "giraffe"), ["a.md"]);
    assert_eq!(semantic_paths(&e, &e.admin, "zebra"), ["dir/b.md"]);

    // Moving a note keeps its vectors: no inference.
    e.svc.rename(&e.admin, &e.brain.id, "a.md", "moved/a.md").unwrap();
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport { reused: 1, removed: 1, ..Default::default() });
    assert_eq!(e.embedder.texts_embedded(), 3, "a move must not re-embed");
    assert_eq!(semantic_paths(&e, &e.admin, "giraffe"), ["moved/a.md"]);
    // The same for a whole folder.
    e.svc.rename(&e.admin, &e.brain.id, "dir", "archive").unwrap();
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport { reused: 1, removed: 1, ..Default::default() });
    assert_eq!(e.embedder.texts_embedded(), 3);
    assert_eq!(semantic_paths(&e, &e.admin, "zebra"), ["archive/b.md"]);
    // A copy with identical content reuses them too.
    put(&e, "copy.md", "# B\n\nzebra two");
    assert_eq!(e.svc.semantic_sync().unwrap().reused, 1);
    assert_eq!(e.embedder.texts_embedded(), 3);
    assert_eq!(semantic_paths(&e, &e.admin, "zebra").len(), 2);

    // Deleted notes disappear from results and from the table.
    e.svc.delete(&e.admin, &e.brain.id, "moved/a.md", None).unwrap();
    e.svc.delete(&e.admin, &e.brain.id, "archive", None).unwrap();
    assert_eq!(e.svc.semantic_sync().unwrap().removed, 2);
    assert!(semantic_paths(&e, &e.admin, "giraffe").is_empty());
    assert_eq!(semantic_paths(&e, &e.admin, "zebra"), ["copy.md"]);
    let status = e.svc.semantic_status().unwrap();
    assert_eq!((status.index.notes_total, status.index.notes_indexed, status.index.chunks), (1, 1, 1));

    // Long notes are several chunks; the best one is the excerpt.
    let long = format!(
        "# Long\n\n## Part one\n\n{}\n\n## Part two\n\nThe pelican appears only here.\n",
        "Common filler words repeated again. ".repeat(100)
    );
    put(&e, "long.md", &long);
    e.svc.semantic_sync().unwrap();
    assert!(e.svc.semantic_status().unwrap().index.chunks > 3);
    let hits = e.svc.semantic_search(&e.admin, &e.brain.id, "pelican", 5).unwrap();
    assert_eq!(
        (hits[0].path.as_str(), hits[0].excerpt.as_str()),
        ("long.md", "The pelican appears only here.")
    );

    // Files that are not UTF-8 are skipped once, not retried forever.
    e.svc.write(&e.admin, &e.brain.id, "latin1.txt", vec![0xe9, 0xe8, 0xff], WriteMode::Overwrite).unwrap();
    let before = e.embedder.texts_embedded();
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 0);
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport::default());
    assert_eq!(e.embedder.texts_embedded(), before);
    let status = e.svc.semantic_status().unwrap();
    assert_eq!(status.index.notes_indexed, 2);

    // Deleting a brain drops its vectors.
    e.svc.delete_brain(&e.admin, &e.brain.id).unwrap();
    assert_eq!(e.svc.store.embedding_counts("hash-v1").unwrap(), (0, 0));
    assert_eq!(e.svc.semantic_sync().unwrap(), PassReport::default());
}

#[test]
fn a_restart_resumes_where_indexing_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (brain_id, admin) = {
        let svc = Arc::new(Service::open(dir.path()).unwrap());
        let admin = user(&svc, "admin", Role::Admin);
        let brain = svc.create_brain(&admin, "Agency").unwrap();
        let embedder = Arc::new(HashEmbedder::new("hash-v1", DIM));
        use_embedder(&svc, &embedder);
        svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
        for i in 0..5 {
            let text = format!("# Note {i}\n\nzebra number{i}");
            svc.write(&admin, &brain.id, &format!("n{i}.md"), text.into_bytes(), WriteMode::Overwrite)
                .unwrap();
        }
        assert_eq!(svc.semantic_sync().unwrap().embedded, 5);
        // Written, changed and deleted just before the server stops: never embedded.
        svc.write(&admin, &brain.id, "late.md", b"# Late\n\nzebra latecomer".to_vec(), WriteMode::Overwrite)
            .unwrap();
        svc.write(&admin, &brain.id, "n0.md", b"# Note 0\n\nrewritten heron".to_vec(), WriteMode::Overwrite)
            .unwrap();
        svc.delete(&admin, &brain.id, "n1.md", None).unwrap();
        (brain.id, admin)
    };

    let svc = Arc::new(Service::open(dir.path()).unwrap());
    // The setting survived; the model is loaded again at start.
    assert!(!svc.semantic_available());
    let embedder = Arc::new(HashEmbedder::new("hash-v1", DIM));
    use_embedder(&svc, &embedder);
    let report = svc.semantic_sync().unwrap();
    assert_eq!(report, PassReport { embedded: 2, removed: 1, ..Default::default() });
    assert_eq!(embedder.texts_embedded(), 2, "only what changed while stopped is embedded");
    assert!(svc.semantic_available());
    let found = |query: &str| -> Vec<String> {
        svc.semantic_search(&admin, &brain_id, query, 20).unwrap().into_iter().map(|h| h.path).collect()
    };
    assert_eq!(found("latecomer"), ["late.md"]);
    assert_eq!(found("heron"), ["n0.md"]);
    assert_eq!(found("zebra").len(), 4);
    assert!(!found("zebra").contains(&"n1.md".to_string()));
}

#[test]
fn another_model_embeds_everything_again() {
    let e = env();
    for i in 0..4 {
        put(&e, &format!("n{i}.md"), &format!("# Note {i}\n\nzebra number{i}"));
    }
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 4);
    assert_eq!(e.svc.store.embedding_counts("hash-v1").unwrap(), (4, 4));

    // A model with another id and another dimension.
    let second = Arc::new(HashEmbedder::new("hash-v2", 64));
    use_embedder(&e.svc, &second);
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 4);
    assert_eq!(second.texts_embedded(), 4);
    assert_eq!(e.embedder.texts_embedded(), 4, "the old model is not called anymore");
    assert_eq!(e.svc.store.embedding_counts("hash-v1").unwrap(), (0, 0), "old vectors are replaced");
    assert_eq!(e.svc.store.embedding_counts("hash-v2").unwrap(), (4, 4));
    let status = e.svc.semantic_status().unwrap();
    assert_eq!((status.model.unwrap().dimensions, status.index.notes_indexed), (64, 4));
    assert_eq!(semantic_paths(&e, &e.admin, "number2")[0], "n2.md");

    // Reindex: everything again with the same model.
    e.svc.semantic_reindex().unwrap();
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 4);
    assert_eq!(second.texts_embedded(), 8);
}

#[test]
fn a_thousand_notes_index_and_answer_quickly() {
    let e = env();
    // Written straight to the brain folder and picked up like external
    // changes: a thousand individual commits would only measure git.
    let root = e.dir.path().join("brains").join(&e.brain.slug);
    for i in 0..1000 {
        let folder = root.join(format!("folder{}", i % 20));
        std::fs::create_dir_all(&folder).unwrap();
        let text = format!(
            "# Note {i}\n\nTopic{i} is discussed here with common words. {}\n\n## Details\n\nUnique{i} detail.\n",
            "More shared filler text follows. ".repeat(20)
        );
        std::fs::write(folder.join(format!("note{i}.md")), text).unwrap();
    }
    e.svc.reconcile(&e.brain.id).unwrap();

    let started = Instant::now();
    let report = e.svc.semantic_sync().unwrap();
    let indexing = started.elapsed();
    assert_eq!(report.embedded, 1000);
    let status = e.svc.semantic_status().unwrap();
    assert_eq!((status.index.notes_total, status.index.notes_indexed), (1000, 1000));
    assert!(status.index.chunks >= 2000, "{}", status.index.chunks);

    // The first query loads the vectors; later ones use the cache.
    let started = Instant::now();
    let first = e.svc.semantic_search(&e.admin, &e.brain.id, "unique777 detail", 5).unwrap();
    let cold = started.elapsed();
    assert_eq!(first[0].path, "folder17/note777.md");
    let started = Instant::now();
    for i in 0..20 {
        let hits = e.svc.search_with(&e.admin, &e.brain.id, &format!("topic{i}"), 10, None).unwrap();
        assert_eq!(hits.hits[0].path, format!("folder{i}/note{i}.md"));
    }
    let warm = started.elapsed() / 20;
    println!("1000 notes: indexing {indexing:?}, first query {cold:?}, later queries {warm:?}");
    // Loose bounds (debug build, shared CI machine); the point is the order
    // of magnitude: seconds to index, milliseconds to answer.
    assert!(indexing < Duration::from_secs(60), "indexing took {indexing:?}");
    assert!(cold < Duration::from_secs(5), "first query took {cold:?}");
    assert!(warm < Duration::from_millis(500), "queries took {warm:?}");
}

#[test]
fn the_vector_cache_respects_its_budget_and_never_serves_stale_rows() {
    let e = env();
    let second = e.svc.create_brain(&e.admin, "Second").unwrap();
    put(&e, "a.md", "zebra alpha");
    e.svc.write(&e.admin, &second.id, "b.md", b"zebra beta".to_vec(), WriteMode::Overwrite).unwrap();
    e.svc.semantic_sync().unwrap();
    let cached = |svc: &Service| -> Vec<String> {
        let mut ids: Vec<String> = lock(&svc.semantic.cache).brains.keys().cloned().collect();
        ids.sort();
        ids
    };
    let query = |brain: &str| e.svc.semantic_search(&e.admin, brain, "zebra", 5).unwrap().len();

    assert!(cached(&e.svc).is_empty(), "nothing is loaded before the first query");
    assert_eq!((query(&e.brain.id), query(&second.id)), (1, 1));
    assert_eq!(cached(&e.svc).len(), 2);

    // Room for one brain only: the least recently used one is dropped.
    let one_brain = DIM * 4 + 200;
    e.svc.semantic_configure(|c| c.cache_bytes = one_brain);
    e.svc.semantic.invalidate(None);
    assert_eq!(query(&e.brain.id), 1);
    assert_eq!(query(&second.id), 1);
    assert_eq!(cached(&e.svc), std::slice::from_ref(&second.id));
    // Too small for any brain: queries still work, nothing is kept.
    e.svc.semantic_configure(|c| c.cache_bytes = 16);
    e.svc.semantic.invalidate(None);
    assert_eq!(query(&e.brain.id), 1);
    assert!(cached(&e.svc).is_empty());

    // A write is visible to the query that follows the next pass.
    e.svc.semantic_configure(|c| c.cache_bytes = 1 << 30);
    assert_eq!(query(&e.brain.id), 1);
    put(&e, "c.md", "zebra gamma");
    e.svc.semantic_sync().unwrap();
    assert_eq!(query(&e.brain.id), 2);
    // A note edited after it was embedded: the stored offsets are clamped
    // to the new text instead of slicing out of bounds.
    put(&e, "a.md", "z");
    let hits = e.svc.semantic_search(&e.admin, &e.brain.id, "zebra alpha", 5).unwrap();
    assert!(hits.iter().any(|h| h.path == "a.md" && h.excerpt == "z"));
}

#[test]
fn notes_that_just_changed_wait_for_a_quiet_moment() {
    let e = env();
    let quiet = Duration::from_secs(3600);
    e.svc.semantic_configure(|c| c.debounce = quiet);
    put(&e, "settled.md", "# Settled\n\nzebra written long ago");
    put(&e, "typing.md", "# Draft\n\nheron draft");
    // What the event stream records for a note being typed right now.
    let key = (e.brain.id.clone(), "typing.md".to_string());
    lock(&e.svc.semantic.recent).insert(key.clone(), Instant::now());

    // The worker's pass leaves it alone and says when to come back.
    let (report, retry_at) = e.svc.semantic_pass(true).unwrap();
    assert_eq!(report, PassReport { embedded: 1, deferred: 1, ..Default::default() });
    let retry_in = retry_at.unwrap().saturating_duration_since(Instant::now());
    assert!(retry_in > quiet - Duration::from_secs(60) && retry_in <= quiet, "{retry_in:?}");
    assert!(semantic_paths(&e, &e.admin, "heron").is_empty());
    let status = e.svc.semantic_status().unwrap();
    assert_eq!((status.index.notes_indexed, status.index.notes_total), (1, 2));
    // Still typing: still deferred, and nothing is embedded twice.
    let (report, _) = e.svc.semantic_pass(true).unwrap();
    assert_eq!(report, PassReport { deferred: 1, ..Default::default() });

    // Once the last change is older than the quiet time, it is embedded.
    if let Some(long_ago) = Instant::now().checked_sub(quiet + Duration::from_secs(1)) {
        lock(&e.svc.semantic.recent).insert(key.clone(), long_ago);
        let (report, retry_at) = e.svc.semantic_pass(true).unwrap();
        assert_eq!((report, retry_at), (PassReport { embedded: 1, ..Default::default() }, None));
        assert_eq!(semantic_paths(&e, &e.admin, "heron"), ["typing.md"]);
        assert!(lock(&e.svc.semantic.recent).is_empty(), "handled notes are forgotten");
    }
    // A note moved a moment ago does not wait either: its content already
    // has vectors, and they must be taken before its old path loses them.
    let embedded = e.embedder.texts_embedded();
    e.svc.rename(&e.admin, &e.brain.id, "settled.md", "moved.md").unwrap();
    lock(&e.svc.semantic.recent).insert((e.brain.id.clone(), "moved.md".to_string()), Instant::now());
    let (report, retry_at) = e.svc.semantic_pass(true).unwrap();
    assert_eq!((report, retry_at), (PassReport { reused: 1, removed: 1, ..Default::default() }, None));
    assert_eq!(e.embedder.texts_embedded(), embedded);
    assert_eq!(semantic_paths(&e, &e.admin, "zebra"), ["moved.md"]);

    // An explicit synchronization does not wait.
    put(&e, "typing.md", "# Draft\n\npelican draft");
    lock(&e.svc.semantic.recent).insert(key, Instant::now());
    assert_eq!(e.svc.semantic_sync().unwrap().embedded, 1);
    assert_eq!(semantic_paths(&e, &e.admin, "pelican"), ["typing.md"]);
}

#[test]
fn the_background_worker_follows_changes() {
    let e = env();
    e.svc.semantic_configure(|c| c.debounce = Duration::from_millis(100));
    put(&e, "before.md", "# Before\n\nzebra written before the worker starts");
    e.svc.semantic_start();
    e.svc.semantic_start();
    // The startup pass embeds what is already there.
    wait_for("the startup pass", || semantic_paths(&e, &e.admin, "zebra") == ["before.md"]);

    // Saves of a note end up with its last version indexed.
    for i in 0..5 {
        put(&e, "typing.md", &format!("# Draft\n\nheron draft version {i}"));
    }
    wait_for("the last version", || {
        e.svc.semantic_search(&e.admin, &e.brain.id, "heron", 5).unwrap().first().map(|h| h.excerpt.clone())
            == Some("heron draft version 4".to_string())
    });

    // Deletions and moves are followed too, and a move costs no inference.
    wait_for("the worker to settle", || {
        let status = e.svc.semantic_status().unwrap();
        status.index.state == IndexState::Idle && status.index.notes_indexed == 2
    });
    let embedded = e.embedder.texts_embedded();
    e.svc.rename(&e.admin, &e.brain.id, "typing.md", "final.md").unwrap();
    e.svc.delete(&e.admin, &e.brain.id, "before.md", None).unwrap();
    wait_for("the move", || semantic_paths(&e, &e.admin, "heron") == ["final.md"]);
    wait_for("the delete", || semantic_paths(&e, &e.admin, "zebra").is_empty());
    assert_eq!(e.embedder.texts_embedded(), embedded, "the move reused the vectors");

    // Disabling stops indexing; enabling again catches up.
    e.svc.semantic_set_enabled(false).unwrap();
    put(&e, "while-off.md", "# Off\n\npelican written while disabled");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(e.embedder.texts_embedded(), embedded);
    assert!(!e.svc.semantic_available());
    let status = e.svc.semantic_set_enabled(true).unwrap();
    assert!(status.enabled && status.installed);
    wait_for("catching up", || {
        e.svc.semantic_available() && semantic_paths(&e, &e.admin, "pelican") == ["while-off.md"]
    });

    // Dropping the service ends the worker threads (the test would hang or
    // leak the temporary directory otherwise).
    let weak = Arc::downgrade(&e.svc);
    drop(e);
    wait_for("the worker to let go of the service", || weak.upgrade().is_none());
}

/// Serves release assets from a local directory.
struct LocalFetcher {
    dir: PathBuf,
    calls: Mutex<Vec<String>>,
}

impl ModelFetcher for LocalFetcher {
    fn fetch(
        &self,
        name: &str,
        dest: &Path,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<(), String> {
        lock(&self.calls).push(name.to_string());
        let bytes = std::fs::read(self.dir.join(name)).map_err(|e| format!("{name}: {e}"))?;
        progress(bytes.len() as u64 / 2, Some(bytes.len() as u64));
        std::fs::write(dest, &bytes).map_err(|e| e.to_string())?;
        progress(bytes.len() as u64, Some(bytes.len() as u64));
        Ok(())
    }
}

#[test]
fn enabling_installs_the_published_model_then_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let release = tempfile::tempdir().unwrap();
    let source = release.path().join("source");
    let manifest = testing::write_tiny_model(&source, "tiny-published");
    testing::pack_archive(&source, release.path());
    let archive_name = "memex-model-tiny-published.tar.gz";

    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Agency").unwrap();
    svc.write(&admin, &brain.id, "a.md", b"# Stripes\n\nzebra budget".to_vec(), WriteMode::Overwrite)
        .unwrap();
    svc.write(&admin, &brain.id, "b.md", b"# Plants\n\ngarden tomato".to_vec(), WriteMode::Overwrite)
        .unwrap();
    svc.semantic_configure(|c| {
        c.published = manifest.clone();
        c.debounce = Duration::from_millis(50);
    });

    // No download source: the failure is reported, nothing else breaks.
    let status = svc.semantic_set_enabled(true).unwrap();
    assert!(status.enabled && !status.installed);
    assert_eq!(status.model.as_ref().unwrap().id, "tiny-published");
    assert_eq!(status.install.state, InstallState::Failed);
    assert!(status.install.error.as_deref().unwrap().contains("memex model install --from"));
    assert!(!svc.semantic_available());

    // A source serving a tampered archive: refused, nothing installed.
    let tampered = tempfile::tempdir().unwrap();
    let mut bytes = std::fs::read(release.path().join(archive_name)).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(tampered.path().join(archive_name), &bytes).unwrap();
    std::fs::copy(
        release.path().join(format!("{archive_name}.sha256")),
        tampered.path().join(format!("{archive_name}.sha256")),
    )
    .unwrap();
    let bad = Arc::new(LocalFetcher { dir: tampered.path().to_path_buf(), calls: Mutex::new(Vec::new()) });
    svc.semantic_configure(|c| c.fetcher = Some(bad.clone()));
    svc.semantic_install();
    wait_for("the failed installation", || {
        svc.semantic_status().unwrap().install.state == InstallState::Failed
    });
    let status = svc.semantic_status().unwrap();
    assert!(status.install.error.as_deref().unwrap().contains("SHA-256"), "{:?}", status.install.error);
    assert!(!status.installed);
    assert_eq!(*lock(&bad.calls), [format!("{archive_name}.sha256"), archive_name.to_string()]);

    // The real source: downloaded, verified, installed, loaded, indexed.
    let good = Arc::new(LocalFetcher { dir: release.path().to_path_buf(), calls: Mutex::new(Vec::new()) });
    svc.semantic_configure(|c| c.fetcher = Some(good.clone()));
    let status = svc.semantic_set_enabled(true).unwrap();
    assert!(matches!(
        status.install.state,
        InstallState::Downloading | InstallState::Verifying | InstallState::Idle
    ));
    wait_for("installation and indexing", || {
        let status = svc.semantic_status().unwrap();
        // The worker may load the model a moment before the installation
        // thread reports that it is done.
        status.installed
            && status.install.state == InstallState::Idle
            && svc.semantic_available()
            && status.index.notes_indexed == 2
    });
    let status = svc.semantic_status().unwrap();
    assert_eq!(status.install, InstallStatus { state: InstallState::Idle, progress: None, error: None });
    let model = status.model.unwrap();
    assert_eq!(
        (model.id.as_str(), model.dimensions, model.license.as_str()),
        ("tiny-published", 8, "CC0-1.0")
    );
    assert_eq!(model.size_bytes, manifest.size_bytes());
    assert_eq!(svc.store.get_setting(SETTING_MODEL).unwrap().as_deref(), Some("tiny-published"));
    assert!(dir.path().join("models/tiny-published/manifest.json").exists());
    // Download leftovers are cleaned up.
    let left: Vec<_> =
        std::fs::read_dir(dir.path().join("models")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["tiny-published"]);
    // The real model code path answers queries.
    let hits = svc.semantic_search(&admin, &brain.id, "tomato garden", 5).unwrap();
    assert_eq!(hits[0].path, "b.md");
    // Enabling again does not download again.
    svc.semantic_set_enabled(true).unwrap();
    assert_eq!(lock(&good.calls).len(), 2);

    // A model whose files were damaged on disk is not used after a restart.
    // (The worker may hold the service for the length of a pass: wait for
    // it to be gone, as a real restart is a new process.)
    let old = Arc::downgrade(&svc);
    drop(svc);
    wait_for("the first service to stop", || old.upgrade().is_none());
    let weights = dir.path().join("models/tiny-published/model.safetensors");
    let mut bytes = std::fs::read(&weights).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&weights, bytes).unwrap();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    svc.semantic_configure(|c| c.published = manifest.clone());
    svc.semantic_sync().unwrap();
    assert!(!svc.semantic_available());
    let status = svc.semantic_status().unwrap();
    assert_eq!(status.install.state, InstallState::Failed);
    assert!(status.install.error.unwrap().contains("model.safetensors"));
    assert_eq!(svc.search_with(&admin, &brain.id, "zebra", 5, None).unwrap().mode, SearchMode::Keyword);
}

fn search_within(
    e: &Env,
    p: &Principal,
    query: &str,
    folder: &str,
    mode: SearchMode,
    limit: usize,
) -> Vec<String> {
    let options = SearchOptions { limit, mode: Some(mode), folder, ..SearchOptions::default() };
    let results = e.svc.search_within(p, &e.brain.id, query, &options).unwrap();
    assert_eq!(results.mode, mode);
    results.hits.into_iter().map(|h| h.path).collect()
}

const EVERY_MODE: [SearchMode; 3] = [SearchMode::Keyword, SearchMode::Semantic, SearchMode::Hybrid];

/// The whole point of searching a folder: its notes are the candidates.
/// Here they match far less well than 160 notes elsewhere, more than any
/// search of the whole brain considers, and are still what is returned.
#[test]
fn a_folder_is_searched_on_its_own_in_every_mode() {
    let e = env();
    for i in 0..160 {
        put(&e, &format!("Archive/{i:03}.md"), "# Zebra migration report\n\nzebra migration report\n");
    }
    let filler = "Minutes of a meeting about invoices, suppliers, deadlines and holidays.";
    for name in ["one", "two", "Sub/three", "Sub/Deep/four"] {
        let text = format!("# Call {name}\n\n{filler} Then the zebra migration report was mentioned.\n");
        put(&e, &format!("Clients/Martin/{name}.md"), &text);
    }
    put(&e, "Clients/Martinez/five.md", "# Zebra migration report\n\nzebra migration report\n");
    put(&e, "Clients/Martin/old.md", "---\narchived: true\n---\n# Old\n\nzebra migration report\n");
    e.svc.semantic_sync().unwrap();

    let query = "zebra migration report";
    let sorted = |mut paths: Vec<String>| {
        paths.sort_unstable();
        paths
    };
    let folder_notes = [
        "Clients/Martin/Sub/Deep/four.md",
        "Clients/Martin/Sub/three.md",
        "Clients/Martin/one.md",
        "Clients/Martin/two.md",
    ];
    for mode in EVERY_MODE {
        // The largest answer over the whole brain holds none of them.
        let everywhere = search_within(&e, &e.admin, query, "", mode, 100);
        assert_eq!(everywhere.len(), 100, "{mode:?}");
        assert!(!everywhere.iter().any(|path| path.starts_with("Clients/Martin/")), "{mode:?}");

        assert_eq!(sorted(search_within(&e, &e.admin, query, "Clients/Martin", mode, 20)), folder_notes);
        let two = search_within(&e, &e.admin, query, "Clients/Martin", mode, 2);
        assert_eq!(two.len(), 2, "{mode:?}");
        assert!(two.iter().all(|path| path.starts_with("Clients/Martin/")), "{mode:?} {two:?}");
        // The order inside the folder is the one of the whole brain.
        let wide = search_within(&e, &e.admin, query, "Clients/Martin", mode, 20);
        assert_eq!(two[..], wide[..2], "{mode:?}");

        assert_eq!(
            sorted(search_within(&e, &e.admin, query, " /Clients/Martin/Sub/ ", mode, 20)),
            folder_notes[..2],
            "{mode:?}"
        );
        assert_eq!(
            search_within(&e, &e.admin, query, "Clients/Martinez", mode, 20),
            ["Clients/Martinez/five.md"]
        );
        assert_eq!(search_within(&e, &e.admin, query, "Clients", mode, 20).len(), 5, "{mode:?}");
        // Whole segments, case included; a note is not a folder.
        for folder in ["Clients/Mart", "clients/martin", "Clients/Martin/one.md", "Nowhere"] {
            assert!(search_within(&e, &e.admin, query, folder, mode, 20).is_empty(), "{mode:?} {folder}");
        }
    }

    // Archived notes of the folder come back with the others when asked for.
    for mode in [SearchMode::Keyword, SearchMode::Hybrid] {
        let options = SearchOptions {
            mode: Some(mode),
            folder: "Clients/Martin",
            include_archived: true,
            ..SearchOptions::default()
        };
        let found = e.svc.search_within(&e.admin, &e.brain.id, query, &options).unwrap();
        let mut expected: Vec<&str> = folder_notes.to_vec();
        expected.push("Clients/Martin/old.md");
        expected.sort_unstable();
        assert_eq!(sorted(found.hits.into_iter().map(|h| h.path).collect()), expected, "{mode:?}");
    }

    // A path that cannot be one of a brain is refused, as everywhere else.
    for folder in ["../Agency", "a//b", "Clients/.git"] {
        let options = SearchOptions { folder, ..SearchOptions::default() };
        let refused = e.svc.search_within(&e.admin, &e.brain.id, query, &options).unwrap_err();
        assert_eq!(
            (refused.kind, refused.code.as_str()),
            (ErrorKind::Invalid, "error-path-invalid"),
            "{folder}"
        );
    }
}

#[test]
fn a_folder_never_widens_what_the_caller_reads() {
    let e = env();
    put(&e, "Clients/Martin/a.md", "# A\n\nzebra migration report");
    put(&e, "Clients/Martin/Private/b.md", "# B\n\nzebra migration report budget");
    put(&e, "Clients/Leroux/c.md", "# C\n\nzebra migration report for Leroux");
    put(&e, "Finance/d.md", "# D\n\nzebra migration report");
    e.svc.semantic_sync().unwrap();
    let query = "zebra migration report";

    // Grants on folders: one read, with a hole in it.
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin/Private", &guest.user_id, Level::None).unwrap();
    // A client capped to one folder.
    let capped = delegate(&e.admin, &e.brain, "Clients/Martin", Level::Read);

    for mode in EVERY_MODE {
        let sorted = |who: &Principal, folder: &str| {
            let mut found = search_within(&e, who, query, folder, mode, 20);
            found.sort_unstable();
            found
        };
        assert_eq!(sorted(&guest, ""), ["Clients/Leroux/c.md", "Clients/Martin/a.md"], "{mode:?}");
        assert_eq!(sorted(&guest, "Clients/Martin"), ["Clients/Martin/a.md"], "{mode:?}");
        assert_eq!(sorted(&capped, "Clients"), ["Clients/Martin/Private/b.md", "Clients/Martin/a.md"]);
        assert_eq!(sorted(&capped, "Clients/Martin/Private"), ["Clients/Martin/Private/b.md"], "{mode:?}");

        // A folder that exists and is hidden answers exactly like one that
        // does not exist, and like one that holds no match.
        for (who, hidden) in
            [(&guest, "Clients/Martin/Private"), (&guest, "Finance"), (&capped, "Clients/Leroux")]
        {
            let answer = |folder: &str| {
                let options = SearchOptions { mode: Some(mode), folder, ..SearchOptions::default() };
                serde_json::to_value(e.svc.search_within(who, &e.brain.id, query, &options).unwrap()).unwrap()
            };
            assert_eq!(answer(hidden), answer("Nowhere"), "{mode:?} {hidden}");
            assert_eq!(answer(hidden)["hits"], serde_json::json!([]), "{mode:?} {hidden}");
        }
    }
    // No right on the brain: "not found", with or without a folder.
    let stranger = user(&e.svc, "stranger", Role::Member);
    let options = SearchOptions { folder: "Clients", ..SearchOptions::default() };
    assert_eq!(
        e.svc.search_within(&stranger, &e.brain.id, query, &options).unwrap_err().kind,
        ErrorKind::NotFound
    );
}

/// The index gained its folders with this version. One written before is
/// recreated empty when opened (see the tests of `memex-search`) and fed
/// again at the next request, folders included.
#[test]
fn an_index_recreated_empty_is_fed_again_with_its_folders() {
    let e = env();
    put(&e, "Clients/Martin/a.md", "# A\n\nzebra migration report");
    put(&e, "Clients/Leroux/b.md", "# B\n\nzebra migration report");
    let Env { dir, svc, brain, .. } = e;
    drop(svc);
    let index_dir = dir.path().join("index").join(&brain.id);
    std::fs::write(index_dir.join("meta.json"), b"{ from another version").unwrap();

    let svc = Service::open(dir.path()).unwrap();
    let admin = user(&svc, "second", Role::Admin);
    let options = SearchOptions { folder: "Clients/Martin", ..SearchOptions::default() };
    let found = svc.search_within(&admin, &brain.id, "zebra", &options).unwrap();
    assert_eq!(found.hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), ["Clients/Martin/a.md"]);
    assert!(!memex_search::needs_rebuild(&index_dir));
}
