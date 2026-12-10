use super::*;
use std::sync::Arc;
use tempfile::TempDir;

fn all(_: &str) -> bool {
    true
}

fn new_index() -> (TempDir, SearchIndex) {
    let dir = TempDir::new().unwrap();
    let index = SearchIndex::open(dir.path()).unwrap();
    (dir, index)
}

fn paths(index: &SearchIndex, query: &str) -> Vec<String> {
    index.search(query, 50, &all).unwrap().into_iter().map(|h| h.path).collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

#[test]
fn index_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SearchIndex>();
}

#[test]
fn upsert_replace_remove_clear() {
    let (_dir, index) = new_index();
    assert!(index.is_empty());
    assert_eq!(index.len(), 0);

    index.upsert("a.md", "# Alpha\n\nLe pain est bon.").unwrap();
    index.upsert("b.md", "# Beta\n\nLe croissant aussi.").unwrap();
    assert_eq!(index.len(), 2);
    assert!(!index.is_empty());
    assert_eq!(paths(&index, "pain"), ["a.md"]);

    // Replace: the old content is gone, the count is unchanged.
    index.upsert("a.md", "# Alpha\n\nLa brioche maintenant.").unwrap();
    assert_eq!(index.len(), 2);
    assert!(paths(&index, "pain").is_empty());
    assert_eq!(paths(&index, "brioche"), ["a.md"]);

    index.remove("a.md").unwrap();
    assert_eq!(index.len(), 1);
    assert!(paths(&index, "brioche").is_empty());
    index.remove("missing.md").unwrap();
    assert_eq!(index.len(), 1);

    index.clear().unwrap();
    assert!(index.is_empty());
    assert!(paths(&index, "croissant").is_empty());

    // Still usable after a clear.
    index.upsert("c.md", "croissant").unwrap();
    assert_eq!(paths(&index, "croissant"), ["c.md"]);
}

#[test]
fn remove_is_exact_on_path() {
    let (_dir, index) = new_index();
    index.upsert("Notes/a.md", "mot").unwrap();
    index.upsert("notes/a.md", "mot").unwrap();
    index.upsert("Notes/a.md.bak", "mot").unwrap();
    index.remove("Notes/a.md").unwrap();
    assert_eq!(sorted(paths(&index, "mot")), ["Notes/a.md.bak", "notes/a.md"]);
}

#[test]
fn upsert_many_single_commit_and_duplicates() {
    let (_dir, index) = new_index();
    index.upsert("old.md", "ancien contenu").unwrap();
    let docs = vec![
        ("one.md".to_string(), "premier document".to_string()),
        ("two.md".to_string(), "second document".to_string()),
        ("old.md".to_string(), "nouveau contenu".to_string()),
        ("one.md".to_string(), "premier remplace".to_string()),
    ];
    index.upsert_many(&docs).unwrap();
    assert_eq!(index.len(), 3);
    assert_eq!(paths(&index, "remplace"), ["one.md"]);
    assert_eq!(paths(&index, "document"), ["two.md"]);
    assert!(paths(&index, "ancien").is_empty());
    index.upsert_many(&[]).unwrap();
    assert_eq!(index.len(), 3);
}

#[test]
fn hit_fields_are_filled() {
    let (_dir, index) = new_index();
    index.upsert("Clients/brief.md", "# Brief du client\n\nRefonte du site vitrine.").unwrap();
    index.upsert("Clients/sans-titre.md", "Refonte sans heading.").unwrap();
    let hits = index.search("refonte", 10, &all).unwrap();
    assert_eq!(hits.len(), 2);
    let brief = hits.iter().find(|h| h.path == "Clients/brief.md").unwrap();
    assert_eq!(brief.title, "Brief du client");
    assert!(brief.snippet.contains("<mark>Refonte</mark> du site"), "{}", brief.snippet);
    assert!(brief.score > 0.0);
    let other = hits.iter().find(|h| h.path == "Clients/sans-titre.md").unwrap();
    assert_eq!(other.title, "sans-titre");
    // `Hit` must be Debug + Clone + Serialize.
    fn assert_traits<T: serde::Serialize + Clone + std::fmt::Debug>(_: &T) {}
    assert_traits(brief);
}

#[test]
fn accent_folding_and_case() {
    let (_dir, index) = new_index();
    index.upsert("cv.md", "Mon Résumé professionnel, pour l'ÉLÈVE Zoë à Besançon.").unwrap();
    for q in ["resume", "RESUME", "résumé", "Résume", "eleve", "élève", "zoe", "besancon", "BESANÇON"] {
        assert_eq!(paths(&index, q), ["cv.md"], "query {q:?}");
    }
    let hits = index.search("eleve", 5, &all).unwrap();
    assert!(hits[0].snippet.contains("<mark>ÉLÈVE</mark>"), "{}", hits[0].snippet);
    // No stemming: a different word form is not a match (beyond prefixing).
    assert!(paths(&index, "professionnelle").is_empty());
}

#[test]
fn no_stop_words() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "the le la de and or not").unwrap();
    for q in ["the", "le", "de", "and", "or", "not"] {
        assert_eq!(paths(&index, q), ["a.md"], "query {q:?}");
    }
}

#[test]
fn last_word_is_a_prefix() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "La boulangerie Martin ouvre tôt.").unwrap();
    index.upsert("b.md", "Le boulevard est fermé.").unwrap();
    index.upsert("c.md", "Rien à voir.").unwrap();
    assert_eq!(sorted(paths(&index, "boul")), ["a.md", "b.md"]);
    assert_eq!(paths(&index, "boulang"), ["a.md"]);
    assert_eq!(paths(&index, "martin boul"), ["a.md"]);
    assert_eq!(paths(&index, "ferm"), ["b.md"]);
    // Only the LAST word is a prefix.
    assert!(paths(&index, "boul martin").is_empty());
    assert_eq!(paths(&index, "boulangerie mart"), ["a.md"]);
    // A full word ranks above a mere prefix match.
    index.upsert("d.md", "Un boul tout court.").unwrap();
    assert_eq!(paths(&index, "boul")[0], "d.md");
}

#[test]
fn multiple_words_use_and_semantics() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "pain croissant").unwrap();
    index.upsert("b.md", "pain brioche").unwrap();
    index.upsert("c.md", "# Croissant\n\nbrioche").unwrap();
    assert_eq!(sorted(paths(&index, "pain")), ["a.md", "b.md"]);
    assert_eq!(paths(&index, "pain croissant"), ["a.md"]);
    assert_eq!(paths(&index, "croissant pain"), ["a.md"]);
    // Words may match in different fields (title + body).
    assert_eq!(paths(&index, "croissant brioche"), ["c.md"]);
    assert!(paths(&index, "pain croissant brioche").is_empty());
}

#[test]
fn title_matches_rank_above_body_matches() {
    let (_dir, index) = new_index();
    index.upsert("body.md", "# Divers\n\nfacture facture facture facture facture facture").unwrap();
    index.upsert("title.md", "# Facture mars\n\nMontant dû en fin de mois.").unwrap();
    index.upsert("noise.md", "# Autre\n\nrien").unwrap();
    assert_eq!(paths(&index, "facture"), ["title.md", "body.md"]);
    assert_eq!(paths(&index, "fact"), ["title.md", "body.md"]);
    assert_eq!(paths(&index, "facture "), ["title.md", "body.md"]);
    let hits = index.search("facture", 10, &all).unwrap();
    assert!(hits[0].score > hits[1].score);
}

#[test]
fn file_name_path_and_tags_are_searchable() {
    let (_dir, index) = new_index();
    index
        .upsert("Clients/Boulangerie Martin/brief.md", "# Document\n\nContenu #urgent #projet/site-v2")
        .unwrap();
    index.upsert("x.md", "---\ntags: [compta, Élevage]\n---\nvide").unwrap();
    let target = ["Clients/Boulangerie Martin/brief.md"];
    assert_eq!(paths(&index, "brief"), target);
    assert_eq!(paths(&index, "brief.md"), target);
    assert_eq!(paths(&index, "boulangerie martin"), target);
    assert_eq!(paths(&index, "clients"), target);
    assert_eq!(paths(&index, "urgent"), target);
    assert_eq!(paths(&index, "#urgent"), target);
    assert_eq!(paths(&index, "#projet/site-v2"), target);
    assert_eq!(paths(&index, "compta"), ["x.md"]);
    assert_eq!(paths(&index, "elevage"), ["x.md"]);
}

#[test]
fn empty_and_blank_queries_return_nothing() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "contenu").unwrap();
    for q in ["", " ", "\t\n", "   \u{a0} "] {
        assert!(index.search(q, 10, &all).unwrap().is_empty(), "query {q:?}");
    }
    assert!(index.search("contenu", 0, &all).unwrap().is_empty());
}

#[test]
fn garbage_queries_never_error() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "# Foo\n\nfoo bar AND OR baz").unwrap();
    let long = "x".repeat(5000);
    let many = "mot ".repeat(500);
    let queries = [
        "\"((",
        "AND OR",
        "foo:bar",
        "*",
        "\"",
        "\"\"",
        "\"\"\"",
        "(",
        ")",
        "foo AND",
        "OR foo",
        "foo~2",
        "foo^3",
        "+foo -bar",
        "title:",
        ":",
        "\\",
        "[a TO b]",
        "{a TO b}",
        "foo*",
        "*foo",
        "?",
        "a/b\\c",
        "\"foo",
        "foo\"",
        "\"foo\" \"",
        "<script>",
        "é\u{301}\u{0}",
        "🙂 foo",
        "NOT",
        "-",
        "&&",
        "||",
        "!",
        "foo.*",
        ".*",
        "\"foo bar",
        "(foo OR bar) AND baz^2~",
        long.as_str(),
        many.as_str(),
    ];
    for q in queries {
        let result = index.search(q, 10, &all);
        assert!(result.is_ok(), "query {q:?} failed: {result:?}");
    }
    // Operators are plain words; punctuation is a separator.
    assert_eq!(paths(&index, "AND OR"), ["a.md"]);
    assert_eq!(paths(&index, "foo:bar"), ["a.md"]);
    assert_eq!(paths(&index, "\"(( foo"), ["a.md"]);
    assert_eq!(paths(&index, "(foo OR bar) AND baz"), ["a.md"]);
    assert!(paths(&index, "*").is_empty());
    assert!(paths(&index, "foo AND missing").is_empty());
}

#[test]
fn quoted_phrases() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "le pain au chocolat du matin").unwrap();
    index.upsert("b.md", "du chocolat, puis du pain").unwrap();
    assert_eq!(sorted(paths(&index, "pain chocolat")), ["a.md", "b.md"]);
    assert_eq!(paths(&index, "\"pain au chocolat\""), ["a.md"]);
    assert_eq!(paths(&index, "\"chocolat puis\""), ["b.md"]);
    assert!(paths(&index, "\"chocolat pain\"").is_empty());
    // Phrase + trailing prefix word.
    assert_eq!(paths(&index, "\"pain au chocolat\" mat"), ["a.md"]);
    assert!(paths(&index, "\"pain au chocolat\" puis").is_empty());
    // A quoted single word is an exact word, not a prefix.
    assert!(paths(&index, "\"choco\"").is_empty());
    assert_eq!(sorted(paths(&index, "choco")), ["a.md", "b.md"]);
    // Unbalanced quote: falls back to plain words (last one a prefix).
    assert_eq!(sorted(paths(&index, "\"pain choco")), ["a.md", "b.md"]);
    let hits = index.search("\"pain au chocolat\"", 5, &all).unwrap();
    assert!(
        hits[0].snippet.contains("<mark>pain</mark> <mark>au</mark> <mark>chocolat</mark>"),
        "{}",
        hits[0].snippet
    );
}

#[test]
fn parse_query_clauses() {
    use Clause::*;
    let w = |s: &str| Word(s.to_string());
    assert_eq!(parse_query("Été chaud"), [w("ete"), Prefix("chaud".into())]);
    assert_eq!(
        parse_query("\"Pain au Lait\" x"),
        [Phrase(vec!["pain".into(), "au".into(), "lait".into()]), Prefix("x".into())]
    );
    assert_eq!(parse_query("a \"b\""), [w("a"), w("b")]);
    assert_eq!(parse_query("a \"b"), [w("a"), Prefix("b".into())]);
    assert!(parse_query(" \"\" * ").is_empty());
    assert_eq!(parse_query(&"w ".repeat(100)).len(), MAX_CLAUSES);
}

#[test]
fn allow_filter_still_returns_limit_hits() {
    let (_dir, index) = new_index();
    let mut docs = Vec::new();
    for i in 0..400 {
        // Private documents are more relevant, so they fill the first pages.
        docs.push((format!("private/{i:03}.md"), "secret secret secret secret".to_string()));
    }
    for i in 0..30 {
        docs.push((format!("public/{i:03}.md"), format!("un secret partagé numéro {i} parmi d'autres mots")));
    }
    index.upsert_many(&docs).unwrap();
    assert_eq!(index.len(), 430);

    let allow = |p: &str| p.starts_with("public/");
    let hits = index.search("secret", 10, &allow).unwrap();
    assert_eq!(hits.len(), 10);
    assert!(hits.iter().all(|h| h.path.starts_with("public/")));
    let unique: std::collections::HashSet<_> = hits.iter().map(|h| &h.path).collect();
    assert_eq!(unique.len(), 10, "no duplicate across pages");
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score), "sorted by score");

    // Exhaustion: fewer allowed documents than the limit.
    assert_eq!(index.search("secret", 100, &allow).unwrap().len(), 30);
    assert_eq!(index.search("secret", 1, &allow).unwrap().len(), 1);
    assert!(index.search("secret", 10, &|_| false).unwrap().is_empty());
    assert_eq!(index.search("secret", 1000, &all).unwrap().len(), 430);
    assert_eq!(index.search("secret", usize::MAX, &all).unwrap().len(), 430);

    // The filter is only ever called with indexed paths.
    let only = |p: &str| p == "private/399.md";
    let hits = index.search("secret", 5, &only).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "private/399.md");
}

#[test]
fn snippet_escapes_html() {
    let (_dir, index) = new_index();
    index
        .upsert(
            "xss.md",
            "Avant <script>alert('x')</script> & \"quote\" danger <img src=x onerror=alert(1)> fin",
        )
        .unwrap();
    for q in ["danger", "script", "alert", "zzz xss", "<script>"] {
        let hits = index.search(q, 5, &all).unwrap();
        let hits = if hits.is_empty() { index.search("xss", 5, &all).unwrap() } else { hits };
        let snippet = &hits[0].snippet;
        let stripped = snippet.replace("<mark>", "").replace("</mark>", "");
        assert!(!stripped.contains('<') && !stripped.contains('>'), "{q:?}: {snippet}");
        assert!(!stripped.contains('"') && !stripped.contains('\''), "{q:?}: {snippet}");
        assert!(snippet.contains("&lt;"), "{q:?}: {snippet}");
    }
    let hits = index.search("script", 5, &all).unwrap();
    assert!(hits[0].snippet.contains("&lt;<mark>script</mark>&gt;alert(&#39;x&#39;)&lt;/<mark>script</mark>&gt; &amp; &quot;quote&quot;"), "{}", hits[0].snippet);
}

#[test]
fn snippet_surrounds_first_match_and_is_short() {
    let (_dir, index) = new_index();
    let filler = "lorem ipsum dolor sit amet ".repeat(40);
    let content = format!("# Titre\n\n{filler}\nIci la boulangerie   Martin\nest citée. {filler}");
    index.upsert("long.md", &content).unwrap();
    let hits = index.search("boulang", 5, &all).unwrap();
    let snippet = &hits[0].snippet;
    assert!(snippet.contains("Ici la <mark>boulangerie</mark> Martin est citée."), "{snippet}");
    assert!(snippet.starts_with('…') && snippet.ends_with('…'), "{snippet}");
    let plain = snippet.replace("<mark>", "").replace("</mark>", "");
    let len = plain.chars().count();
    assert!((60..=SNIPPET_CHARS + 2).contains(&len), "length {len}: {snippet}");
    assert!(!plain.contains('\n') && !plain.contains("  "));
}

#[test]
fn snippet_without_body_match_is_the_beginning() {
    let (_dir, index) = new_index();
    index
        .upsert(
            "Factures/mars.md",
            "---\ntitle: caché\ntags: [compta]\n---\n# Facture\n\nPremière ligne du corps.\nSuite.",
        )
        .unwrap();
    // Matches only the path or a front matter tag.
    for q in ["mars", "compta"] {
        let hits = index.search(q, 5, &all).unwrap();
        assert_eq!(hits.len(), 1, "{q}");
        assert!(hits[0].snippet.starts_with("Première ligne du corps. Suite."), "{q}: {}", hits[0].snippet);
    }
    // Front matter is searchable but never shown.
    let hits = index.search("cache", 5, &all).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].snippet.contains("title") && !hits[0].snippet.contains("---"), "{}", hits[0].snippet);

    index.upsert("empty.md", "").unwrap();
    index.upsert("only-title.md", "# Seul").unwrap();
    assert_eq!(index.search("empty", 5, &all).unwrap()[0].snippet, "");
    assert_eq!(index.search("only", 5, &all).unwrap()[0].snippet, "# Seul");
}

#[test]
fn make_snippet_edge_cases() {
    let m = Matcher::new(&parse_query("élève"));
    assert_eq!(make_snippet("", &m), "");
    assert_eq!(make_snippet("---\na: b\n---\n", &m), "");
    assert_eq!(make_snippet("l'ÉLÈVE", &m), "l&#39;<mark>ÉLÈVE</mark>");
    // Multi-byte text around the cut points must not panic.
    let text = "é".repeat(500) + " élèves " + &"ü€🙂".repeat(300);
    let snippet = make_snippet(&text, &m);
    assert!(snippet.contains("<mark>élèves</mark>"), "{snippet}");
    let unbroken = "🙂".repeat(1000);
    assert_eq!(make_snippet(&unbroken, &m).chars().count(), SNIPPET_CHARS + 1);
}

#[test]
fn reopen_persists_documents() {
    let dir = TempDir::new().unwrap();
    {
        let index = SearchIndex::open(dir.path()).unwrap();
        index.upsert("a.md", "# Persistant\n\ncontenu durable").unwrap();
        index.upsert("b.md", "autre").unwrap();
    }
    let index = SearchIndex::open(dir.path()).unwrap();
    assert_eq!(index.len(), 2);
    let hits = index.search("durable", 5, &all).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Persistant");
    index.upsert("c.md", "encore").unwrap();
    drop(index);
    assert_eq!(SearchIndex::open(dir.path()).unwrap().len(), 3);
}

#[test]
fn open_creates_missing_directories() {
    let dir = TempDir::new().unwrap();
    let nested = dir.path().join("brains/42/index");
    let index = SearchIndex::open(&nested).unwrap();
    index.upsert("a.md", "x").unwrap();
    assert_eq!(index.len(), 1);
}

#[test]
fn outdated_schema_is_wiped_and_recreated() {
    let dir = TempDir::new().unwrap();
    {
        let mut builder = Schema::builder();
        let old = builder.add_text_field("legacy", tantivy::schema::TEXT | STORED);
        let legacy = Index::create_in_dir(dir.path(), builder.build()).unwrap();
        let mut writer: IndexWriter = legacy.writer(20_000_000).unwrap();
        let mut doc = TantivyDocument::default();
        doc.add_text(old, "old document");
        writer.add_document(doc).unwrap();
        writer.commit().unwrap();
    }
    let index = SearchIndex::open(dir.path()).unwrap();
    assert!(index.is_empty());
    index.upsert("a.md", "nouveau").unwrap();
    assert_eq!(paths(&index, "nouveau"), ["a.md"]);
    drop(index);
    assert_eq!(SearchIndex::open(dir.path()).unwrap().len(), 1);
}

#[test]
fn corrupted_index_is_wiped_and_recreated() {
    let dir = TempDir::new().unwrap();
    {
        let index = SearchIndex::open(dir.path()).unwrap();
        index.upsert("a.md", "contenu").unwrap();
    }
    std::fs::write(dir.path().join("meta.json"), b"{ not json at all").unwrap();
    std::fs::create_dir(dir.path().join("stray-dir")).unwrap();
    let index = SearchIndex::open(dir.path()).unwrap();
    assert!(index.is_empty());
    index.upsert("b.md", "contenu").unwrap();
    assert_eq!(paths(&index, "contenu"), ["b.md"]);
    assert!(!dir.path().join("stray-dir").exists());
}

#[test]
fn second_writer_on_same_dir_fails_without_wiping() {
    let dir = TempDir::new().unwrap();
    let first = SearchIndex::open(dir.path()).unwrap();
    first.upsert("a.md", "contenu").unwrap();
    // Opening takes no lock: only a write needs the writer, and there is
    // one per directory. The second index reads, and its writes fail.
    let second = SearchIndex::open(dir.path()).unwrap();
    assert_eq!(paths(&second, "contenu"), ["a.md"]);
    assert!(second.upsert("x.md", "contenu").is_err());
    assert!(second.clear().is_err());
    assert!(!second.has_writer());
    // The live index is untouched.
    assert_eq!(first.len(), 1);
    first.upsert("b.md", "contenu").unwrap();
    assert_eq!(paths(&first, "contenu").len(), 2);
}

/// Number of threads of this process.
#[cfg(target_os = "linux")]
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[test]
fn the_writer_is_made_by_the_first_write_and_given_back_when_idle() {
    let dir = TempDir::new().unwrap();
    let index = SearchIndex::open(dir.path()).unwrap();
    // Opening and searching need no writer.
    assert!(!index.has_writer());
    assert!(paths(&index, "contenu").is_empty());
    assert!(index.is_empty());
    assert!(!index.has_writer());

    index.upsert("a.md", "contenu").unwrap();
    assert!(index.has_writer());
    // Not idle for long enough: kept.
    assert!(!index.release_idle_writer(Duration::from_secs(3600)));
    assert!(index.has_writer());

    assert!(index.release_idle_writer(Duration::ZERO));
    assert!(!index.has_writer());
    assert!(!index.release_idle_writer(Duration::ZERO));
    // Searches go on, and the lock of the directory is free again.
    assert_eq!(paths(&index, "contenu"), ["a.md"]);
    let other = SearchIndex::open(dir.path()).unwrap();
    other.upsert("b.md", "contenu").unwrap();
    assert!(other.release_idle_writer(Duration::ZERO));

    // The next write makes a new writer and loses nothing.
    index.upsert("c.md", "contenu").unwrap();
    assert!(index.has_writer());
    assert_eq!(sorted(paths(&index, "contenu")), ["a.md", "b.md", "c.md"]);
    index.remove("a.md").unwrap();
    drop(index);
    let reopened = SearchIndex::open(dir.path()).unwrap();
    assert_eq!(sorted(paths(&reopened, "contenu")), ["b.md", "c.md"]);
}

/// The threads of a writer end with it. Other tests of this binary start
/// and stop threads of their own, so the count is taken on many indexes
/// at once and compared with a wide margin.
#[cfg(target_os = "linux")]
#[test]
fn a_released_writer_gives_its_threads_back() {
    const INDEXES: usize = 40;
    let dirs: Vec<TempDir> = (0..INDEXES).map(|_| TempDir::new().unwrap()).collect();
    let indexes: Vec<SearchIndex> = dirs.iter().map(|d| SearchIndex::open(d.path()).unwrap()).collect();
    let idle = threads();
    for index in &indexes {
        index.upsert("a.md", "contenu").unwrap();
    }
    let writing = threads();
    assert!(writing >= idle + INDEXES, "{idle} threads before writing, {writing} with {INDEXES} writers");
    for index in &indexes {
        assert!(index.release_idle_writer(Duration::ZERO));
    }
    // Threads are joined by the drop, but the kernel may list one a
    // moment longer.
    let mut after = threads();
    for _ in 0..100 {
        if after + INDEXES <= writing {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        after = threads();
    }
    assert!(after + INDEXES <= writing, "{writing} threads with writers, {after} after releasing them");
    for index in &indexes {
        assert_eq!(paths(index, "contenu"), ["a.md"]);
    }
}

#[test]
fn huge_input_is_capped() {
    let (_dir, index) = new_index();
    let mut content = String::from("# Gros fichier\n\ndebutmot ");
    while content.len() < MAX_BODY_BYTES - 1 {
        content.push_str("été ");
    }
    // Force the cap to land inside a multi-byte character.
    content.push_str("ééééé finmot ");
    content.push_str(&"reste ".repeat(100_000));
    index.upsert("big.md", &content).unwrap();
    assert_eq!(paths(&index, "debutmot"), ["big.md"]);
    assert!(paths(&index, "finmot").is_empty());
    assert!(paths(&index, "reste").is_empty());
    let hits = index.search("gros", 1, &all).unwrap();
    assert!(hits[0].snippet.chars().count() < 200);

    // Tokens that are absurdly long are skipped, not fatal.
    index.upsert("blob.md", &format!("{} suite", "a".repeat(100_000))).unwrap();
    assert_eq!(paths(&index, "suite"), ["blob.md"]);
}

#[test]
fn concurrent_upserts_and_searches() {
    let (_dir, index) = new_index();
    let index = Arc::new(index);
    index.upsert("seed.md", "commun graine").unwrap();
    const WRITERS: usize = 4;
    const PER_WRITER: usize = 12;

    std::thread::scope(|scope| {
        for w in 0..WRITERS {
            let index = Arc::clone(&index);
            scope.spawn(move || {
                for i in 0..PER_WRITER {
                    let path = format!("w{w}/doc{i}.md");
                    index.upsert(&path, &format!("# Doc {w} {i}\n\ncommun auteur{w} numero{i}")).unwrap();
                    // Read-your-writes: visible right after the call returns.
                    let hits = index.search(&format!("auteur{w} \"numero{i}\""), 5, &all).unwrap();
                    assert!(hits.iter().any(|h| h.path == path), "{path} not visible");
                    if i % 4 == 3 {
                        index.remove(&format!("w{w}/doc{}.md", i - 1)).unwrap();
                    }
                }
            });
        }
        for _ in 0..4 {
            let index = Arc::clone(&index);
            scope.spawn(move || {
                for _ in 0..150 {
                    let hits = index.search("commun", 100, &|p| !p.starts_with("w0/")).unwrap();
                    assert!(hits.iter().any(|h| h.path == "seed.md"));
                    assert!(hits.iter().all(|h| !h.path.starts_with("w0/")));
                    assert!(!index.is_empty());
                }
            });
        }
    });

    let removed_per_writer = PER_WRITER / 4;
    assert_eq!(index.len(), 1 + WRITERS * (PER_WRITER - removed_per_writer));
    assert_eq!(paths(&index, "commun").len(), index.len());
}

#[test]
fn ranked_search_matches_search_and_titles_are_readable() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "# Alpha\n\nLe pain est bon, le pain est chaud.").unwrap();
    index.upsert("b.md", "# Beta\n\nDu pain.").unwrap();
    index.upsert("hidden/c.md", "# Pain\n\nPain pain pain.").unwrap();
    let allow = |path: &str| !path.starts_with("hidden/");
    let full: Vec<String> = index.search("pain", 10, &allow).unwrap().into_iter().map(|h| h.path).collect();
    let ranked = index.search_ranked("pain", 10, &allow).unwrap();
    assert_eq!(ranked.iter().map(|h| h.path.clone()).collect::<Vec<_>>(), full);
    assert!(ranked.iter().all(|h| !h.path.starts_with("hidden/")));
    assert!(ranked.windows(2).all(|w| w[0].score >= w[1].score));
    assert_eq!(index.title("a.md").unwrap().as_deref(), Some("Alpha"));
    assert_eq!(index.title("missing.md").unwrap(), None);
}

#[test]
fn query_terms_are_found_in_a_text() {
    let terms = QueryTerms::new("Café budg");
    let scan = terms.scan("Intro. The cafe was closed; budgets and Budget, cafe again.");
    assert_eq!(scan, TermScan { distinct: 2, total: 4, first: Some(11) });
    assert_eq!(terms.scan("nothing here"), TermScan::default());
    assert_eq!(QueryTerms::new("").scan("anything"), TermScan::default());
}

fn index_key() -> StreamKey {
    memex_crypt::BrainKey::generate().derive().index_key()
}

/// The names and sizes of the files in `dir`, to tell whether anything moved.
fn listing(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| !e.file_name().to_string_lossy().contains("lock"))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
        .collect();
    out.sort();
    out
}

#[test]
fn an_encrypted_index_holds_nothing_readable_and_asks_to_be_fed() {
    let dir = TempDir::new().unwrap();
    let key = index_key();
    let index = SearchIndex::open_encrypted(dir.path(), key.clone()).unwrap();
    assert!(needs_rebuild(dir.path()), "created empty");
    index
        .upsert_many(&[("Clients/zanzibar.md".to_string(), "# Zanzibar\n\nle contrat secret".to_string())])
        .unwrap();
    mark_rebuilt(dir.path()).unwrap();
    assert_eq!(paths(&index, "contrat"), ["Clients/zanzibar.md"]);
    drop(index);
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        for marker in [&b"zanzibar"[..], b"Zanzibar", b"contrat", b"Clients", b"path_text"] {
            assert!(!bytes.windows(marker.len()).any(|w| w == marker));
        }
    }
    let index = SearchIndex::open_encrypted(dir.path(), key).unwrap();
    assert!(!needs_rebuild(dir.path()));
    assert_eq!(paths(&index, "zanzibar"), ["Clients/zanzibar.md"]);
}

#[test]
fn a_wrong_key_is_refused_and_wipes_nothing() {
    let dir = TempDir::new().unwrap();
    let key = index_key();
    {
        let index = SearchIndex::open_encrypted(dir.path(), key.clone()).unwrap();
        index.upsert("a.md", "contenu").unwrap();
        mark_rebuilt(dir.path()).unwrap();
    }
    let before = listing(dir.path());
    for _ in 0..2 {
        let err = SearchIndex::open_encrypted(dir.path(), index_key()).err().unwrap();
        assert_eq!(err.code, "error-decrypt");
    }
    // The plain opener would wipe it: it must not be what an encrypted
    // brain goes through. The encrypted one left everything in place.
    assert_eq!(listing(dir.path()), before);
    assert!(!needs_rebuild(dir.path()));
    // A directory that lost its key check is not judged either.
    let moved = dir.path().join("memex.key.away");
    std::fs::rename(dir.path().join("memex.key"), &moved).unwrap();
    assert!(SearchIndex::open_encrypted(dir.path(), key.clone()).is_err());
    std::fs::rename(&moved, dir.path().join("memex.key")).unwrap();
    assert_eq!(listing(dir.path()), before);
    assert_eq!(SearchIndex::open_encrypted(dir.path(), key).unwrap().len(), 1);
}

#[test]
fn a_damaged_encrypted_index_is_recreated_only_with_its_key() {
    let dir = TempDir::new().unwrap();
    let key = index_key();
    {
        let index = SearchIndex::open_encrypted(dir.path(), key.clone()).unwrap();
        index.upsert("a.md", "contenu").unwrap();
        mark_rebuilt(dir.path()).unwrap();
    }
    std::fs::write(dir.path().join("meta.json"), b"damaged").unwrap();
    let damaged = listing(dir.path());
    assert!(SearchIndex::open_encrypted(dir.path(), index_key()).is_err());
    assert_eq!(listing(dir.path()), damaged, "another key changes nothing");
    let index = SearchIndex::open_encrypted(dir.path(), key.clone()).unwrap();
    assert!(index.is_empty());
    assert!(needs_rebuild(dir.path()), "the caller is told to feed it again");
    index.upsert("b.md", "contenu").unwrap();
    drop(index);
    assert_eq!(SearchIndex::open_encrypted(dir.path(), key).unwrap().len(), 1);
}

fn paths_in(index: &SearchIndex, scope: Scope, query: &str) -> Vec<String> {
    sorted(index.search_in(scope, query, 50, &all).unwrap().into_iter().map(|h| h.path).collect())
}

#[test]
fn archived_notes_are_found_only_when_asked_for() {
    let (_dir, index) = new_index();
    index.upsert("live.md", "# Live\nzanzibar plan").unwrap();
    index.upsert("old.md", "---\narchived: true\n---\n# Old\nzanzibar plan").unwrap();
    index.upsert("replaced.md", "---\nsuperseded_by: \"[[live]]\"\n---\nzanzibar draft").unwrap();
    // Front matter means nothing in a file that is not a note.
    index.upsert("data.txt", "---\narchived: true\n---\nzanzibar numbers").unwrap();
    assert_eq!(sorted(paths(&index, "zanzibar")), ["data.txt", "live.md"]);
    assert_eq!(paths_in(&index, Scope::All, "zanzibar"), ["data.txt", "live.md", "old.md", "replaced.md"]);
    assert_eq!(sorted(index.archived_paths().unwrap()), ["old.md", "replaced.md"]);
    // Restored: back in the default scope, and no longer listed.
    index.upsert("old.md", "# Old\nzanzibar plan").unwrap();
    assert_eq!(sorted(paths(&index, "zanzibar")), ["data.txt", "live.md", "old.md"]);
    assert_eq!(index.archived_paths().unwrap(), ["replaced.md"]);
    index.remove("replaced.md").unwrap();
    assert!(index.archived_paths().unwrap().is_empty());
}

#[test]
fn pinned_notes_are_listed_and_searched_like_any_other() {
    let (_dir, index) = new_index();
    index.upsert("plain.md", "# Plain\nzanzibar plan").unwrap();
    index.upsert("kept.md", "---\npinned: true\n---\n# Kept\nzanzibar plan").unwrap();
    // A pinned note with an archived passage is two documents, listed once.
    let passage = format!(
        "---\npinned: true\n---\nzanzibar now\n{}\nbefore\n{}\n",
        memex_archive::START_MARKER,
        memex_archive::END_MARKER
    );
    index.upsert("partly.md", &passage).unwrap();
    index.upsert("data.txt", "---\npinned: true\n---\nzanzibar numbers").unwrap();
    assert_eq!(sorted(index.pinned_paths().unwrap()), ["kept.md", "partly.md"]);
    assert!(index.archived_paths().unwrap().is_empty());
    assert_eq!(sorted(paths(&index, "zanzibar")), ["data.txt", "kept.md", "partly.md", "plain.md"]);
    // The pin weighs nothing in the ranking.
    let score = || {
        let hits = index.search("zanzibar plan", 10, &all).unwrap();
        hits.into_iter().find(|h| h.path == "kept.md").unwrap().score
    };
    let pinned = score();
    index.upsert("kept.md", "---\npinned: false\n---\n# Kept\nzanzibar plan").unwrap();
    assert_eq!(score(), pinned);
    assert_eq!(index.pinned_paths().unwrap(), ["partly.md"]);
}

#[test]
fn archived_passages_neither_match_nor_show_unless_asked_for() {
    let (_dir, index) = new_index();
    let note = format!(
        "# Trip\ncurrent budget is 900\n{}\nformer budget was zanzibar 400\n{}\nend\n",
        memex_archive::START_MARKER,
        memex_archive::END_MARKER
    );
    index.upsert("trip.md", &note).unwrap();
    assert!(paths(&index, "zanzibar").is_empty());
    assert_eq!(paths_in(&index, Scope::All, "zanzibar"), ["trip.md"]);
    // The visible text still matches, once, with an excerpt cut from it.
    let live = index.search("budget", 10, &all).unwrap();
    assert_eq!(live.len(), 1);
    assert!(live[0].snippet.contains("900") && !live[0].snippet.contains("400"), "{}", live[0].snippet);
    let everything = index.search_in(Scope::All, "budget", 10, &all).unwrap();
    assert_eq!(everything.len(), 1);
    assert_eq!(index.title("trip.md").unwrap().as_deref(), Some("Trip"));
    // Replacing and removing the note leaves no document behind.
    index.upsert("trip.md", "# Trip\nnothing archived").unwrap();
    assert_eq!(index.len(), 1);
    assert!(paths_in(&index, Scope::All, "zanzibar").is_empty());
    index.upsert("trip.md", &note).unwrap();
    index.remove("trip.md").unwrap();
    assert!(index.is_empty());
}

#[test]
fn the_scope_does_not_change_the_scores() {
    let (_dir, index) = new_index();
    index.upsert("a.md", "alpha beta").unwrap();
    index.upsert("b.md", "alpha alpha gamma").unwrap();
    let live = index.search_ranked("alpha", 10, &all).unwrap();
    let everything = index.search_ranked_in(Scope::All, "alpha", 10, &all).unwrap();
    assert_eq!(live, everything);
    assert!(live.iter().all(|hit| hit.score > 0.0));
}

#[test]
fn an_index_recreated_empty_asks_to_be_fed() {
    let dir = TempDir::new().unwrap();
    {
        let index = SearchIndex::open(dir.path()).unwrap();
        index.upsert("a.md", "contenu").unwrap();
    }
    // A new index, and one that opens, ask for nothing.
    assert!(!needs_rebuild(dir.path()));
    std::fs::write(dir.path().join("meta.json"), b"{ not json at all").unwrap();
    let index = SearchIndex::open(dir.path()).unwrap();
    assert!(index.is_empty());
    assert!(needs_rebuild(dir.path()));
    mark_rebuilt(dir.path()).unwrap();
    drop(index);
    SearchIndex::open(dir.path()).unwrap();
    assert!(!needs_rebuild(dir.path()));
}

fn paths_within(index: &SearchIndex, folder: &str, query: &str) -> Vec<String> {
    sorted(
        index
            .search_in(Scope::Live.within(folder), query, 50, &all)
            .unwrap()
            .into_iter()
            .map(|h| h.path)
            .collect(),
    )
}

#[test]
fn ancestor_folders_are_whole_segments() {
    let folders = |path| ancestor_folders(path).collect::<Vec<_>>();
    assert!(folders("a.md").is_empty());
    assert_eq!(folders("a/b.md"), ["a"]);
    assert_eq!(folders("Clients/Martin/2024/brief.md"), ["Clients", "Clients/Martin", "Clients/Martin/2024"]);
}

#[test]
fn a_folder_restricts_the_search_to_what_is_below_it() {
    let (_dir, index) = new_index();
    for path in
        ["root.md", "a/one.md", "a/b/two.md", "a/b/c/three.md", "a/bc/four.md", "A/b/five.md", "b/six.md"]
    {
        index.upsert(path, "zanzibar").unwrap();
    }
    assert_eq!(paths_within(&index, "", "zanzibar").len(), 7);
    assert_eq!(
        paths_within(&index, "a", "zanzibar"),
        ["a/b/c/three.md", "a/b/two.md", "a/bc/four.md", "a/one.md"]
    );
    // Whole segments: `a/b` is not a prefix of `a/bc`. Case matters, as it
    // does for paths.
    assert_eq!(paths_within(&index, "a/b", "zanzibar"), ["a/b/c/three.md", "a/b/two.md"]);
    assert_eq!(paths_within(&index, "A/b", "zanzibar"), ["A/b/five.md"]);
    assert_eq!(paths_within(&index, "a/b/c", "zanzibar"), ["a/b/c/three.md"]);
    // Slashes around the folder mean nothing.
    assert_eq!(paths_within(&index, "/a/b/", "zanzibar"), ["a/b/c/three.md", "a/b/two.md"]);
    // A folder that does not exist, part of a name, and a file hold nothing.
    for folder in ["missing", "a/b/c/d", "a/one.md", "a/b/tw", "c"] {
        assert!(paths_within(&index, folder, "zanzibar").is_empty(), "{folder}");
    }
    // A note that moves out of the folder leaves it.
    index.remove("a/b/two.md").unwrap();
    index.upsert("b/two.md", "zanzibar").unwrap();
    assert_eq!(paths_within(&index, "a/b", "zanzibar"), ["a/b/c/three.md"]);
    assert_eq!(paths_within(&index, "b", "zanzibar"), ["b/six.md", "b/two.md"]);
}

/// The folder is part of the query, not a filter on its best results: notes
/// of the folder that hundreds of others outrank still fill the limit, and
/// nothing outside the folder is even looked at.
#[test]
fn a_folder_is_searched_on_its_own_however_low_its_notes_rank() {
    let (_dir, index) = new_index();
    let mut docs: Vec<(String, String)> = (0..400)
        .map(|i| {
            (format!("Archive/{i:03}.md"), "# Zanzibar\nzanzibar zanzibar zanzibar zanzibar".to_string())
        })
        .collect();
    let filler = "lorem ipsum dolor sit amet ".repeat(40);
    for name in ["one", "two", "three"] {
        docs.push((format!("Clients/Martin/{name}.md"), format!("# {name}\n{filler} zanzibar")));
    }
    index.upsert_many(&docs).unwrap();

    // In the whole brain the three notes come after the 400 others.
    let everywhere = index.search_ranked("zanzibar", 400, &all).unwrap();
    assert_eq!(everywhere.len(), 400);
    assert!(everywhere.iter().all(|hit| hit.path.starts_with("Archive/")));

    let looked_at = std::sync::Mutex::new(Vec::new());
    let allow = |path: &str| {
        looked_at.lock().unwrap().push(path.to_string());
        true
    };
    let found = index.search_ranked_in(Scope::Live.within("Clients/Martin"), "zanzibar", 2, &allow).unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|hit| hit.path.starts_with("Clients/Martin/")), "{found:?}");
    assert!(looked_at.lock().unwrap().iter().all(|path| path.starts_with("Clients/Martin/")));
    assert_eq!(paths_within(&index, "Clients", "zanzibar").len(), 3);
}

#[test]
fn a_folder_does_not_change_the_scores() {
    let (_dir, index) = new_index();
    index.upsert("a/one.md", "alpha beta").unwrap();
    index.upsert("a/two.md", "alpha alpha gamma").unwrap();
    index.upsert("b/three.md", "alpha").unwrap();
    let everywhere = index.search_ranked("alpha", 10, &all).unwrap();
    let inside = index.search_ranked_in(Scope::Live.within("a"), "alpha", 10, &all).unwrap();
    let expected: Vec<RankedHit> = everywhere.into_iter().filter(|hit| hit.path.starts_with("a/")).collect();
    assert_eq!(inside, expected);
    assert_eq!(inside.len(), 2);
}

#[test]
fn a_folder_combines_with_the_archived_scope() {
    let (_dir, index) = new_index();
    index.upsert("a/live.md", "zanzibar").unwrap();
    index.upsert("a/old.md", "---\narchived: true\n---\nzanzibar").unwrap();
    index.upsert("b/old.md", "---\narchived: true\n---\nzanzibar").unwrap();
    let note = format!("kept\n{}\nzanzibar\n{}\n", memex_archive::START_MARKER, memex_archive::END_MARKER);
    index.upsert("a/part.md", &note).unwrap();
    assert_eq!(paths_within(&index, "a", "zanzibar"), ["a/live.md"]);
    let all_of_a: Vec<String> = index
        .search_in(Scope::All.within("a"), "zanzibar", 50, &all)
        .unwrap()
        .into_iter()
        .map(|h| h.path)
        .collect();
    assert_eq!(sorted(all_of_a), ["a/live.md", "a/old.md", "a/part.md"]);
}

/// The schema of the previous version, which had no `folder` field.
fn index_of_the_previous_version(directory: impl Into<Box<dyn Directory>>) {
    let indexing = TextFieldIndexing::default()
        .set_tokenizer("memex_fold_v2")
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let text = TextOptions::default().set_indexing_options(indexing);
    let mut builder = Schema::builder();
    let path = builder.add_text_field("path", STRING | STORED);
    builder.add_text_field("path_text", text.clone());
    builder.add_text_field("title", text.clone().set_stored());
    builder.add_text_field("tags", text.clone());
    let body = builder.add_text_field("body", text.set_stored());
    let scope = builder.add_text_field("scope", STRING);
    let old = Index::builder().schema(builder.build()).open_or_create(directory).unwrap();
    old.tokenizers().register("memex_fold_v2", analyzer());
    let mut writer: IndexWriter = old.writer(20_000_000).unwrap();
    let mut doc = TantivyDocument::default();
    doc.add_text(path, "a/old.md");
    doc.add_text(body, "zanzibar");
    doc.add_text(scope, "live");
    doc.add_text(scope, "all");
    writer.add_document(doc).unwrap();
    writer.commit().unwrap();
}

#[test]
fn an_index_without_folders_is_recreated_and_asks_to_be_fed() {
    let dir = TempDir::new().unwrap();
    index_of_the_previous_version(MmapDirectory::open(dir.path()).unwrap());
    let index = SearchIndex::open(dir.path()).unwrap();
    assert!(index.is_empty());
    assert!(needs_rebuild(dir.path()));
    index.upsert("a/old.md", "zanzibar").unwrap();
    mark_rebuilt(dir.path()).unwrap();
    assert_eq!(paths_within(&index, "a", "zanzibar"), ["a/old.md"]);
    drop(index);
    let index = SearchIndex::open(dir.path()).unwrap();
    assert!(!needs_rebuild(dir.path()));
    assert_eq!(paths_within(&index, "a", "zanzibar"), ["a/old.md"]);
}

#[test]
fn an_encrypted_index_without_folders_is_recreated_with_its_key_only() {
    let dir = TempDir::new().unwrap();
    let key = StreamKey::new(&[7; 32]);
    // An encrypted index of the previous version, fed and trusted.
    let encrypted = EncryptedDirectory::new(MmapDirectory::open(dir.path()).unwrap(), key.clone());
    encrypted.atomic_write(Path::new(KEY_CHECK), KEY_CHECK_VALUE).unwrap();
    index_of_the_previous_version(encrypted);
    assert!(!needs_rebuild(dir.path()));

    // Another key changes nothing.
    assert!(SearchIndex::open_encrypted(dir.path(), StreamKey::new(&[8; 32])).is_err());
    assert!(!needs_rebuild(dir.path()));

    let index = SearchIndex::open_encrypted(dir.path(), key).unwrap();
    assert!(index.is_empty());
    assert!(needs_rebuild(dir.path()));
    index.upsert("a/new.md", "zanzibar").unwrap();
    assert_eq!(paths_within(&index, "a", "zanzibar"), ["a/new.md"]);
}
