//! Retrieval for AI clients: the best passages for a query, under a token
//! budget.
//!
//! The ranking is the one of [`Service::search_with`] (full-text, fused with
//! the vectors when semantic search is available) with a mild preference
//! for recently modified notes and a mild demotion of notes nobody modified
//! or read for a long time. What differs is the answer: one passage per
//! note with its heading path instead of an HTML snippet, and no more of
//! them than fit in the budget of the caller.

use crate::semantic::{truncate_chars, MatchKind, SearchMode};
use crate::Service;
use memex_core::perm::Access;
use memex_core::{Brain, NotePath, Principal, Result};
use memex_embed::fusion::{reciprocal_rank_fusion, RRF_K};
use memex_embed::{chunk_markdown, Chunk, ChunkOptions, NoteContext};
use memex_search::links::{self, Resolver};
use memex_search::{QueryTerms, Scope, TermScan};
use serde::Serialize;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Token budget of an answer when the caller gives none.
pub const DEFAULT_MAX_TOKENS: usize = 2000;
/// Smallest and largest budget accepted; other values are clamped.
pub const MAX_TOKENS_RANGE: (usize, usize) = (200, 20_000);
/// Most results in one answer.
pub const MAX_RESULTS: usize = 50;
/// How much a note modified this instant gains over one never touched
/// again: its score is multiplied by `1 + RECENCY_WEIGHT`.
pub const RECENCY_WEIGHT: f32 = 0.10;
/// Age at which the gain has halved.
pub const RECENCY_HALF_LIFE_DAYS: f32 = 30.0;
/// How much a note that was neither modified nor read for a very long time
/// loses: its score is multiplied by `1 - DISUSE_WEIGHT` at most.
pub const DISUSE_WEIGHT: f32 = 0.10;
/// A note used within this many days loses nothing.
pub const DISUSE_GRACE_DAYS: f32 = 90.0;
/// Days of disuse, past the grace period, after which half of
/// [`DISUSE_WEIGHT`] is lost.
pub const DISUSE_HALF_LIFE_DAYS: f32 = 180.0;
/// Linked notes are listed for this many results, from the top.
pub const NEIGHBOR_RESULTS: usize = 3;
/// Most linked notes listed per result.
pub const MAX_NEIGHBORS: usize = 5;

/// Longest excerpt, in characters (about 300 tokens).
const EXCERPT_CHARS: usize = 1200;
/// An excerpt cut to fit the budget is dropped rather than made shorter
/// than this.
const MIN_EXCERPT_CHARS: usize = 80;
/// Context kept before the first matching word when a passage is longer
/// than an excerpt, in bytes.
const EXCERPT_LEAD: usize = 160;
/// Notes are read up to this size, like the full-text index does.
const MAX_TEXT_BYTES: usize = 1024 * 1024;

pub use memex_embed::{outline, Heading};

/// The headings of `outline` that `wanted` designates, in order: those
/// titled `wanted`, or else those whose path ends with the titles `wanted`
/// lists separated by `>` (`Travel > Expenses`, as search results give
/// them). Case is ignored.
pub fn find_sections<'a>(outline: &'a [Heading], wanted: &str) -> Vec<&'a Heading> {
    let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let titled: Vec<&Heading> =
        outline.iter().filter(|h| h.path.last().is_some_and(|title| same(title, wanted))).collect();
    if !titled.is_empty() {
        return titled;
    }
    let segments: Vec<&str> = wanted.split('>').map(str::trim).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Vec::new();
    }
    outline
        .iter()
        .filter(|h| {
            h.path.len() >= segments.len()
                && h.path[h.path.len() - segments.len()..].iter().zip(&segments).all(|(a, b)| same(a, b))
        })
        .collect()
}

/// Estimated number of model tokens in `text`: one per four characters,
/// rounded up. Crude on purpose (no tokenizer, no dependency): it tends to
/// overestimate English prose and to underestimate code and scripts written
/// without spaces.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Factor applied to the relevance score of a note last modified at
/// `updated_at`, as seen at `now` (UNIX seconds):
/// `1 + RECENCY_WEIGHT * 0.5^(age in days / RECENCY_HALF_LIFE_DAYS)`.
///
/// It lies in `(1, 1 + RECENCY_WEIGHT]`, so recency can only swap two notes
/// whose scores are within `RECENCY_WEIGHT` (10 %) of each other: a note
/// that matches clearly better stays ahead whatever its age. A date in the
/// future counts as now.
pub fn recency_factor(now: i64, updated_at: i64) -> f32 {
    let age_days = now.saturating_sub(updated_at).max(0) as f32 / 86_400.0;
    1.0 + RECENCY_WEIGHT * 0.5f32.powf(age_days / RECENCY_HALF_LIFE_DAYS)
}

/// Factor applied to the relevance score of a note last used at `used_at`
/// (modified or read, whichever is later), as seen at `now`:
/// `1 - DISUSE_WEIGHT * (1 - 0.5^(d / DISUSE_HALF_LIFE_DAYS))` where `d` is
/// the number of days of disuse beyond [`DISUSE_GRACE_DAYS`].
///
/// It is 1 for a note used in the last 90 days, 0.95 after 270 days, 0.925
/// after 450, and never goes below `1 - DISUSE_WEIGHT` (0.90). A note is
/// never removed from the results by it, only moved behind notes that match
/// about as well and are in use.
pub fn disuse_factor(now: i64, used_at: i64) -> f32 {
    let idle_days = now.saturating_sub(used_at).max(0) as f32 / 86_400.0 - DISUSE_GRACE_DAYS;
    1.0 - DISUSE_WEIGHT * (1.0 - 0.5f32.powf(idle_days.max(0.0) / DISUSE_HALF_LIFE_DAYS))
}

/// The two factors together: what the score of a note last modified at
/// `updated_at` and last used at `used_at` is multiplied by.
///
/// It lies in `[1 - DISUSE_WEIGHT, 1 + RECENCY_WEIGHT]`, that is 0.90 to
/// 1.10: between a note written today and one forgotten for years, age
/// decides only when their scores are within 22 % of each other
/// (1.10 / 0.90). A note that matches clearly better stays ahead whatever
/// the ages.
pub fn use_factor(now: i64, updated_at: i64, used_at: i64) -> f32 {
    recency_factor(now, updated_at) * disuse_factor(now, used_at.max(updated_at))
}

/// Reorders `ranked` (`(item, score, updated_at, used_at)`, any order) by
/// score times [`use_factor`], best first. Equal products keep their order.
/// Nothing is dropped.
fn rerank_by_use<T>(ranked: Vec<(T, f32, i64, i64)>, now: i64) -> Vec<T> {
    let mut boosted: Vec<(T, f32)> = ranked
        .into_iter()
        .map(|(item, score, updated_at, used_at)| (item, score * use_factor(now, updated_at, used_at)))
        .collect();
    boosted.sort_by(|a, b| b.1.total_cmp(&a.1));
    boosted.into_iter().map(|(item, _)| item).collect()
}

/// What [`Service::retrieve`] is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrieveOptions<'a> {
    /// Most results wanted (clamped to `1..=MAX_RESULTS`).
    pub limit: usize,
    /// Token budget of the results (clamped to [`MAX_TOKENS_RANGE`]).
    pub max_tokens: usize,
    /// Linked notes listed for each of the first [`NEIGHBOR_RESULTS`]
    /// results (at most [`MAX_NEIGHBORS`]; 0 for none).
    pub neighbors: usize,
    /// The current time (UNIX seconds), from which ages are counted.
    pub now: i64,
    /// Also look in archived notes, notes replaced by another, and
    /// archived passages.
    pub include_archived: bool,
    /// Only look in this folder and below it (a path of the brain, such as
    /// `Clients/Martin`); empty for the whole brain.
    pub folder: &'a str,
}

impl Default for RetrieveOptions<'_> {
    fn default() -> Self {
        RetrieveOptions {
            limit: 10,
            max_tokens: DEFAULT_MAX_TOKENS,
            neighbors: 0,
            now: memex_core::now(),
            include_archived: false,
            folder: "",
        }
    }
}

/// A note linked to or from a result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Neighbor {
    pub path: String,
    pub title: String,
}

/// One result: the passage of a note that answers the query best.
///
/// The JSON form of this struct is what the budget is counted on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passage {
    pub path: String,
    pub title: String,
    /// Headings above the passage, outermost first, joined with ` > `. The
    /// title of the note is left out when it is the first heading.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub heading: String,
    /// The passage as plain Markdown, with `…` where it was cut.
    pub excerpt: String,
    /// Day the note was last modified (UTC, `YYYY-MM-DD`).
    pub updated: String,
    /// Which side found the note; only told in hybrid mode.
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub matched: Option<MatchKind>,
    /// Notes this one links to, then notes linking to it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Neighbor>,
    /// True for an archived or replaced note, which only a search that
    /// includes archived notes returns.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// True for a pinned note: one the user asked never to forget.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

/// Answer of [`Service::retrieve`].
#[derive(Debug, Clone, Serialize)]
pub struct Retrieval {
    /// `hybrid` when the vectors took part, `keyword` otherwise.
    pub mode: SearchMode,
    pub results: Vec<Passage>,
    /// True when the budget, not the lack of matches or `limit`, ended the
    /// list or shortened its last excerpt.
    pub truncated: bool,
    /// Estimated tokens of `results` ([`estimate_tokens`] of the JSON form
    /// of each result).
    pub tokens: usize,
}

/// Every link of a brain as `(source, note it resolves to)`, whoever may
/// read them: rights are applied by the reader.
type ResolvedLinks = Arc<Vec<(String, String)>>;

/// Resolved links per brain, kept until the brain changes.
///
/// Resolving the links of a large brain means matching each of them against
/// every path, which is too slow to redo for each search. An entry is
/// trusted while both the sequence number of the brain (which also moves
/// when another process writes) and the generation (bumped after every
/// write of this process to files or links) are the ones it was built at.
#[derive(Default)]
pub(crate) struct LinkCache {
    generation: AtomicU64,
    brains: Mutex<HashMap<String, (i64, u64, ResolvedLinks)>>,
}

/// Bumps the generation when dropped, that is once the change is complete.
pub(crate) struct LinksChanging<'a>(&'a LinkCache);

impl Drop for LinksChanging<'_> {
    fn drop(&mut self) {
        self.0.generation.fetch_add(1, Ordering::SeqCst);
    }
}

impl LinkCache {
    /// To hold while files or links of any brain are being changed.
    pub(crate) fn changing(&self) -> LinksChanging<'_> {
        LinksChanging(self)
    }

    /// Moves with every write of this process to files or links.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn forget(&self, brain_id: &str) {
        self.brains.lock().unwrap_or_else(|p| p.into_inner()).remove(brain_id);
    }
}

/// A note that made it into the ranking.
struct Candidate {
    path: String,
    updated_at: i64,
    matched: MatchKind,
    /// Passage the vectors found closest to the query.
    semantic_range: Option<Range<usize>>,
}

fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn date(timestamp: i64) -> String {
    match time::OffsetDateTime::from_unix_timestamp(timestamp) {
        Ok(at) => format!("{:04}-{:02}-{:02}", at.year(), u8::from(at.month()), at.day()),
        Err(_) => String::new(),
    }
}

/// The chunk to show for a note. A note found by its words shows the chunk
/// holding the most different words of the query, then the most
/// occurrences; ties go to the chunk the vectors preferred, then to the
/// first. A note found by meaning only shows the chunk the vectors chose.
fn best_chunk<'a>(
    text: &str,
    chunks: &'a [Chunk],
    terms: &QueryTerms,
    candidate: &Candidate,
) -> Option<(&'a Chunk, TermScan)> {
    let overlap = |chunk: &Chunk| {
        candidate.semantic_range.as_ref().map_or(0, |range| {
            chunk.range.end.min(range.end).saturating_sub(chunk.range.start.max(range.start))
        })
    };
    let by_words = candidate.matched != MatchKind::Semantic;
    let mut best: Option<(&Chunk, TermScan, (usize, usize, usize))> = None;
    for chunk in chunks {
        let scan = terms.scan(&text[chunk.range.clone()]);
        let key = if by_words { (scan.distinct, scan.total, overlap(chunk)) } else { (overlap(chunk), 0, 0) };
        if best.as_ref().is_none_or(|(_, _, held)| key > *held) {
            best = Some((chunk, scan, key));
        }
    }
    best.map(|(chunk, scan, _)| (chunk, scan))
}

/// `passage` cut to an excerpt: whole when short enough, else a window that
/// starts a little before `first_match`.
fn excerpt_of(passage: &str, first_match: Option<usize>) -> String {
    let passage = passage.trim();
    if passage.chars().count() <= EXCERPT_CHARS {
        return passage.to_string();
    }
    let mut start = floor_boundary(passage, first_match.unwrap_or(0).saturating_sub(EXCERPT_LEAD));
    if start > 0 {
        // Do not begin in the middle of a word.
        start += passage[start..].find(char::is_whitespace).unwrap_or(0);
    }
    let window = passage[start..].trim_start();
    let cut = truncate_chars(window, EXCERPT_CHARS);
    if start > 0 {
        format!("…{cut}")
    } else {
        cut
    }
}

impl Service {
    /// The passages that answer `query` best among the notes the principal
    /// can read, within a token budget.
    ///
    /// Notes are ranked by the full-text index and, when semantic search is
    /// available, by the vectors; each ranking is adjusted by
    /// [`use_factor`] and the two are merged by reciprocal rank fusion.
    /// Archived notes and passages take no part unless
    /// `options.include_archived` is set. With `options.folder`, only the
    /// notes of that folder are candidates on either side, so `limit` and
    /// the budget are filled from the folder alone.
    /// The answer says which mode ran. Results are added best first until
    /// `limit` is reached or the next one does not fit in `max_tokens`; an
    /// excerpt that only fits in part is cut.
    ///
    /// Rights are applied before ranking: notes the principal cannot read
    /// are never candidates, and linked notes are listed only when both
    /// ends of the link are readable.
    pub fn retrieve(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        options: &RetrieveOptions,
    ) -> Result<Retrieval> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let limit = options.limit.clamp(1, MAX_RESULTS);
        let budget = options.max_tokens.clamp(MAX_TOKENS_RANGE.0, MAX_TOKENS_RANGE.1);
        let per_result = options.neighbors.min(MAX_NEIGHBORS);
        let embedder = self.semantic.embedder().filter(|_| self.semantic.available());
        let mode = if embedder.is_some() { SearchMode::Hybrid } else { SearchMode::Keyword };

        let candidates =
            self.ranked_candidates(&brain, &access, query, limit, embedder.as_deref(), options)?;
        let neighbors = if per_result > 0 && !candidates.is_empty() {
            let top: Vec<&str> = candidates.iter().take(NEIGHBOR_RESULTS).map(|c| c.path.as_str()).collect();
            self.neighbors(&brain, &access, &top, per_result)?
        } else {
            HashMap::new()
        };

        let terms = QueryTerms::new(query);
        let mut retrieval = Retrieval { mode, results: Vec::new(), truncated: false, tokens: 0 };
        for candidate in &candidates {
            if retrieval.results.len() >= limit {
                break;
            }
            let Some(mut passage) =
                self.passage_of(&brain, &access, candidate, &terms, options.include_archived)
            else {
                continue;
            };
            passage.matched = (mode == SearchMode::Hybrid).then_some(candidate.matched);
            if retrieval.results.len() < NEIGHBOR_RESULTS {
                passage.links = neighbors.get(&candidate.path).cloned().unwrap_or_default();
            }
            let remaining = budget - retrieval.tokens;
            let Some(cost) = fit(&mut passage, remaining) else {
                retrieval.truncated = true;
                break;
            };
            let cut = cost.cut;
            retrieval.tokens += cost.tokens;
            retrieval.results.push(passage);
            if cut {
                retrieval.truncated = true;
                break;
            }
        }
        Ok(retrieval)
    }

    /// Readable notes matching `query`, best first.
    fn ranked_candidates(
        &self,
        brain: &Brain,
        access: &Access,
        query: &str,
        limit: usize,
        embedder: Option<&dyn memex_embed::Embedder>,
        options: &RetrieveOptions,
    ) -> Result<Vec<Candidate>> {
        // More candidates than results: recency and fusion both reorder,
        // and a note that disappeared meanwhile must not cost a result.
        let depth = (limit * 3).clamp(30, 150);
        let scope = if options.include_archived { Scope::All } else { Scope::Live };
        let folder = crate::archive::search_folder(options.folder)?;
        let keyword =
            self.index(brain)?.search_ranked_in(scope.within(folder.as_str()), query, depth, &|path| {
                access.can_read(path)
            })?;
        let semantic = match embedder {
            Some(embedder) => {
                let allow = self.searchable(brain, access, options.include_archived, folder.as_str())?;
                self.semantic_ranked(brain, &allow, embedder, query, depth)?
            }
            None => Vec::new(),
        };
        let paths: Vec<&str> =
            keyword.iter().map(|h| h.path.as_str()).chain(semantic.iter().map(|h| h.0.as_str())).collect();
        // Notes gone since they were indexed have no date and are dropped.
        let times = self.store.file_times(&brain.id, &paths)?;
        // A note was last used when it was last modified or, if later and
        // known, last read.
        let reads = self.reads_of(brain, Some(&paths))?;
        let dated = |path: &str, score: f32| {
            let updated_at = *times.get(path)?;
            let used_at = reads.get(path).map_or(updated_at, |(read_at, _)| updated_at.max(*read_at));
            Some((path.to_string(), score, updated_at, used_at))
        };
        let keyword =
            rerank_by_use(keyword.iter().filter_map(|h| dated(&h.path, h.score)).collect(), options.now);
        let ranges: HashMap<&str, &Range<usize>> = semantic.iter().map(|h| (h.0.as_str(), &h.2)).collect();
        let semantic = rerank_by_use(semantic.iter().filter_map(|h| dated(&h.0, h.1)).collect(), options.now);

        let fused = reciprocal_rank_fusion(&[keyword.as_slice(), semantic.as_slice()], RRF_K);
        Ok(fused
            .into_iter()
            .filter_map(|entry| {
                let matched = match (entry.ranks[0], entry.ranks[1]) {
                    (Some(_), Some(_)) => MatchKind::Both,
                    (Some(_), None) => MatchKind::Keyword,
                    (None, _) => MatchKind::Semantic,
                };
                Some(Candidate {
                    updated_at: *times.get(&entry.key)?,
                    semantic_range: ranges.get(entry.key.as_str()).map(|range| (*range).clone()),
                    path: entry.key,
                    matched,
                })
            })
            .collect())
    }

    /// Reads a candidate and picks its passage. `None` when the note cannot
    /// be read any more.
    fn passage_of(
        &self,
        brain: &Brain,
        access: &Access,
        candidate: &Candidate,
        terms: &QueryTerms,
        include_archived: bool,
    ) -> Option<Passage> {
        // Candidates were filtered already; this check is what guarantees
        // that no excerpt is ever cut from a note the caller cannot read.
        if !access.can_read(&candidate.path) {
            return None;
        }
        let bytes = self.vault(brain).ok()?.read(&NotePath::parse(&candidate.path).ok()?).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        // Archived passages are shown only to who asked for them, and only
        // for a note found by its words: the vectors know the visible text
        // alone, and their ranges are counted in it.
        let whole = include_archived && candidate.matched != MatchKind::Semantic;
        let state = memex_archive::note_state(&text);
        let archived = include_archived && state.shelved();
        let text = if whole { text } else { crate::archive::searchable_text(&candidate.path, text) };
        let text = &text[..floor_boundary(&text, MAX_TEXT_BYTES)];
        let title = links::title_of(&candidate.path, text);
        let chunks = chunk_markdown(text, &NoteContext::default(), &ChunkOptions::default());
        let (chunk, scan) = best_chunk(text, &chunks, terms, candidate)?;
        let heading: Vec<&str> = chunk
            .headings
            .iter()
            .map(|h| h.trim())
            .enumerate()
            .filter(|(i, h)| !(*i == 0 && h.eq_ignore_ascii_case(title.trim())))
            .map(|(_, h)| h)
            .collect();
        Some(Passage {
            path: candidate.path.clone(),
            heading: heading.join(" > "),
            excerpt: excerpt_of(&text[chunk.range.clone()], scan.first),
            updated: date(candidate.updated_at),
            matched: None,
            links: Vec::new(),
            title,
            archived,
            // Front matter means nothing in a file that is not a note.
            pinned: state.pinned && candidate.path.to_ascii_lowercase().ends_with(".md"),
        })
    }

    /// The resolved links of `brain`, from the cache when it is current.
    fn resolved_links(&self, brain: &Brain) -> Result<ResolvedLinks> {
        let cache = &self.links;
        let generation = cache.generation.load(Ordering::SeqCst);
        if let Some((seq, built_at, links)) =
            cache.brains.lock().unwrap_or_else(|p| p.into_inner()).get(&brain.id)
        {
            if *seq == brain.seq && *built_at == generation {
                return Ok(links.clone());
            }
        }
        let files = self.store.list_files(&brain.id)?;
        // Resolved against every file, so that a link means the same thing
        // for everyone.
        let resolver = Resolver::new(files.iter().map(|f| f.path.as_str()));
        let links: Vec<(String, String)> = self
            .store
            .all_links(&brain.id)?
            .into_iter()
            .filter_map(|(src, target)| {
                let dst = resolver.resolve(&src, &target).filter(|dst| *dst != src)?;
                Some((src, dst))
            })
            .collect();
        let links = Arc::new(links);
        // Stored under the generation read before the database was: if a
        // write completed meanwhile, the entry is already out of date and
        // will not be trusted.
        cache
            .brains
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(brain.id.clone(), (brain.seq, generation, links.clone()));
        Ok(links)
    }

    /// The links of `brain` as `access` resolves them: among the files it
    /// can read, as if the others did not exist. A hidden file that would
    /// win the resolution must not make a link to a readable note vanish,
    /// which would tell that the hidden file exists. The cache holds the
    /// links resolved among all files; it serves whoever reads them all.
    fn resolved_links_for(&self, brain: &Brain, access: &Access) -> Result<ResolvedLinks> {
        let mut files = self.store.list_files(&brain.id)?;
        let all = files.len();
        files.retain(|f| access.can_read(&f.path));
        if files.len() == all {
            return self.resolved_links(brain);
        }
        let resolver = Resolver::new(files.iter().map(|f| f.path.as_str()));
        let links = self
            .store
            .all_links(&brain.id)?
            .into_iter()
            .filter(|(src, _)| access.can_read(src))
            .filter_map(|(src, target)| {
                let dst = resolver.resolve(&src, &target).filter(|dst| *dst != src)?;
                Some((src, dst))
            })
            .collect();
        Ok(Arc::new(links))
    }

    /// For each of `paths`, up to `per_note` readable notes it links to
    /// (first) or that link to it, each group sorted by path.
    fn neighbors(
        &self,
        brain: &Brain,
        access: &Access,
        paths: &[&str],
        per_note: usize,
    ) -> Result<HashMap<String, Vec<Neighbor>>> {
        let links = self.resolved_links_for(brain, access)?;
        let index = self.index(brain)?;
        let mut out = HashMap::new();
        for path in paths.iter().filter(|path| access.can_read(path)) {
            // A link is shown only when the caller can read both of its
            // ends: one to a hidden note looks like no link at all.
            let mut outgoing: Vec<&str> = links
                .iter()
                .filter(|(src, dst)| src == path && access.can_read(dst))
                .map(|(_, dst)| dst.as_str())
                .collect();
            let mut incoming: Vec<&str> = links
                .iter()
                .filter(|(src, dst)| dst == path && access.can_read(src))
                .map(|(src, _)| src.as_str())
                .collect();
            outgoing.sort_unstable();
            incoming.sort_unstable();
            let mut linked: Vec<&str> = Vec::new();
            for other in outgoing.into_iter().chain(incoming) {
                if !linked.contains(&other) {
                    linked.push(other);
                }
            }
            linked.truncate(per_note);
            let listed: Vec<Neighbor> = linked
                .into_iter()
                .map(|other| Neighbor {
                    title: index
                        .title(other)
                        .ok()
                        .flatten()
                        .filter(|title| !title.is_empty())
                        .unwrap_or_else(|| links::title_of(other, "")),
                    path: other.to_string(),
                })
                .collect();
            if !listed.is_empty() {
                out.insert(path.to_string(), listed);
            }
        }
        Ok(out)
    }
}

/// What a result costs once it fits.
struct Cost {
    tokens: usize,
    /// The excerpt was shortened to make it fit.
    cut: bool,
}

fn cost_of(passage: &Passage) -> usize {
    estimate_tokens(&serde_json::to_string(passage).unwrap_or_default())
}

/// Makes `passage` fit in `remaining` tokens: its linked notes go first,
/// then its excerpt is shortened. `None` when even a minimal excerpt does
/// not fit.
fn fit(passage: &mut Passage, remaining: usize) -> Option<Cost> {
    let mut tokens = cost_of(passage);
    let mut cut = false;
    if tokens > remaining && !passage.links.is_empty() {
        passage.links.clear();
        tokens = cost_of(passage);
    }
    while tokens > remaining {
        // Four characters per token, plus the ellipsis; escaping can make
        // the JSON longer than the text, hence the loop.
        let excess = (tokens - remaining) * 4 + 1;
        let keep = passage.excerpt.chars().count().checked_sub(excess).filter(|k| *k >= MIN_EXCERPT_CHARS)?;
        let end = passage.excerpt.char_indices().nth(keep).map_or(passage.excerpt.len(), |(i, _)| i);
        passage.excerpt.truncate(end);
        let trimmed = passage.excerpt.trim_end().len();
        passage.excerpt.truncate(trimmed);
        passage.excerpt.push('…');
        cut = true;
        tokens = cost_of(passage);
    }
    Some(Cost { tokens, cut })
}

#[cfg(test)]
mod tests;
