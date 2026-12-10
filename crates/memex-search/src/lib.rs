//! Full-text search for Memex brains, plus Markdown link/tag extraction.
//!
//! [`SearchIndex`] wraps a [tantivy](https://docs.rs/tantivy) index stored in
//! one directory per brain. The [`links`] module holds the pure Markdown
//! helpers (titles, wiki links, tags, front matter, link resolution).

pub mod links;

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use memex_core::{Error, Result};
use memex_crypt::directory::EncryptedDirectory;
use memex_crypt::stream::StreamKey;
use serde::Serialize;
use tantivy::collector::{DocSetCollector, TopDocs};
use tantivy::directory::{Directory, MmapDirectory};
use tantivy::query::{BooleanQuery, BoostQuery, ConstScoreQuery, PhraseQuery, Query, RegexQuery, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, STORED, STRING,
};
use tantivy::tokenizer::{
    AsciiFoldingFilter, LowerCaser, RemoveLongFilter, SimpleTokenizer, TextAnalyzer, TokenStream,
};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, TantivyError, Term};

/// File of an encrypted index holding [`KEY_CHECK_VALUE`] under its key.
const KEY_CHECK: &str = "memex.key";
const KEY_CHECK_VALUE: &[u8] = b"memex search index";
/// Empty file marking an encrypted index that must be rebuilt.
const REBUILD_MARK: &str = "memex.rebuild";

/// Name of the registered analyzer. Bump the suffix whenever the analysis
/// chain or the schema changes: the schema mismatch triggers a rebuild.
const TOKENIZER: &str = "memex_fold_v4";
/// Indexed (and stored) body is capped to keep huge files from bloating the
/// index, and the time spent on one note bounded: beyond its first megabyte
/// a note is stored and synced, not searched. Links are read from the same
/// part of it (see [`links::extract_links`]).
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Tokens longer than this are neither indexed nor searched.
const MAX_TOKEN_BYTES: usize = 64;
/// Maximum number of query clauses taken from the user input.
const MAX_CLAUSES: usize = 32;
/// Approximate snippet length, in characters.
const SNIPPET_CHARS: usize = 160;
/// How much context (in bytes) is kept before the first match in a snippet.
const SNIPPET_LEAD: usize = 48;
/// Heap budget of the single-threaded index writer.
const WRITER_HEAP_BYTES: usize = 30_000_000;

const TITLE_BOOST: f32 = 4.0;
const TAGS_BOOST: f32 = 2.0;
const PATH_BOOST: f32 = 1.5;

/// One ranked note, without an excerpt (see [`SearchIndex::search_ranked`]).
#[derive(Debug, Clone, PartialEq)]
pub struct RankedHit {
    /// Brain-relative path of the document.
    pub path: String,
    /// Human title (see [`links::title_of`]). Plain text, not escaped.
    pub title: String,
    /// BM25 relevance score (higher is better).
    pub score: f32,
}

/// One search result.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// Brain-relative path of the document.
    pub path: String,
    /// Human title (see [`links::title_of`]). Plain text, not escaped.
    pub title: String,
    /// HTML-safe excerpt: matches are wrapped in `<mark>…</mark>`, everything
    /// else is HTML-escaped.
    pub snippet: String,
    /// Relevance score (higher is better).
    pub score: f32,
}

/// Which notes and passages a search looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// What is in use: archived notes, notes replaced by another and
    /// archived passages are left out.
    #[default]
    Live,
    /// Everything, archived or not.
    All,
}

/// Where a search looks: a [`Scope`], and optionally one folder of the
/// brain with everything below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Within<'a> {
    pub scope: Scope,
    /// Normalized path of a folder (`Clients/Martin`); empty for the whole
    /// brain. Compared segment by segment and case-sensitively, like paths
    /// themselves: `a/b` holds `a/b/c.md` and neither `a/bc/x.md` nor
    /// `A/b/c.md`.
    pub folder: &'a str,
}

impl Scope {
    /// This scope, restricted to `folder` and what is below it.
    pub fn within(self, folder: &str) -> Within<'_> {
        Within { scope: self, folder }
    }
}

impl From<Scope> for Within<'_> {
    fn from(scope: Scope) -> Self {
        Within { scope, folder: "" }
    }
}

/// The folders `path` is in, outermost first: `a` and `a/b` for
/// `a/b/c.md`, none for a file at the root.
fn ancestor_folders(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(slash, _)| &path[..slash])
}

/// Terms of the `scope` field. A note is one document holding both
/// [`SCOPE_LIVE`] and [`SCOPE_ALL`]; an archived note is one document
/// without [`SCOPE_LIVE`]; a note with archived passages is two documents,
/// one of its visible text and one of the whole of it.
const SCOPE_LIVE: &str = "live";
const SCOPE_ALL: &str = "all";
/// On the document of a note archived, or replaced, as a whole.
const SCOPE_ARCHIVED: &str = "archived";
/// On one document of a pinned note, beside its other terms.
const SCOPE_PINNED: &str = "pinned";

#[derive(Clone, Copy)]
struct Fields {
    path: Field,
    path_text: Field,
    title: Field,
    tags: Field,
    body: Field,
    scope: Field,
    /// One term per folder the document is in (see [`ancestor_folders`]),
    /// so that a search restricted to a folder is a term lookup.
    folder: Field,
}

impl Fields {
    /// Searchable fields with their score boost.
    fn searchable(&self) -> [(Field, f32); 4] {
        [(self.title, TITLE_BOOST), (self.tags, TAGS_BOOST), (self.path_text, PATH_BOOST), (self.body, 1.0)]
    }
}

fn build_schema() -> (Schema, Fields) {
    let indexing = TextFieldIndexing::default()
        .set_tokenizer(TOKENIZER)
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let text = TextOptions::default().set_indexing_options(indexing);
    let mut builder = Schema::builder();
    let fields = Fields {
        path: builder.add_text_field("path", STRING | STORED),
        path_text: builder.add_text_field("path_text", text.clone()),
        title: builder.add_text_field("title", text.clone().set_stored()),
        tags: builder.add_text_field("tags", text.clone()),
        body: builder.add_text_field("body", text.set_stored()),
        scope: builder.add_text_field("scope", STRING),
        folder: builder.add_text_field("folder", STRING),
    };
    (builder.build(), fields)
}

/// Lowercase + ASCII folding, no stemming, no stop words.
fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(MAX_TOKEN_BYTES))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .build()
}

fn internal(err: impl std::fmt::Display) -> Error {
    Error::internal(format!("search index: {err}"))
}

/// Why opening the on-disk index failed.
enum OpenError {
    /// The index content is unusable: wiping and recreating it may help.
    Rebuild(Error),
    /// Environmental failure (I/O, index locked by another writer): wiping
    /// would destroy a possibly healthy index for nothing.
    Fatal(Error),
}

/// Full-text index of one brain, stored in a directory.
///
/// `SearchIndex` is `Send + Sync`: share it behind an `Arc`. Writes are
/// serialized by an internal mutex; searches never block on writes.
///
/// Opening an index only prepares it for searches. Its writer, which owns
/// threads, a memory budget and the lock of the directory, is made by the
/// first write and can be given back with
/// [`SearchIndex::release_idle_writer`]: an index that is only searched
/// never has one.
pub struct SearchIndex {
    index: Index,
    reader: IndexReader,
    writer: Mutex<WriterSlot>,
    fields: Fields,
}

struct WriterSlot {
    writer: Option<IndexWriter>,
    /// When the writer last committed.
    used: Instant,
}

impl SearchIndex {
    /// Opens or creates the index in `dir`.
    ///
    /// If the on-disk index is unreadable or has an outdated schema, it is
    /// wiped and recreated empty, and marked: the caller is expected to
    /// re-feed it (see [`needs_rebuild`]).
    pub fn open(dir: &Path) -> Result<SearchIndex> {
        std::fs::create_dir_all(dir).map_err(internal)?;
        match Self::try_open(dir) {
            Ok(index) => Ok(index),
            Err(OpenError::Fatal(err)) => Err(err),
            Err(OpenError::Rebuild(_)) => {
                wipe_dir(dir)?;
                // Empty until the caller has fed it again (see `needs_rebuild`).
                std::fs::write(dir.join(REBUILD_MARK), b"").map_err(internal)?;
                Self::try_open(dir).map_err(|err| match err {
                    OpenError::Rebuild(e) | OpenError::Fatal(e) => e,
                })
            }
        }
    }

    /// Opens or creates the index in a caller-supplied tantivy directory
    /// (for instance one that encrypts what it stores). Unlike
    /// [`SearchIndex::open`], an unusable index is reported, not wiped.
    pub fn open_in(directory: impl Into<Box<dyn Directory>>) -> Result<SearchIndex> {
        Self::try_open_in(directory.into()).map_err(|err| match err {
            OpenError::Rebuild(e) | OpenError::Fatal(e) => e,
        })
    }

    /// Opens or creates the index of an encrypted brain in `dir`: every
    /// file of the index is encrypted under `key`.
    ///
    /// Nothing is ever wiped on the word of a key that might be the wrong
    /// one. The directory holds a small value encrypted under the key of
    /// the index: a key that does not open it is refused and the files are
    /// left alone. Only when the key is proven right and the index still
    /// does not open (damaged, or written with an older schema) is it
    /// recreated empty, as [`SearchIndex::open`] does. An index created
    /// empty is marked (see [`needs_rebuild`]) until the caller has fed it.
    pub fn open_encrypted(dir: &Path, key: StreamKey) -> Result<SearchIndex> {
        std::fs::create_dir_all(dir).map_err(internal)?;
        let directory =
            || MmapDirectory::open(dir).map(|d| EncryptedDirectory::new(d, key.clone())).map_err(internal);
        let wrong_key = || Error::undecryptable("the search index");
        let check = Path::new(KEY_CHECK);
        let create_check = |directory: &EncryptedDirectory| -> Result<()> {
            std::fs::write(dir.join(REBUILD_MARK), b"").map_err(internal)?;
            directory.atomic_write(check, KEY_CHECK_VALUE).map_err(internal)
        };
        let encrypted = directory()?;
        if dir.join(KEY_CHECK).exists() {
            if !encrypted.atomic_read(check).is_ok_and(|value| value == KEY_CHECK_VALUE) {
                return Err(wrong_key());
            }
        } else {
            let holds_something = std::fs::read_dir(dir)
                .map_err(internal)?
                .filter_map(|entry| entry.ok())
                .any(|entry| entry.file_name() != REBUILD_MARK);
            // Files without their key check: not ours to judge.
            if holds_something {
                return Err(wrong_key());
            }
            create_check(&encrypted)?;
        }
        match Self::try_open_in(Box::new(encrypted)) {
            Ok(index) => Ok(index),
            Err(OpenError::Fatal(err)) => Err(err),
            Err(OpenError::Rebuild(_)) => {
                wipe_dir(dir)?;
                let encrypted = directory()?;
                create_check(&encrypted)?;
                Self::try_open_in(Box::new(encrypted)).map_err(|err| match err {
                    OpenError::Rebuild(e) | OpenError::Fatal(e) => e,
                })
            }
        }
    }

    fn try_open(dir: &Path) -> std::result::Result<SearchIndex, OpenError> {
        let directory = MmapDirectory::open(dir).map_err(|e| OpenError::Fatal(internal(e)))?;
        Self::try_open_in(Box::new(directory))
    }

    fn try_open_in(directory: Box<dyn Directory>) -> std::result::Result<SearchIndex, OpenError> {
        let rebuild = |err: TantivyError| OpenError::Rebuild(internal(err));
        let (schema, fields) = build_schema();
        let index = Index::builder().schema(schema).open_or_create(directory).map_err(rebuild)?;
        index.tokenizers().register(TOKENIZER, analyzer());
        let reader =
            index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into().map_err(rebuild)?;
        let writer = Mutex::new(WriterSlot { writer: None, used: Instant::now() });
        Ok(SearchIndex { index, reader, writer, fields })
    }

    /// True while the index holds a writer.
    pub fn has_writer(&self) -> bool {
        self.writer.lock().unwrap_or_else(|p| p.into_inner()).writer.is_some()
    }

    /// Gives back the writer when nothing was written for `idle`: its
    /// threads end, its memory and the lock of the directory are released.
    /// The next write makes a new one. Returns whether a writer was
    /// released; does nothing while a write is in progress.
    pub fn release_idle_writer(&self, idle: Duration) -> bool {
        let released = match self.writer.try_lock() {
            Ok(mut slot) if slot.used.elapsed() >= idle => slot.writer.take(),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().writer.take(),
            _ => None,
        };
        // Dropped here, outside the lock: it joins its threads.
        released.is_some()
    }

    /// Number of indexed documents. A note with archived passages counts
    /// for two.
    pub fn len(&self) -> usize {
        usize::try_from(self.reader.searcher().num_docs()).unwrap_or(usize::MAX)
    }

    /// True when no document is indexed.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds or replaces the document for `path` and commits; the change is
    /// visible to the next [`SearchIndex::search`] call.
    pub fn upsert(&self, path: &str, content: &str) -> Result<()> {
        self.write(|writer| self.put(writer, path, content))
    }

    /// Adds or replaces many `(path, content)` documents with a single commit
    /// (used for a full reindex).
    pub fn upsert_many(&self, docs: &[(String, String)]) -> Result<()> {
        self.write(|writer| docs.iter().try_for_each(|(path, content)| self.put(writer, path, content)))
    }

    /// Removes the document for `path` (a no-op when it is not indexed).
    pub fn remove(&self, path: &str) -> Result<()> {
        self.write(|writer| {
            writer.delete_term(Term::from_field_text(self.fields.path, path));
            Ok(())
        })
    }

    /// Removes every document.
    pub fn clear(&self) -> Result<()> {
        self.write(|writer| writer.delete_all_documents().map(|_| ()))
    }

    /// Searches title, body, path and tags.
    ///
    /// The query is free text and never yields a parse error: words are
    /// combined with AND, the last word is matched as a prefix
    /// (search-as-you-type) and `"quoted phrases"` match consecutive words.
    /// An empty query returns no hit.
    ///
    /// `allow` is a permission filter on the path: hits for which it returns
    /// false are dropped without reducing the number of results (the index is
    /// paged through until `limit` allowed hits are found or it is exhausted).
    ///
    /// Archived notes and passages are left out: see [`SearchIndex::search_in`].
    pub fn search(&self, query: &str, limit: usize, allow: &dyn Fn(&str) -> bool) -> Result<Vec<Hit>> {
        self.search_in(Scope::Live, query, limit, allow)
    }

    /// [`SearchIndex::search`] in the given scope. With [`Scope::Live`] a
    /// note matches by its visible text only, and the excerpt is cut from
    /// it; with [`Scope::All`] archived notes and passages match too.
    ///
    /// A [`Within`] with a folder restricts the query itself to the notes
    /// of that folder: the best `limit` of them are returned however many
    /// notes outside of it match better.
    pub fn search_in<'a>(
        &self,
        within: impl Into<Within<'a>>,
        query: &str,
        limit: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Hit>> {
        let clauses = parse_query(query);
        let matcher = Matcher::new(&clauses);
        self.collect(within.into(), &clauses, limit, allow, |path, score, doc| Hit {
            path: path.to_string(),
            title: self.stored(doc, self.fields.title).to_string(),
            snippet: make_snippet(self.stored(doc, self.fields.body), &matcher),
            score,
        })
    }

    /// Like [`SearchIndex::search`], without building excerpts: the ranking
    /// only. Callers that pick their own passages use this.
    pub fn search_ranked(
        &self,
        query: &str,
        limit: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<RankedHit>> {
        self.search_ranked_in(Scope::Live, query, limit, allow)
    }

    /// [`SearchIndex::search_ranked`] in the given scope and folder (see
    /// [`SearchIndex::search_in`]).
    pub fn search_ranked_in<'a>(
        &self,
        within: impl Into<Within<'a>>,
        query: &str,
        limit: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<RankedHit>> {
        self.collect(within.into(), &parse_query(query), limit, allow, |path, score, doc| RankedHit {
            path: path.to_string(),
            title: self.stored(doc, self.fields.title).to_string(),
            score,
        })
    }

    /// Indexed title of the document at `path`, if it is indexed.
    pub fn title(&self, path: &str) -> Result<Option<String>> {
        let searcher = self.reader.searcher();
        let query = TermQuery::new(Term::from_field_text(self.fields.path, path), IndexRecordOption::Basic);
        let top = searcher.search(&query, &TopDocs::with_limit(1).order_by_score()).map_err(internal)?;
        let Some((_, address)) = top.into_iter().next() else { return Ok(None) };
        let doc: TantivyDocument = searcher.doc(address).map_err(internal)?;
        Ok(Some(self.stored(&doc, self.fields.title).to_string()))
    }

    /// Paths of the notes archived, or replaced by another, as a whole.
    pub fn archived_paths(&self) -> Result<Vec<String>> {
        self.paths_marked(SCOPE_ARCHIVED)
    }

    /// Paths of the pinned notes.
    pub fn pinned_paths(&self) -> Result<Vec<String>> {
        self.paths_marked(SCOPE_PINNED)
    }

    fn paths_marked(&self, mark: &str) -> Result<Vec<String>> {
        let searcher = self.reader.searcher();
        let term = Term::from_field_text(self.fields.scope, mark);
        let query = TermQuery::new(term, IndexRecordOption::Basic);
        let found = searcher.search(&query, &DocSetCollector).map_err(internal)?;
        let mut paths = Vec::with_capacity(found.len());
        for address in found {
            let doc: TantivyDocument = searcher.doc(address).map_err(internal)?;
            paths.push(self.stored(&doc, self.fields.path).to_string());
        }
        Ok(paths)
    }

    fn stored<'a>(&self, doc: &'a TantivyDocument, field: Field) -> &'a str {
        doc.get_first(field).and_then(|v| v.as_str()).unwrap_or_default()
    }

    /// Pages through the matches of `clauses`, best first, until `limit`
    /// allowed documents were turned into results.
    fn collect<T>(
        &self,
        within: Within<'_>,
        clauses: &[Clause],
        limit: usize,
        allow: &dyn Fn(&str) -> bool,
        make: impl Fn(&str, f32, &TantivyDocument) -> T,
    ) -> Result<Vec<T>> {
        if limit == 0 || clauses.is_empty() {
            return Ok(Vec::new());
        }
        let tantivy_query = self.build_query(within, clauses);
        let searcher = self.reader.searcher();

        let mut hits = Vec::new();
        let mut offset = 0usize;
        let mut page = limit.saturating_mul(2).clamp(20, 1000);
        loop {
            let collector = TopDocs::with_limit(page).and_offset(offset).order_by_score();
            let top = searcher.search(&tantivy_query, &collector).map_err(internal)?;
            let fetched = top.len();
            for (score, address) in top {
                let doc: TantivyDocument = searcher.doc(address).map_err(internal)?;
                let Some(path) = doc.get_first(self.fields.path).and_then(|v| v.as_str()) else {
                    continue;
                };
                if !allow(path) {
                    continue;
                }
                hits.push(make(path, score, &doc));
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
            if fetched < page {
                return Ok(hits);
            }
            offset += fetched;
            page = page.saturating_mul(2).min(10_000);
        }
    }

    /// Runs `ops` on the writer, commits and reloads the reader. On failure
    /// the pending operations are rolled back.
    fn write(&self, ops: impl FnOnce(&IndexWriter) -> tantivy::Result<()>) -> Result<()> {
        let mut slot = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        slot.used = Instant::now();
        let writer = match &mut slot.writer {
            Some(writer) => writer,
            // Fails when another writer holds the lock of the directory.
            empty => {
                empty.insert(self.index.writer_with_num_threads(1, WRITER_HEAP_BYTES).map_err(internal)?)
            }
        };
        let outcome = ops(writer).and_then(|()| writer.commit().map(|_| ()));
        if let Err(err) = outcome {
            // Best effort: the original error is the one worth reporting.
            let _ = writer.rollback();
            return Err(internal(err));
        }
        self.reader.reload().map_err(internal)
    }

    fn put(&self, writer: &IndexWriter, path: &str, content: &str) -> tantivy::Result<()> {
        let f = &self.fields;
        let document = |body: &str, scopes: &[&str]| {
            // Cut after the archived state was read, so that a marker
            // beyond the cap still closes its passage.
            let body = truncate_at_char_boundary(body, MAX_BODY_BYTES);
            let mut doc = TantivyDocument::default();
            doc.add_text(f.path, path);
            doc.add_text(f.path_text, path);
            doc.add_text(f.title, links::title_of(path, body));
            doc.add_text(f.tags, links::extract_tags(body).join(" "));
            doc.add_text(f.body, body);
            for scope in scopes {
                doc.add_text(f.scope, scope);
            }
            for folder in ancestor_folders(path) {
                doc.add_text(f.folder, folder);
            }
            doc
        };
        writer.delete_term(Term::from_field_text(f.path, path));
        // The archived state is a matter of Markdown notes only.
        let lower = path.to_ascii_lowercase();
        if !(lower.ends_with(".md") || lower.ends_with(".markdown")) {
            return writer.add_document(document(content, &[SCOPE_LIVE, SCOPE_ALL])).map(|_| ());
        }
        let body = content;
        let state = memex_archive::note_state(body);
        // The pin is one more term of the document of the whole note.
        let whole = |scopes: &[&'static str]| {
            let mut scopes = scopes.to_vec();
            if state.pinned {
                scopes.push(SCOPE_PINNED);
            }
            document(body, &scopes)
        };
        if state.shelved() {
            return writer.add_document(whole(&[SCOPE_ALL, SCOPE_ARCHIVED])).map(|_| ());
        }
        match memex_archive::visible(body) {
            std::borrow::Cow::Borrowed(_) => writer.add_document(whole(&[SCOPE_LIVE, SCOPE_ALL])).map(|_| ()),
            std::borrow::Cow::Owned(visible) => {
                writer.add_document(document(&visible, &[SCOPE_LIVE]))?;
                writer.add_document(whole(&[SCOPE_ALL])).map(|_| ())
            }
        }
    }

    fn build_query(&self, within: Within<'_>, clauses: &[Clause]) -> Box<dyn Query> {
        let mut all: Vec<Box<dyn Query>> = clauses.iter().map(|clause| self.clause_query(clause)).collect();
        let scope = match within.scope {
            Scope::Live => SCOPE_LIVE,
            Scope::All => SCOPE_ALL,
        };
        // Filters: they must not weigh in the score.
        let mut filter = |field: Field, value: &str| {
            let term = TermQuery::new(Term::from_field_text(field, value), IndexRecordOption::Basic);
            all.push(Box::new(ConstScoreQuery::new(Box::new(term), 0.0)));
        };
        filter(self.fields.scope, scope);
        let folder = within.folder.trim_matches('/');
        if !folder.is_empty() {
            filter(self.fields.folder, folder);
        }
        Box::new(BooleanQuery::intersection(all))
    }

    /// One clause must match in at least one searchable field.
    fn clause_query(&self, clause: &Clause) -> Box<dyn Query> {
        let mut alternatives: Vec<Box<dyn Query>> = Vec::new();
        let mut push = |query: Box<dyn Query>, boost: f32| {
            alternatives.push(Box::new(BoostQuery::new(query, boost)));
        };
        let term_query = |field: Field, word: &str| -> Box<dyn Query> {
            let term = Term::from_field_text(field, word);
            Box::new(TermQuery::new(term, IndexRecordOption::WithFreqs))
        };
        for (field, boost) in self.fields.searchable() {
            match clause {
                Clause::Word(word) => push(term_query(field, word), boost),
                Clause::Prefix(word) => {
                    // The exact term adds a BM25 score on top of the
                    // constant-score prefix match, so full words rank first.
                    push(term_query(field, word), boost);
                    if let Ok(prefix) = RegexQuery::from_pattern(&prefix_pattern(word), field) {
                        push(Box::new(prefix), boost);
                    }
                }
                Clause::Phrase(words) => {
                    let terms = words.iter().map(|w| Term::from_field_text(field, w)).collect::<Vec<_>>();
                    push(Box::new(PhraseQuery::new(terms)), boost);
                }
            }
        }
        Box::new(BooleanQuery::union(alternatives))
    }
}

/// True when the index in `dir` was created empty in place of one that
/// could not be used (damaged, an older schema, or for an encrypted brain
/// no index at all) and has not been fed since: it must be rebuilt from
/// the notes before it is trusted.
pub fn needs_rebuild(dir: &Path) -> bool {
    dir.join(REBUILD_MARK).exists()
}

/// Records that the index in `dir` holds every note again.
pub fn mark_rebuilt(dir: &Path) -> Result<()> {
    match std::fs::remove_file(dir.join(REBUILD_MARK)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(internal(e)),
        _ => Ok(()),
    }
}

/// Asks for the encrypted index in `dir` to be rebuilt the next time its
/// brain is opened. Needs no key.
pub fn request_rebuild(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(internal)?;
    std::fs::write(dir.join(REBUILD_MARK), b"").map_err(internal)
}

/// Removes every entry of `dir` (but not `dir` itself).
fn wipe_dir(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir).map_err(internal)? {
        let path = entry.map_err(internal)?.path();
        let removed = if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        removed.map_err(internal)?;
    }
    Ok(())
}

fn truncate_at_char_boundary(text: &str, max_bytes: usize) -> &str {
    &text[..floor_char_boundary(text, max_bytes)]
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

// ---------------------------------------------------------------------------
// Query parsing
// ---------------------------------------------------------------------------

/// One AND-ed element of a user query. All words are already analyzed
/// (lowercased, ASCII-folded).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Clause {
    /// The word must appear.
    Word(String),
    /// A word starting with this prefix must appear.
    Prefix(String),
    /// These words (at least two) must appear consecutively.
    Phrase(Vec<String>),
}

fn tokenize(analyzer: &mut TextAnalyzer, text: &str) -> Vec<String> {
    let mut stream = analyzer.token_stream(text);
    let mut tokens = Vec::new();
    while stream.advance() {
        tokens.push(stream.token().text.clone());
    }
    tokens
}

/// Turns free text into clauses. Never fails: anything that is not a word
/// character is a separator, and an unbalanced quote is ignored.
fn parse_query(input: &str) -> Vec<Clause> {
    let mut analyzer = analyzer();
    let mut clauses = Vec::new();
    let mut last_is_plain_word = false;
    let parts: Vec<&str> = input.split('"').collect();
    for (i, part) in parts.iter().enumerate() {
        // Odd segments are quoted, provided a closing quote exists.
        let quoted = i % 2 == 1 && i + 1 < parts.len();
        let mut words = tokenize(&mut analyzer, part);
        if words.is_empty() {
            continue;
        }
        if quoted && words.len() > 1 {
            clauses.push(Clause::Phrase(words));
            last_is_plain_word = false;
        } else {
            last_is_plain_word = !quoted;
            clauses.extend(words.drain(..).map(Clause::Word));
        }
    }
    clauses.truncate(MAX_CLAUSES);
    if last_is_plain_word {
        if let Some(Clause::Word(word)) = clauses.pop() {
            clauses.push(Clause::Prefix(word));
        }
    }
    clauses
}

/// Regex matching every term that starts with `word`.
fn prefix_pattern(word: &str) -> String {
    let mut pattern = String::with_capacity(word.len() + 2);
    for c in word.chars() {
        if !c.is_alphanumeric() {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push_str(".*");
    pattern
}

// ---------------------------------------------------------------------------
// Snippets
// ---------------------------------------------------------------------------

/// Decides which body tokens get highlighted.
struct Matcher {
    exact: Vec<String>,
    prefix: Option<String>,
}

impl Matcher {
    fn new(clauses: &[Clause]) -> Matcher {
        let mut matcher = Matcher { exact: Vec::new(), prefix: None };
        for clause in clauses {
            match clause {
                Clause::Word(word) => matcher.exact.push(word.clone()),
                Clause::Prefix(word) => matcher.prefix = Some(word.clone()),
                Clause::Phrase(words) => matcher.exact.extend(words.iter().cloned()),
            }
        }
        matcher
    }

    fn is_match(&self, token: &str) -> bool {
        self.exact.iter().any(|word| word == token)
            || self.prefix.as_deref().is_some_and(|prefix| token.starts_with(prefix))
    }
}

/// The words of a query, for callers that look for them in a text themselves
/// (to choose which passage of a note to show).
pub struct QueryTerms(Matcher);

/// Where and how often the words of a query occur in a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TermScan {
    /// How many different words of the query occur.
    pub distinct: usize,
    /// Total number of occurrences.
    pub total: usize,
    /// Byte offset of the first occurrence.
    pub first: Option<usize>,
}

impl QueryTerms {
    /// Analyzes `query` exactly as [`SearchIndex::search`] does.
    pub fn new(query: &str) -> QueryTerms {
        QueryTerms(Matcher::new(&parse_query(query)))
    }

    /// Looks for the words of the query in `text`.
    pub fn scan(&self, text: &str) -> TermScan {
        let matcher = &self.0;
        // One slot per exact word, plus one for the prefix.
        let mut seen = vec![false; matcher.exact.len() + 1];
        let mut scan = TermScan::default();
        let mut analyzer = analyzer();
        let mut stream = analyzer.token_stream(text);
        while stream.advance() {
            let token = stream.token();
            let slot = matcher.exact.iter().position(|word| *word == token.text).or_else(|| {
                let prefix = matcher.prefix.as_deref()?;
                token.text.starts_with(prefix).then_some(matcher.exact.len())
            });
            if let Some(slot) = slot {
                seen[slot] = true;
                scan.total += 1;
                scan.first.get_or_insert(token.offset_from);
            }
        }
        scan.distinct = seen.iter().filter(|s| **s).count();
        scan
    }
}

/// Appends `text` HTML-escaped, collapsing whitespace runs into one space.
fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            c if c.is_whitespace() => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c if c.is_control() => {}
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// Byte offset where the excerpt starts when the body has no match: the
/// beginning, skipping a leading `# Title` line (already shown as the title)
/// when some text follows it.
fn default_start(body: &str) -> usize {
    let lead = body.len() - body.trim_start().len();
    let rest = &body[lead..];
    if rest.starts_with("# ") {
        if let Some(newline) = rest.find('\n') {
            if !rest[newline..].trim().is_empty() {
                return lead + newline;
            }
        }
    }
    lead
}

/// Builds an HTML-safe excerpt of `content` (front matter stripped) around
/// the first matching token, or from the beginning when nothing matches.
fn make_snippet(content: &str, matcher: &Matcher) -> String {
    let (_, body) = links::split_front_matter(content);
    let mut analyzer = analyzer();

    let first_match = {
        let mut stream = analyzer.token_stream(body);
        let mut found = None;
        while stream.advance() {
            let token = stream.token();
            if matcher.is_match(&token.text) {
                found = Some((token.offset_from, token.offset_to));
                break;
            }
        }
        found
    };

    let (mut start, anchor_end) = match first_match {
        Some((from, to)) if from <= to && to <= body.len() => {
            let mut start = floor_char_boundary(body, from.saturating_sub(SNIPPET_LEAD));
            if start > 0 {
                // Do not begin in the middle of a word.
                if let Some(space) = body[start..from].find(char::is_whitespace) {
                    start += space;
                }
            }
            (start, to)
        }
        _ => (default_start(body), 0),
    };
    start += body[start..].len() - body[start..].trim_start().len();
    // Text was left out before the excerpt (a skipped title does not count).
    let cut_before = first_match.is_some() && !body[..start].trim().is_empty();

    let mut end = body[start..].char_indices().nth(SNIPPET_CHARS).map_or(body.len(), |(i, _)| start + i);
    if end < body.len() {
        // Prefer ending on a word boundary, without cutting the match itself.
        if let Some(space) = body[start..end].rfind(char::is_whitespace) {
            if start + space > anchor_end.max(start) {
                end = start + space;
            }
        }
    }

    let window = &body[start..end];
    let mut out = String::with_capacity(window.len() + 32);
    if cut_before && !window.is_empty() {
        out.push('…');
    }
    let mut cursor = 0;
    let mut stream = analyzer.token_stream(window);
    while stream.advance() {
        let token = stream.token();
        let (from, to) = (token.offset_from, token.offset_to);
        if from < cursor || to < from || to > window.len() {
            continue;
        }
        if !window.is_char_boundary(from) || !window.is_char_boundary(to) {
            continue;
        }
        push_escaped(&mut out, &window[cursor..from]);
        if matcher.is_match(&token.text) {
            out.push_str("<mark>");
            push_escaped(&mut out, &window[from..to]);
            out.push_str("</mark>");
        } else {
            push_escaped(&mut out, &window[from..to]);
        }
        cursor = to;
    }
    push_escaped(&mut out, &window[cursor..]);
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    if end < body.len() && !out.is_empty() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests;
