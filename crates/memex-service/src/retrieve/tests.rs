use super::*;
use crate::maintenance::SyncedChange;
use crate::semantic::SETTING_ENABLED;
use memex_core::{content_hash, Level, Restriction, Role, User, Via};
use memex_embed::testing::HashEmbedder;
use memex_embed::Embedder;
use std::sync::Arc;

const DAY: i64 = 86_400;
/// A fixed "now", so that ages do not depend on when the tests run.
const NOW: i64 = 1_800_000_000;

struct Env {
    _dir: tempfile::TempDir,
    svc: Arc<Service>,
    admin: Principal,
    brain: Brain,
}

fn env() -> Env {
    let dir = crate::tests::scratch();
    let svc = Arc::new(Service::open(dir.path()).unwrap());
    let user = User {
        id: memex_core::new_id(),
        email: "admin@example.test".into(),
        name: "admin".into(),
        role: Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    svc.store.create_user(&user, "x").unwrap();
    let admin = Principal {
        user_id: user.id,
        user_name: user.name,
        role: Role::Admin,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    };
    let brain = svc.create_brain(&admin, "Agency").unwrap();
    Env { _dir: dir, svc, admin, brain }
}

/// Stores a note as if it had last been modified `age_days` before [`NOW`].
fn put(e: &Env, path: &str, text: &str, age_days: i64) {
    let file = e.svc.brains_dir().join(&e.brain.slug).join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    let change = SyncedChange {
        path: path.to_string(),
        hash: Some(content_hash(text.as_bytes())),
        author_name: Some("admin".into()),
        at: Some(NOW - age_days * DAY),
        ..SyncedChange::default()
    };
    assert_eq!(e.svc.record_synced(&e.brain.id, &[change]).unwrap(), 1, "{path}");
}

fn enable_semantic(e: &Env) {
    let embedder: Arc<dyn Embedder> = Arc::new(HashEmbedder::new("hash-v1", 256));
    e.svc.semantic_configure(|c| c.embedder = Some(embedder));
    e.svc.store.set_setting(SETTING_ENABLED, "true").unwrap();
    e.svc.semantic_sync().unwrap();
    assert!(e.svc.semantic_available());
}

fn delegate(p: &Principal, brain: &Brain, path: &str) -> Principal {
    Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction {
            brain_id: brain.id.clone(),
            path: path.into(),
            level: Level::Read,
        }]),
        ..p.clone()
    }
}

fn options() -> RetrieveOptions<'static> {
    RetrieveOptions {
        limit: 10,
        max_tokens: DEFAULT_MAX_TOKENS,
        neighbors: 0,
        now: NOW,
        include_archived: false,
        folder: "",
    }
}

fn retrieve(e: &Env, p: &Principal, query: &str, options: RetrieveOptions) -> Retrieval {
    e.svc.retrieve(p, &e.brain.id, query, &options).unwrap()
}

fn paths(retrieval: &Retrieval) -> Vec<&str> {
    retrieval.results.iter().map(|r| r.path.as_str()).collect()
}

#[test]
fn tokens_are_a_quarter_of_the_characters_rounded_up() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("abc"), 1);
    assert_eq!(estimate_tokens("abcd"), 1);
    assert_eq!(estimate_tokens("abcde"), 2);
    // Characters, not bytes.
    assert_eq!(estimate_tokens("éèàù"), 1);
}

#[test]
fn sections_are_found_by_title_or_by_path() {
    let text = "# Doc\n\n## Travel\n\n### Budget\n\nT.\n\n## Events\n\n### Budget\n\nE.\n\n## A > B\n\nX.\n";
    let headings = outline(text);
    let found = |wanted: &str| -> Vec<String> {
        find_sections(&headings, wanted).into_iter().map(|h| h.path.join(" > ")).collect()
    };
    assert_eq!(found("travel"), ["Doc > Travel"]);
    assert_eq!(found("Budget"), ["Doc > Travel > Budget", "Doc > Events > Budget"]);
    assert_eq!(found("Events > Budget"), ["Doc > Events > Budget"]);
    assert_eq!(found(" doc>events > BUDGET "), ["Doc > Events > Budget"]);
    // A title that itself holds the separator is found as a title.
    assert_eq!(found("A > B"), ["Doc > A > B"]);
    assert!(found("Missing").is_empty() && found("Budget > Travel").is_empty());
    assert!(found("").is_empty() && found(" > ").is_empty());
}

#[test]
fn recency_factor_is_bounded_and_halves_every_thirty_days() {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    assert!(close(recency_factor(NOW, NOW), 1.10));
    assert!(close(recency_factor(NOW, NOW - 30 * DAY), 1.05));
    assert!(close(recency_factor(NOW, NOW - 60 * DAY), 1.025));
    assert!(close(recency_factor(NOW, NOW - 3650 * DAY), 1.0));
    // A clock that is ahead does not earn more than "now".
    assert_eq!(recency_factor(NOW, NOW + 999 * DAY), recency_factor(NOW, NOW));
    assert_eq!(recency_factor(NOW, i64::MIN), 1.0);
    // Never below 1, never above 1 + weight, never increasing with age.
    let factors: Vec<f32> = (0..2000).map(|days| recency_factor(NOW, NOW - days * DAY)).collect();
    assert!(factors.iter().all(|f| (1.0..=1.0 + RECENCY_WEIGHT).contains(f)));
    assert!(factors.windows(2).all(|w| w[0] >= w[1]));
    // Same inputs, same output.
    assert_eq!(recency_factor(NOW, NOW - 7 * DAY).to_bits(), recency_factor(NOW, NOW - 7 * DAY).to_bits());
}

#[test]
fn recency_only_reorders_near_ties() {
    let old = NOW - 1000 * DAY;
    // Every note here was read today, so that recency alone is at work.
    let rerank = |ranked: Vec<(&'static str, f32, i64)>| -> Vec<&'static str> {
        rerank_by_use(ranked.into_iter().map(|(item, score, at)| (item, score, at, NOW)).collect(), NOW)
    };
    // Within 10 %: the fresh note passes the old one.
    assert_eq!(rerank(vec![("old", 1.0, old), ("fresh", 0.95, NOW)]), ["fresh", "old"]);
    // Beyond 10 %: age never matters.
    assert_eq!(rerank(vec![("old", 1.0, old), ("fresh", 0.90, NOW)]), ["old", "fresh"]);
    let mut ranked = vec![("exact", 12.0, old)];
    ranked.extend((0..20).map(|_| ("passing", 10.5, NOW)));
    assert_eq!(rerank(ranked)[0], "exact");
    // Equal scores and ages keep their order; the input order is otherwise irrelevant.
    assert_eq!(rerank(vec![("a", 1.0, old), ("b", 1.0, old)]), ["a", "b"]);
    assert_eq!(rerank(vec![("low", 1.0, NOW), ("high", 2.0, old)]), ["high", "low"]);
}

#[test]
fn disuse_factor_is_bounded_and_spares_what_was_used_lately() {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    assert_eq!(disuse_factor(NOW, NOW), 1.0);
    assert_eq!(disuse_factor(NOW, NOW - 90 * DAY), 1.0);
    assert!(close(disuse_factor(NOW, NOW - 270 * DAY), 0.95));
    assert!(close(disuse_factor(NOW, NOW - 450 * DAY), 0.925));
    assert!(close(disuse_factor(NOW, NOW - 100_000 * DAY), 0.90));
    assert_eq!(disuse_factor(NOW, NOW + 999 * DAY), 1.0);
    assert!(close(disuse_factor(NOW, i64::MIN), 0.90));
    let factors: Vec<f32> = (0..5000).map(|days| disuse_factor(NOW, NOW - days * DAY)).collect();
    assert!(factors.iter().all(|f| (1.0 - DISUSE_WEIGHT..=1.0).contains(f)));
    assert!(factors.windows(2).all(|w| w[0] >= w[1]));
    // Both factors together stay within 0.90 and 1.10, whatever the dates.
    for (updated, used) in [(0, 0), (0, 5000), (5000, 0), (30, 400), (400, 30), (5000, 5000)] {
        let factor = use_factor(NOW, NOW - updated * DAY, NOW - used * DAY);
        assert!((1.0 - DISUSE_WEIGHT..=1.0 + RECENCY_WEIGHT).contains(&factor), "{updated} {used}");
    }
    // A read never counts for less than the modification it follows.
    assert_eq!(use_factor(NOW, NOW - 10 * DAY, NOW - 800 * DAY), use_factor(NOW, NOW - 10 * DAY, NOW));
}

#[test]
fn disuse_only_reorders_within_its_bound_and_drops_nothing() {
    let old = NOW - 1000 * DAY;
    // Forgotten for years against written today: the widest gap there is,
    // 0.90 against 1.10. Within 22 % the fresh note passes; beyond, never.
    assert_eq!(
        rerank_by_use(vec![("forgotten", 1.0, old, old), ("fresh", 0.83, NOW, NOW)], NOW),
        ["fresh", "forgotten"]
    );
    assert_eq!(
        rerank_by_use(vec![("forgotten", 1.0, old, old), ("fresh", 0.81, NOW, NOW)], NOW),
        ["forgotten", "fresh"]
    );
    // Two old notes: the one that is still read comes first, within 10 %.
    assert_eq!(
        rerank_by_use(vec![("unread", 1.0, old, old), ("read", 0.95, old, NOW)], NOW),
        ["read", "unread"]
    );
    assert_eq!(
        rerank_by_use(vec![("unread", 1.0, old, old), ("read", 0.89, old, NOW)], NOW),
        ["unread", "read"]
    );
    // Whatever the ages, every note is still there.
    let ranked: Vec<(usize, f32, i64, i64)> = (0..200)
        .map(|i| (i, 1.0 + (i % 7) as f32, NOW - (i as i64 * 37) * DAY, NOW - (i as i64 * 11) * DAY))
        .collect();
    let mut out = rerank_by_use(ranked, NOW);
    out.sort_unstable();
    assert_eq!(out, (0..200).collect::<Vec<_>>());
}

#[test]
fn a_note_that_is_still_read_ranks_above_one_that_is_not() {
    let e = env();
    let text = "# Meeting\n\nWe discussed the zebra enclosure.\n";
    put(&e, "first.md", text, 600);
    put(&e, "second.md", text, 600);
    // Equal in every respect: the order is the one of the index.
    let before = retrieve(&e, &e.admin, "zebra enclosure", options());
    let (ahead, behind) = (before.results[0].path.clone(), before.results[1].path.clone());
    // Reading is enough; by a person here, by an AI client below.
    e.svc.read(&e.admin, &e.brain.id, &behind).unwrap();
    let after = retrieve(&e, &e.admin, "zebra enclosure", options());
    assert_eq!(paths(&after), [behind.as_str(), ahead.as_str()]);
    // Nothing was hidden, and the only match of a query is still found
    // however long it was left alone.
    put(&e, "c-alone.md", "# Okapi\n\nThe okapi file.\n", 5000);
    assert_eq!(paths(&retrieve(&e, &e.admin, "okapi", options())), ["c-alone.md"]);
    let ai = delegate(&e.admin, &e.brain, "");
    e.svc.read(&ai, &e.brain.id, &ahead).unwrap();
    e.svc.flush_reads().unwrap();
    let reads = e.svc.store.reads(&e.brain.id).unwrap();
    assert_eq!((reads[&ahead].1, reads[&behind].1), (1, 1));
    assert!(!reads.contains_key("c-alone.md"));
}

#[test]
fn archived_notes_and_passages_are_retrieved_only_when_asked_for() {
    let e = env();
    put(&e, "current.md", "# Plan\n\nThe okapi plan of this year.\n", 1);
    put(&e, "former.md", "---\narchived: true\n---\n# Former plan\n\nThe okapi plan of last year.\n", 1);
    let mixed = format!(
        "# Notes\n\nThe okapi budget is 900.\n\n{}\nThe okapi budget was 400 quagga.\n{}\n",
        memex_archive::START_MARKER,
        memex_archive::END_MARKER
    );
    put(&e, "mixed.md", &mixed, 1);
    let everything = RetrieveOptions { include_archived: true, ..options() };
    for hybrid in [false, true] {
        if hybrid {
            enable_semantic(&e);
        }
        let found = retrieve(&e, &e.admin, "okapi", options());
        let mut listed = paths(&found);
        listed.sort_unstable();
        assert_eq!(listed, ["current.md", "mixed.md"], "hybrid: {hybrid}");
        assert!(found.results.iter().all(|r| !r.excerpt.contains("quagga")), "hybrid: {hybrid}");
        // A word that only an archived passage holds finds nothing.
        if !hybrid {
            assert!(retrieve(&e, &e.admin, "quagga", options()).results.is_empty());
        }
        let found = retrieve(&e, &e.admin, "okapi", everything);
        let mut listed = paths(&found);
        listed.sort_unstable();
        assert_eq!(listed, ["current.md", "former.md", "mixed.md"], "hybrid: {hybrid}");
        let found = retrieve(&e, &e.admin, "quagga", everything);
        assert!(found.results.iter().any(|r| r.path == "mixed.md" && r.excerpt.contains("quagga")));
    }
}

#[test]
fn an_exact_match_in_an_old_note_stays_first() {
    let e = env();
    put(&e, "Archive/review.md", "# Quarterly budget review\n\nThe quarterly budget review of 2019.\n", 2000);
    for i in 0..6 {
        let text = format!(
            "# Journal {i}\n\nMany things happened today, most of them unrelated. Somebody said the \
             quarterly numbers need a budget and a review, then we talked about lunch, the weather, \
             the printer and the plants for a long while.\n"
        );
        put(&e, &format!("Journal/day{i}.md"), &text, 0);
    }
    let found = retrieve(&e, &e.admin, "quarterly budget review", options());
    assert_eq!(found.mode, SearchMode::Keyword);
    assert_eq!(found.results.len(), 7);
    assert_eq!(found.results[0].path, "Archive/review.md");
    assert_eq!(found.results[0].updated, "2021-07-25");
    // In hybrid mode as well.
    enable_semantic(&e);
    let found = retrieve(&e, &e.admin, "quarterly budget review", options());
    assert_eq!(found.mode, SearchMode::Hybrid);
    assert_eq!(found.results[0].path, "Archive/review.md");
}

#[test]
fn among_equal_matches_the_recent_note_comes_first() {
    let e = env();
    let text = "# Meeting\n\nWe discussed the zebra enclosure.\n";
    put(&e, "a-old.md", text, 400);
    put(&e, "b-fresh.md", text, 1);
    put(&e, "c-older.md", text, 800);
    let found = retrieve(&e, &e.admin, "zebra enclosure", options());
    assert_eq!(paths(&found), ["b-fresh.md", "a-old.md", "c-older.md"]);
    // Deterministic: the same question at the same time gives the same answer.
    assert_eq!(retrieve(&e, &e.admin, "zebra enclosure", options()).results, found.results);
    // Seen from far in the future nothing is recent any more and the
    // ranking is the one of the index alone.
    let later = RetrieveOptions { now: NOW + 100_000 * DAY, ..options() };
    let index_order: Vec<String> = e
        .svc
        .search(&e.admin, &e.brain.id, "zebra enclosure", 10)
        .unwrap()
        .into_iter()
        .map(|h| h.path)
        .collect();
    assert_eq!(paths(&retrieve(&e, &e.admin, "zebra enclosure", later)), index_order);
}

#[test]
fn results_are_passages_with_their_heading_path() {
    let e = env();
    let filler = |word: &str| format!("{word} filler sentence about nothing in particular. ").repeat(30);
    let text = format!(
        "---\ntags: [ops]\n---\n# Handbook\n\n{}\n\n## Travel\n\n{}\n\n### Expenses\n\nKeep every \
         receipt: the pangolin policy refunds taxis.\n\n## Holidays\n\n{}\n",
        filler("Intro"),
        filler("Travel"),
        filler("Holiday")
    );
    put(&e, "Team/handbook.md", &text, 3);
    let found = retrieve(&e, &e.admin, "pangolin", options());
    assert_eq!(found.results.len(), 1);
    let hit = &found.results[0];
    assert_eq!((hit.path.as_str(), hit.title.as_str()), ("Team/handbook.md", "Handbook"));
    // The title of the note is not repeated in the heading path.
    assert_eq!(hit.heading, "Travel > Expenses");
    assert_eq!(hit.excerpt, "Keep every receipt: the pangolin policy refunds taxis.");
    assert_eq!(hit.matched, None, "the side that matched is only told in hybrid mode");
    assert!(!found.truncated);
    assert!(found.tokens < 60, "{}", found.tokens);

    // A match on the title alone shows how the note starts.
    let found = retrieve(&e, &e.admin, "handbook", options());
    assert!(found.results[0].excerpt.starts_with("Intro filler"), "{}", found.results[0].excerpt);
    assert_eq!(found.results[0].heading, "");

    // A passage longer than an excerpt is cut around the first match.
    let line = "alphabetical_identifier_number_one = 1\n";
    let long = format!("# Long\n\n```\n{}needle = 2\n{}```\n", line.repeat(50), line.repeat(10));
    put(&e, "long.md", &long, 3);
    let found = retrieve(&e, &e.admin, "needle", options());
    let excerpt = &found.results[0].excerpt;
    assert!(excerpt.starts_with('…') && excerpt.contains("needle = 2"), "{excerpt}");
    assert!(excerpt.ends_with("```"), "{excerpt}");
    assert!(excerpt.chars().count() <= EXCERPT_CHARS + 2, "{}", excerpt.chars().count());
}

#[test]
fn the_answer_stops_at_the_token_budget() {
    let e = env();
    for i in 0..12 {
        // Quotes and line breaks take two characters each once in JSON.
        let text = format!("# Note {i}\n\n{}\n", "The \"zebra\" said:\n\"hello\" to the herd. ".repeat(12));
        put(&e, &format!("Zoo/note{i:02}.md"), &text, i);
    }
    let measured = |found: &Retrieval| -> usize {
        found.results.iter().map(|r| estimate_tokens(&serde_json::to_string(r).unwrap())).sum()
    };
    for budget in [200, 333, 600, 1000, DEFAULT_MAX_TOKENS, 5000] {
        let found = retrieve(&e, &e.admin, "zebra", RetrieveOptions { max_tokens: budget, ..options() });
        assert_eq!(found.tokens, measured(&found), "budget {budget}");
        assert!(found.tokens <= budget, "{} tokens for a budget of {budget}", found.tokens);
        assert!(!found.results.is_empty(), "budget {budget}");
        let full = found.results.len() == 10;
        assert_eq!(found.truncated, !full, "budget {budget}: {} results", found.results.len());
        // Only the last excerpt may have been cut for the budget.
        for hit in &found.results[..found.results.len() - 1] {
            assert!(hit.excerpt.ends_with("herd."), "{}", hit.excerpt);
        }
    }
    // More budget, more results, and the order does not depend on it.
    let small = retrieve(&e, &e.admin, "zebra", RetrieveOptions { max_tokens: 600, ..options() });
    let large = retrieve(&e, &e.admin, "zebra", RetrieveOptions { max_tokens: 5000, ..options() });
    assert!(small.results.len() < large.results.len());
    assert_eq!(paths(&small)[..], paths(&large)[..small.results.len()]);
    // Budgets outside the accepted range are clamped, not refused.
    let tiny = retrieve(&e, &e.admin, "zebra", RetrieveOptions { max_tokens: 0, ..options() });
    assert!(tiny.tokens <= MAX_TOKENS_RANGE.0 && tiny.truncated);
    let huge =
        retrieve(&e, &e.admin, "zebra", RetrieveOptions { max_tokens: usize::MAX, limit: 999, ..options() });
    assert_eq!(huge.results.len(), 12);
    assert!(!huge.truncated);
    // `limit` ends the list without calling it truncated.
    let two = retrieve(&e, &e.admin, "zebra", RetrieveOptions { limit: 2, ..options() });
    assert_eq!((two.results.len(), two.truncated), (2, false));
    // Nothing found: an empty answer that costs nothing.
    let none = retrieve(&e, &e.admin, "unicorn", options());
    assert_eq!((none.results.len(), none.tokens, none.truncated), (0, 0, false));
    assert!(retrieve(&e, &e.admin, "   ", options()).results.is_empty());
}

#[test]
fn hybrid_mode_fuses_both_sides_and_says_so() {
    let e = env();
    put(&e, "a.md", "# Savanna\n\nZebras graze near the river with the herd.\n", 5);
    put(&e, "b.md", "# Garden\n\nTomatoes need sun and water.\n", 5);
    let keyword = retrieve(&e, &e.admin, "which animals graze near the river", options());
    assert_eq!(keyword.mode, SearchMode::Keyword);
    assert!(keyword.results.is_empty(), "no note holds all the words of the question");

    enable_semantic(&e);
    let hybrid = retrieve(&e, &e.admin, "which animals graze near the river", options());
    assert_eq!(hybrid.mode, SearchMode::Hybrid);
    assert_eq!(hybrid.results[0].path, "a.md");
    assert_eq!(hybrid.results[0].matched, Some(MatchKind::Semantic));
    assert_eq!(hybrid.results[0].excerpt, "Zebras graze near the river with the herd.");
    let both = retrieve(&e, &e.admin, "zebras graze", options());
    assert_eq!((both.results[0].path.as_str(), both.results[0].matched), ("a.md", Some(MatchKind::Both)));
    assert_eq!(serde_json::to_value(&both.results[0]).unwrap()["match"], "both");
}

fn seed_links(e: &Env) {
    put(e, "Clients/hub.md", "# Hub\n\nThe okapi hub: [[budget]], [[brief]], [[Missing]].\n", 1);
    put(e, "Clients/brief.md", "# Brief title\n\nA brief about the okapi. See [[hub]].\n", 1);
    put(e, "Clients/other.md", "# Other\n\nMentions [[hub]] once.\n", 1);
    put(e, "Finance/budget.md", "# Secret budget\n\nThe secret okapi budget, see [[hub]].\n", 1);
    put(e, "Finance/plan.md", "# Secret plan\n\nSecret okapi plan linking [[hub]].\n", 1);
}

#[test]
fn linked_notes_are_listed_on_request_and_capped() {
    let e = env();
    seed_links(&e);
    for i in 0..8 {
        put(&e, &format!("Clients/ref{i}.md"), &format!("# Ref {i}\n\nPoints to [[hub]].\n"), 1);
    }
    let with = |neighbors: usize| retrieve(&e, &e.admin, "okapi", RetrieveOptions { neighbors, ..options() });
    // Off by default.
    assert!(with(0).results.iter().all(|r| r.links.is_empty()));
    let found = with(2);
    let hub = found.results.iter().find(|r| r.path == "Clients/hub.md").unwrap();
    // Outgoing links first, sorted; title and path, nothing else.
    assert_eq!(
        serde_json::to_value(&hub.links).unwrap(),
        serde_json::json!([
            { "path": "Clients/brief.md", "title": "Brief title" },
            { "path": "Finance/budget.md", "title": "Secret budget" },
        ])
    );
    // At most five per result, whatever is asked.
    let found = with(99);
    let hub = found.results.iter().find(|r| r.path == "Clients/hub.md").unwrap();
    assert_eq!(hub.links.len(), MAX_NEIGHBORS);
    assert_eq!(hub.links[2].path, "Clients/other.md", "backlinks follow the outgoing links");
    // Only the first results carry them.
    assert_eq!(found.results.len(), 4);
    assert!(found.results[..NEIGHBOR_RESULTS].iter().all(|r| !r.links.is_empty()));
    assert!(found.results[NEIGHBOR_RESULTS..].iter().all(|r| r.links.is_empty()));
    // The list follows the brain: a new link, a deleted note, a moved one.
    let links_of_hub = || -> Vec<String> {
        let found = with(5);
        let hub = found.results.iter().find(|r| r.path == "Clients/hub.md").unwrap();
        hub.links.iter().map(|n| n.path.clone()).collect()
    };
    assert_eq!(links_of_hub()[..2], ["Clients/brief.md", "Finance/budget.md"]);
    let write = |path: &str, text: &str| {
        e.svc
            .write(&e.admin, &e.brain.id, path, text.as_bytes().to_vec(), crate::WriteMode::Overwrite)
            .unwrap();
    };
    write("Clients/hub.md", "# Hub\n\nThe okapi hub: [[budget]], [[brief]], [[Aardvark]].\n");
    assert_eq!(links_of_hub()[..2], ["Clients/brief.md", "Finance/budget.md"]);
    write("Aardvark.md", "# Aardvark\n");
    assert_eq!(links_of_hub()[..3], ["Aardvark.md", "Clients/brief.md", "Finance/budget.md"]);
    e.svc.delete(&e.admin, &e.brain.id, "Clients/brief.md", None).unwrap();
    assert_eq!(links_of_hub()[..2], ["Aardvark.md", "Finance/budget.md"]);
    e.svc.rename(&e.admin, &e.brain.id, "Aardvark.md", "Zoo/Aardvark.md").unwrap();
    assert_eq!(links_of_hub()[..2], ["Finance/budget.md", "Zoo/Aardvark.md"]);

    // They count in the budget, and are dropped before the excerpt is cut.
    let tight =
        retrieve(&e, &e.admin, "okapi", RetrieveOptions { neighbors: 5, max_tokens: 200, ..options() });
    assert!(tight.tokens <= 200);
}

#[test]
fn nothing_outside_the_rights_of_the_caller_is_ever_returned() {
    let e = env();
    seed_links(&e);
    let capped = delegate(&e.admin, &e.brain, "Clients");
    let check = |mode: SearchMode| {
        for query in ["okapi", "secret", "secret okapi budget", "budget", "plan", "hub", "Finance"] {
            for neighbors in [0, 5] {
                let found = retrieve(&e, &capped, query, RetrieveOptions { neighbors, ..options() });
                assert_eq!(found.mode, mode);
                assert!(paths(&found).iter().all(|p| p.starts_with("Clients/")), "{query}: {found:?}");
                let json = serde_json::to_string(&found).unwrap();
                // The hub names `[[budget]]` itself; nothing else of Finance shows.
                assert!(!json.contains("Finance") && !json.contains("ecret"), "{query}: {json}");
            }
        }
        let found = retrieve(&e, &capped, "okapi", RetrieveOptions { neighbors: 5, ..options() });
        let hub = found.results.iter().find(|r| r.path == "Clients/hub.md").unwrap();
        let linked: Vec<&str> = hub.links.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(linked, ["Clients/brief.md", "Clients/other.md"]);
        // Hidden notes do not change what the visible ones look like.
        let all = retrieve(&e, &e.admin, "okapi", options());
        for hit in &retrieve(&e, &capped, "okapi", options()).results {
            let same = all.results.iter().find(|r| r.path == hit.path).unwrap();
            assert_eq!((&hit.excerpt, &hit.heading, &hit.title), (&same.excerpt, &same.heading, &same.title));
        }
        // A query only hidden notes answer finds nothing, at no cost.
        let none = retrieve(&e, &capped, "secret plan", options());
        if mode == SearchMode::Keyword {
            assert_eq!((none.results.len(), none.tokens), (0, 0));
        }
    };
    check(SearchMode::Keyword);
    enable_semantic(&e);
    check(SearchMode::Hybrid);

    // The same holds for a member whose grant covers one folder.
    let guest_user = User {
        id: memex_core::new_id(),
        email: "guest@example.test".into(),
        name: "guest".into(),
        role: Role::Member,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    e.svc.store.create_user(&guest_user, "x").unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest_user.id, Level::Read).unwrap();
    let guest = Principal {
        user_id: guest_user.id,
        user_name: "guest".into(),
        role: Role::Member,
        ..e.admin.clone()
    };
    let found = retrieve(&e, &guest, "okapi", RetrieveOptions { neighbors: 5, ..options() });
    assert_eq!(found.results.len(), 2);
    let json = serde_json::to_string(&found).unwrap();
    assert!(!json.contains("Finance") && !json.contains("ecret"), "{json}");
    // No right on the brain at all: it does not exist.
    let stranger = Principal { user_id: "nobody".into(), role: Role::Member, ..e.admin.clone() };
    assert!(e.svc.retrieve(&stranger, &e.brain.id, "okapi", &options()).is_err());
}

/// A brain where the notes of `Clients/Martin` match "zebra migration
/// report" far less well than 160 notes elsewhere: more than a search of
/// the whole brain ever considers.
fn seed_drowned_folder(e: &Env) {
    for i in 0..160 {
        put(e, &format!("Archive/{i:03}.md"), "# Zebra migration report\n\nzebra migration report\n", 1);
    }
    let filler = "Minutes of a long meeting about invoices, suppliers, deadlines and holidays. ".repeat(6);
    for name in ["one", "two", "Sub/three", "Sub/Deep/four"] {
        let text = format!("# Call {name}\n\n{filler}\nThen the zebra migration report was mentioned.\n");
        put(e, &format!("Clients/Martin/{name}.md"), &text, 400);
    }
    // Next to the folder, and named like it up to a point.
    put(e, "Clients/Martinez/five.md", "# Zebra migration report\n\nzebra migration report\n", 1);
}

#[test]
fn a_folder_fills_the_limit_and_the_budget_on_its_own() {
    let e = env();
    seed_drowned_folder(&e);
    let query = "zebra migration report";
    let inside = |path: &str| path.starts_with("Clients/Martin/");
    for semantic in [false, true] {
        if semantic {
            enable_semantic(&e);
        }
        let mode = if semantic { SearchMode::Hybrid } else { SearchMode::Keyword };
        // In the whole brain the folder is drowned, whatever is asked for.
        let everywhere = retrieve(
            &e,
            &e.admin,
            query,
            RetrieveOptions { limit: MAX_RESULTS, max_tokens: MAX_TOKENS_RANGE.1, ..options() },
        );
        assert_eq!((everywhere.mode, everywhere.results.len()), (mode, MAX_RESULTS));
        assert!(!paths(&everywhere).iter().any(|path| inside(path)), "{mode:?}");

        // In the folder, its notes are the candidates: they fill the limit.
        let scoped = RetrieveOptions { folder: "Clients/Martin", ..options() };
        let found = retrieve(&e, &e.admin, query, scoped);
        assert_eq!(found.mode, mode);
        let mut got = paths(&found);
        got.sort_unstable();
        assert_eq!(
            got,
            [
                "Clients/Martin/Sub/Deep/four.md",
                "Clients/Martin/Sub/three.md",
                "Clients/Martin/one.md",
                "Clients/Martin/two.md"
            ],
            "{mode:?}"
        );
        let two = retrieve(&e, &e.admin, query, RetrieveOptions { limit: 2, ..scoped });
        assert_eq!(two.results.len(), 2);
        assert!(paths(&two).iter().all(|path| inside(path)), "{mode:?}");
        // And the budget: what fits comes from the folder.
        let tight = retrieve(&e, &e.admin, query, RetrieveOptions { max_tokens: 200, ..scoped });
        assert!(tight.truncated && !tight.results.is_empty() && tight.tokens <= 200, "{mode:?}");
        assert!(paths(&tight).iter().all(|path| inside(path)), "{mode:?}");
        // Sub-folders, and slashes around the folder.
        let sub =
            retrieve(&e, &e.admin, query, RetrieveOptions { folder: "/Clients/Martin/Sub/", ..options() });
        let mut got = paths(&sub);
        got.sort_unstable();
        assert_eq!(got, ["Clients/Martin/Sub/Deep/four.md", "Clients/Martin/Sub/three.md"], "{mode:?}");
        // Whole segments, case included; a note is not a folder.
        for folder in ["Clients/Mart", "clients/martin", "Clients/Martin/one.md", "Nowhere"] {
            let none = retrieve(&e, &e.admin, query, RetrieveOptions { folder, ..options() });
            assert_eq!((none.results.len(), none.tokens, none.truncated), (0, 0, false), "{mode:?} {folder}");
        }
    }
    // A path that cannot be one of a brain is refused, as everywhere else.
    let refused =
        e.svc.retrieve(&e.admin, &e.brain.id, query, &RetrieveOptions { folder: "../Agency", ..options() });
    assert_eq!(refused.unwrap_err().code, "error-path-invalid");
}

#[test]
fn a_folder_never_widens_what_the_caller_reads() {
    let e = env();
    seed_drowned_folder(&e);
    let query = "zebra migration report";
    let capped = delegate(&e.admin, &e.brain, "Clients/Martin/Sub");
    for semantic in [false, true] {
        if semantic {
            enable_semantic(&e);
        }
        let found = |folder: &'static str| -> Vec<String> {
            let found = retrieve(&e, &capped, query, RetrieveOptions { folder, ..options() });
            let mut got: Vec<String> = found.results.into_iter().map(|r| r.path).collect();
            got.sort_unstable();
            got
        };
        let readable = ["Clients/Martin/Sub/Deep/four.md", "Clients/Martin/Sub/three.md"];
        // A folder above what is granted shows what is granted, no more.
        for folder in ["", "Clients", "Clients/Martin", "Clients/Martin/Sub"] {
            assert_eq!(found(folder), readable, "{folder}");
        }
        assert_eq!(found("Clients/Martin/Sub/Deep"), readable[..1]);
        // A folder the caller cannot see answers like one that does not exist.
        let hidden = retrieve(&e, &capped, query, RetrieveOptions { folder: "Archive", ..options() });
        let missing = retrieve(&e, &capped, query, RetrieveOptions { folder: "Nowhere", ..options() });
        assert_eq!(serde_json::to_value(&hidden).unwrap(), serde_json::to_value(&missing).unwrap());
        assert!(hidden.results.is_empty());
        assert!(found("Clients/Martinez").is_empty());
    }
}
