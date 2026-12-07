//! Semantic search: background indexing, the vector cache and queries.
//!
//! Notes are cut into chunks, each chunk is embedded by a model that runs in
//! this process, and the vectors are stored in SQLite. A query is embedded
//! the same way and compared with every chunk the caller may read.
//!
//! The work to do is never queued: it is the difference between the file
//! index and the `embeddings` table, recomputed at each pass. A crash, a
//! restart or a dropped event therefore cannot lose anything; the next pass
//! finds the same difference again.

use crate::{Event, Service};
use memex_core::{content_hash, Brain, Error, ErrorKind, NotePath, Principal, Result};
use memex_embed::fusion::{reciprocal_rank_fusion, RRF_K};
use memex_embed::{
    chunk_markdown, install, vector, ChunkOptions, Embedder, Manifest, NoteContext, StaticModel,
};
use memex_search::links;
use memex_store::{NewEmbedding, Store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Instance setting: `true` when an administrator enabled semantic search.
pub const SETTING_ENABLED: &str = "semantic_enabled";
/// Instance setting: id of the model to use (the published one when unset).
pub const SETTING_MODEL: &str = "semantic_model";

/// Notes embedded per batch. Between batches the worker checks whether it
/// should stop, and progress becomes visible.
const NOTE_BATCH: usize = 32;
/// Text beyond this is not embedded, like the full-text index.
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Rows read from the database per query when loading a brain's vectors.
const LOAD_PAGE: usize = 2000;
/// How often the idle worker looks at the settings and the model directory,
/// which the `memex model` command changes from another process.
const IDLE_TICK: Duration = Duration::from_secs(30);
/// Delay before retrying after a pass failed.
const RETRY_DELAY: Duration = Duration::from_secs(60);
/// Length of the excerpt of a semantic hit, in characters.
const SNIPPET_CHARS: usize = 300;
/// Longest passage returned as plain text (MCP), in characters.
const EXCERPT_CHARS: usize = 2000;

/// How a search combines the full-text index and the vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    /// Full-text only.
    Keyword,
    /// Vectors only.
    Semantic,
    /// Both, merged by reciprocal rank fusion.
    Hybrid,
}

/// What [`Service::search_within`] is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions<'a> {
    /// Most results wanted (clamped to `1..=100`).
    pub limit: usize,
    /// `None` for hybrid when semantic search is available, keyword
    /// otherwise.
    pub mode: Option<SearchMode>,
    /// Also look in archived notes, notes replaced by another, and
    /// archived passages.
    pub include_archived: bool,
    /// Only look in this folder and below it (a path of the brain, such as
    /// `Clients/Martin`); empty for the whole brain.
    pub folder: &'a str,
}

impl Default for SearchOptions<'_> {
    fn default() -> Self {
        SearchOptions { limit: 20, mode: None, include_archived: false, folder: "" }
    }
}

/// Which side of a hybrid search found a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchKind {
    /// The words of the query occur in the note.
    Keyword,
    /// A passage of the note is close in meaning to the query.
    Semantic,
    /// Both.
    Both,
}

/// One result of [`Service::search_with`].
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    /// Brain-relative path of the note.
    pub path: String,
    /// Title of the note. Plain text, not escaped.
    pub title: String,
    /// HTML-safe excerpt. Keyword matches are wrapped in `<mark>`; a
    /// semantic-only hit shows its best passage without marks.
    pub snippet: String,
    /// Higher is better. The scale depends on the mode: BM25 for keyword,
    /// cosine similarity for semantic, fused rank score for hybrid.
    pub score: f32,
    /// Which side matched.
    #[serde(rename = "match")]
    pub matched: MatchKind,
}

/// Answer of [`Service::search_with`].
#[derive(Debug, Clone, Serialize)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// The mode actually used, which is `keyword` whenever semantic search
    /// is not available, whatever was asked.
    pub mode: SearchMode,
    /// Whether `semantic` and `hybrid` can be used right now.
    pub semantic_available: bool,
}

/// One result of [`Service::semantic_search`].
#[derive(Debug, Clone, Serialize)]
pub struct SemanticHit {
    pub path: String,
    pub title: String,
    /// The passage of the note closest to the query, as plain text.
    pub excerpt: String,
    /// Cosine similarity between the query and that passage.
    pub score: f32,
}

/// The model in use, or the one that would be installed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub dimensions: usize,
    pub size_bytes: u64,
    pub license: String,
}

impl ModelInfo {
    fn of(manifest: &Manifest) -> ModelInfo {
        ModelInfo {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            dimensions: manifest.dimensions,
            size_bytes: manifest.size_bytes(),
            license: manifest.license.clone(),
        }
    }
}

/// Step of a model installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallState {
    Idle,
    Downloading,
    Verifying,
    Failed,
}

/// Progress of the model installation started from the admin interface.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstallStatus {
    pub state: InstallState,
    /// Fraction downloaded, when the size is known.
    pub progress: Option<f32>,
    /// Why the last installation, or loading the installed model, failed.
    pub error: Option<String>,
}

/// What the indexing worker is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexState {
    Idle,
    Indexing,
}

/// How far indexing is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexStatus {
    pub state: IndexState,
    /// Notes whose vectors are up to date.
    pub notes_indexed: usize,
    /// Notes that can be embedded (Markdown and plain text).
    pub notes_total: usize,
    /// Vectors stored for the current model.
    pub chunks: usize,
}

/// Everything the admin interface shows about semantic search.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SemanticStatus {
    pub enabled: bool,
    pub model: Option<ModelInfo>,
    pub installed: bool,
    pub install: InstallStatus,
    pub index: IndexStatus,
}

/// What one indexing pass did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PassReport {
    /// Notes that went through the model.
    pub embedded: usize,
    /// Notes that took the vectors of identical content (moves, copies).
    pub reused: usize,
    /// Notes whose vectors were dropped (deleted or moved away).
    pub removed: usize,
    /// Notes left for later because they changed a moment ago.
    pub deferred: usize,
}

/// Downloads release assets. Implemented by the `memex` binary: this crate
/// has no HTTP client, and tests plug in a local source.
pub trait ModelFetcher: Send + Sync {
    /// Writes the asset called `name` of the running version's release to
    /// `dest`, calling `progress(bytes so far, total if known)` as it goes.
    fn fetch(
        &self,
        name: &str,
        dest: &Path,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<(), String>;
}

/// Tunables of the semantic subsystem.
#[derive(Clone)]
pub struct SemanticConfig {
    /// Quiet time after the last change of a note before it is embedded.
    /// A note being typed is saved every few seconds; embedding each
    /// intermediate version would be wasted work.
    pub debounce: Duration,
    /// Upper bound on the memory held by cached vectors, over all brains.
    pub cache_bytes: usize,
    /// Where the model archive is downloaded from. Without one the model can
    /// only be installed from a local path.
    pub fetcher: Option<Arc<dyn ModelFetcher>>,
    /// The model a download must be: its id names the release asset and
    /// its file hashes are the only ones accepted. Also the model used when
    /// no other was chosen with [`SETTING_MODEL`].
    pub published: Manifest,
    /// Use this embedder instead of a model directory (tests).
    pub embedder: Option<Arc<dyn Embedder>>,
}

impl Default for SemanticConfig {
    fn default() -> Self {
        SemanticConfig {
            debounce: Duration::from_secs(3),
            // Room for about half a million 256-dimension chunks.
            cache_bytes: 512 * 1024 * 1024,
            fetcher: None,
            published: memex_embed::default_model().clone(),
            embedder: None,
        }
    }
}

/// Signals sent to the indexing worker.
enum Signal {
    /// A note changed: look again once it has been quiet for a while.
    Changed,
    /// Something else changed (settings, model, brains): look again now.
    Wake,
}

/// The vectors of one brain, laid out for a linear scan.
struct BrainVectors {
    model: String,
    dim: usize,
    /// Distinct note paths.
    paths: Vec<String>,
    /// Per row: index into `paths` and byte range of the chunk in the note.
    rows: Vec<(u32, u32, u32)>,
    /// Row-major matrix, `rows.len() * dim` values.
    data: Vec<f32>,
}

impl BrainVectors {
    fn bytes(&self) -> usize {
        self.data.len() * 4 + self.rows.len() * 12 + self.paths.iter().map(|p| p.len() + 24).sum::<usize>()
    }
}

#[derive(Default)]
struct Cache {
    /// Brain id → vectors and the tick they were last used at.
    brains: HashMap<String, (Arc<BrainVectors>, u64)>,
    tick: u64,
}

#[derive(Default)]
struct Progress {
    indexing: bool,
    notes_indexed: usize,
    notes_total: usize,
}

/// State of semantic search, owned by the [`Service`].
pub(crate) struct Semantic {
    store: Arc<Store>,
    models_dir: PathBuf,
    config: Mutex<SemanticConfig>,
    /// Mirror of [`SETTING_ENABLED`], so that searches do not query the
    /// database to know whether to fall back to keywords.
    enabled: AtomicBool,
    embedder: RwLock<Option<Arc<dyn Embedder>>>,
    cache: Mutex<Cache>,
    /// Bumped whenever stored vectors change; a load that straddles a bump
    /// is not kept, so the cache never holds stale rows.
    generation: AtomicU64,
    progress: Mutex<Progress>,
    install: Mutex<InstallStatus>,
    /// Why the installed model could not be loaded, if it could not.
    load_error: Mutex<Option<String>>,
    /// `(brain id, path)` → when the note last changed.
    recent: Mutex<HashMap<(String, String), Instant>>,
    /// `(brain id, path, hash)` of notes that cannot be embedded (not
    /// UTF-8). Kept in memory only: retried once after a restart.
    skipped: Mutex<HashSet<(String, String, String)>>,
    /// One pass at a time, whoever asks.
    pass: Mutex<()>,
    signal: Mutex<Option<mpsc::Sender<Signal>>>,
    /// Passes completed, for tests and diagnostics.
    passes: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn embed_error(e: memex_embed::Error) -> Error {
    Error::internal(format!("semantic search: {e}"))
}

/// Paths whose content is prose worth embedding.
fn embeddable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".md", ".markdown", ".txt"].iter().any(|ext| lower.ends_with(ext))
}

/// The title given to the model as context for every chunk of a note: the
/// `title` of the front matter when there is one (the front matter itself
/// is not embedded), else the title shown everywhere else.
fn context_title(path: &str, text: &str) -> String {
    links::front_matter(text)
        .into_iter()
        .find(|(key, value)| key.eq_ignore_ascii_case("title") && !value.trim().is_empty())
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_else(|| links::title_of(path, text))
}

fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// `text` cut to `max` characters, with an ellipsis when something was cut.
pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => {
            let head = &text[..cut];
            // Prefer ending on a word boundary when one is near.
            let cut = head.rfind(char::is_whitespace).filter(|i| *i > cut / 2).unwrap_or(cut);
            format!("{}…", head[..cut].trim_end())
        }
        None => text.to_string(),
    }
}

/// HTML-escapes `text`, collapsing whitespace runs into one space.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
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
    out.truncate(out.trim_end().len());
    out
}

impl Semantic {
    pub(crate) fn new(store: Arc<Store>, data_dir: &Path) -> Semantic {
        let enabled = matches!(store.get_setting(SETTING_ENABLED), Ok(Some(v)) if v == "true");
        Semantic {
            store,
            models_dir: data_dir.join("models"),
            config: Mutex::new(SemanticConfig::default()),
            enabled: AtomicBool::new(enabled),
            embedder: RwLock::new(None),
            cache: Mutex::new(Cache::default()),
            generation: AtomicU64::new(0),
            progress: Mutex::new(Progress::default()),
            install: Mutex::new(InstallStatus { state: InstallState::Idle, progress: None, error: None }),
            load_error: Mutex::new(None),
            recent: Mutex::new(HashMap::new()),
            skipped: Mutex::new(HashSet::new()),
            pass: Mutex::new(()),
            signal: Mutex::new(None),
            passes: AtomicUsize::new(0),
        }
    }

    fn config(&self) -> SemanticConfig {
        lock(&self.config).clone()
    }

    pub(crate) fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        self.embedder.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_embedder(&self, embedder: Option<Arc<dyn Embedder>>) {
        *self.embedder.write().unwrap_or_else(|p| p.into_inner()) = embedder;
        self.invalidate(None);
    }

    pub(crate) fn available(&self) -> bool {
        self.enabled.load(Ordering::SeqCst) && self.embedder().is_some()
    }

    /// Id of the model that should be in use.
    fn active_model_id(&self) -> String {
        self.store
            .get_setting(SETTING_MODEL)
            .ok()
            .flatten()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| self.config().published.id)
    }

    fn send(&self, signal: Signal) {
        if let Some(sender) = lock(&self.signal).as_ref() {
            // A worker that is gone has nothing to be told.
            let _ = sender.send(signal);
        }
    }

    /// Forgets cached vectors: of one brain, or of all of them.
    fn invalidate(&self, brain_id: Option<&str>) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut cache = lock(&self.cache);
        match brain_id {
            Some(id) => {
                cache.brains.remove(id);
            }
            None => cache.brains.clear(),
        }
    }

    /// Brings the in-memory state in line with the settings and the model
    /// directory. Returns true when the embedder in use changed.
    fn refresh(&self) -> bool {
        let enabled = matches!(self.store.get_setting(SETTING_ENABLED), Ok(Some(v)) if v == "true");
        self.enabled.store(enabled, Ordering::SeqCst);
        let current = self.embedder();
        if !enabled {
            // Dropping the model returns its memory; vectors stay on disk.
            if current.is_some() {
                self.set_embedder(None);
            }
            return current.is_some();
        }
        if let Some(fixed) = self.config().embedder {
            let same = current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &fixed));
            if !same {
                self.set_embedder(Some(fixed));
            }
            return !same;
        }
        let wanted = self.active_model_id();
        let on_disk = install::installed(&self.models_dir, &wanted).is_some();
        match (&current, on_disk) {
            (Some(current), true) if current.id() == wanted => false,
            (None, false) => false,
            (Some(_), false) => {
                self.set_embedder(None);
                true
            }
            (_, true) => match StaticModel::load(&install::model_dir(&self.models_dir, &wanted)) {
                Ok(model) => {
                    tracing::info!("semantic search: model {wanted} loaded");
                    *lock(&self.load_error) = None;
                    self.set_embedder(Some(Arc::new(model)));
                    true
                }
                Err(e) => {
                    tracing::warn!("semantic search: cannot load model {wanted}: {e}");
                    *lock(&self.load_error) = Some(e.to_string());
                    if current.is_some() {
                        self.set_embedder(None);
                    }
                    current.is_some()
                }
            },
        }
    }

    /// The vectors of a brain for `embedder`, from the cache or the database.
    fn vectors(&self, brain_id: &str, embedder: &dyn Embedder) -> Result<Arc<BrainVectors>> {
        {
            let mut cache = lock(&self.cache);
            cache.tick += 1;
            let tick = cache.tick;
            if let Some((vectors, used)) = cache.brains.get_mut(brain_id) {
                if vectors.model == embedder.id() && vectors.dim == embedder.dimensions() {
                    *used = tick;
                    return Ok(vectors.clone());
                }
            }
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let dim = embedder.dimensions();
        let mut loaded = BrainVectors {
            model: embedder.id().to_string(),
            dim,
            paths: Vec::new(),
            rows: Vec::new(),
            data: Vec::new(),
        };
        let mut cursor: Option<(String, u32)> = None;
        loop {
            let after = cursor.as_ref().map(|(path, chunk)| (path.as_str(), *chunk));
            let page = self.store.embeddings_page(brain_id, embedder.id(), after, LOAD_PAGE)?;
            let Some(last) = page.last() else { break };
            cursor = Some((last.path.clone(), last.chunk));
            for row in &page {
                // Rows of another dimension belong to a model that reused the id.
                if !vector::extend_from_bytes(&mut loaded.data, &row.vector, dim) {
                    continue;
                }
                if loaded.paths.last() != Some(&row.path) {
                    loaded.paths.push(row.path.clone());
                }
                let path_index = (loaded.paths.len() - 1) as u32;
                loaded.rows.push((path_index, row.start as u32, row.end as u32));
            }
            if page.len() < LOAD_PAGE {
                break;
            }
        }
        let loaded = Arc::new(loaded);
        let size = loaded.bytes();
        let budget = self.config().cache_bytes;
        let mut cache = lock(&self.cache);
        // Vectors changed while they were being read: serve this copy once
        // and let the next query load the new state.
        if self.generation.load(Ordering::SeqCst) != generation || size > budget {
            return Ok(loaded);
        }
        let mut held: usize = cache.brains.values().map(|(v, _)| v.bytes()).sum();
        while held + size > budget {
            let Some(oldest) =
                cache.brains.iter().min_by_key(|(_, (_, used))| *used).map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some((evicted, _)) = cache.brains.remove(&oldest) {
                held -= evicted.bytes();
            }
        }
        let tick = cache.tick;
        cache.brains.insert(brain_id.to_string(), (loaded.clone(), tick));
        Ok(loaded)
    }

    fn model_info(&self) -> (Option<ModelInfo>, bool) {
        if let Some(fixed) = self.config().embedder {
            let info = ModelInfo {
                id: fixed.id().to_string(),
                name: fixed.id().to_string(),
                dimensions: fixed.dimensions(),
                size_bytes: 0,
                license: String::new(),
            };
            return (Some(info), true);
        }
        let wanted = self.active_model_id();
        match install::installed(&self.models_dir, &wanted) {
            Some(manifest) => (Some(ModelInfo::of(&manifest)), true),
            // Not installed: describe what enabling would download.
            None => (Some(ModelInfo::of(&self.config().published)), false),
        }
    }

    fn set_install(&self, state: InstallState, progress: Option<f32>, error: Option<String>) {
        *lock(&self.install) = InstallStatus { state, progress, error };
    }

    /// Downloads, verifies and installs the published model. Blocking.
    fn download_and_install(&self, fetcher: &dyn ModelFetcher) -> std::result::Result<Manifest, String> {
        let pinned = self.config().published;
        install_published(fetcher, &self.models_dir, &pinned, &mut |state, fraction| {
            self.set_install(state, fraction, None);
        })
    }
}

/// Downloads the release asset of the model `pinned`, checks it and installs
/// it under `models_dir`. Blocking. `on_step` is told about each step and,
/// while downloading, the fraction received.
///
/// Shared by the server (the "Enable semantic search" button) and by
/// `memex model install`, so that both apply exactly the same checks.
pub fn install_published(
    fetcher: &dyn ModelFetcher,
    models_dir: &Path,
    pinned: &Manifest,
    on_step: &mut dyn FnMut(InstallState, Option<f32>),
) -> std::result::Result<Manifest, String> {
    let archive_name = memex_embed::manifest::archive_name(&pinned.id);
    let download_dir = models_dir.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&download_dir);
    std::fs::create_dir_all(&download_dir)
        .map_err(|e| format!("cannot create {}: {e}", download_dir.display()))?;
    let outcome = (|| {
        on_step(InstallState::Downloading, Some(0.0));
        let checksum_path = download_dir.join(format!("{archive_name}.sha256"));
        fetcher.fetch(&format!("{archive_name}.sha256"), &checksum_path, &mut |_, _| {})?;
        let archive_path = download_dir.join(&archive_name);
        fetcher.fetch(&archive_name, &archive_path, &mut |done, total| {
            let fraction = total.filter(|t| *t > 0).map(|t| (done as f32 / t as f32).clamp(0.0, 1.0));
            on_step(InstallState::Downloading, fraction);
        })?;
        on_step(InstallState::Verifying, None);
        let checksum = std::fs::read_to_string(&checksum_path).map_err(|e| e.to_string())?;
        install::verify_checksum(&archive_path, &checksum).map_err(|e| e.to_string())?;
        // The checksum only rules out a damaged download: it comes from the
        // same place as the archive. What makes the content trustworthy is
        // that it must match the hashes compiled into this binary.
        install::install(&archive_path, models_dir, Some(pinned)).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_dir_all(&download_dir);
    outcome
}

impl Service {
    /// Has the indexing worker look at every brain again.
    pub(crate) fn semantic_wake(&self) {
        self.semantic.send(Signal::Wake);
    }

    /// Drops the vectors of a brain from memory.
    pub(crate) fn semantic_forget(&self, brain_id: &str) {
        self.semantic.invalidate(Some(brain_id));
    }

    /// Changes the tunables of semantic search. Call before
    /// [`Service::semantic_start`] for the worker to see them from the start.
    pub fn semantic_configure(&self, change: impl FnOnce(&mut SemanticConfig)) {
        change(&mut lock(&self.semantic.config));
        self.semantic.send(Signal::Wake);
    }

    /// True when `semantic` and `hybrid` searches can be answered: an
    /// administrator enabled semantic search and the model is loaded.
    pub fn semantic_available(&self) -> bool {
        self.semantic.available()
    }

    /// Starts the background worker that keeps vectors up to date. Does
    /// nothing when it is already running. The worker stops by itself when
    /// the service is dropped.
    pub fn semantic_start(self: &Arc<Self>) {
        let mut slot = lock(&self.semantic.signal);
        if slot.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        *slot = Some(sender);
        drop(slot);

        let weak = Arc::downgrade(self);
        let spawned =
            std::thread::Builder::new().name("memex-semantic".into()).spawn(move || worker(weak, receiver));
        if let Err(e) = spawned {
            tracing::error!("semantic search: cannot start the indexing worker: {e}");
            *lock(&self.semantic.signal) = None;
            return;
        }
        // Changes reach the worker through the event stream every interface
        // already feeds, so no write path needs to know about embeddings.
        let (events, semantic) = (self.subscribe(), self.semantic.clone());
        let forwarder = std::thread::Builder::new()
            .name("memex-semantic-events".into())
            .spawn(move || forward_events(events, semantic));
        if let Err(e) = forwarder {
            tracing::error!("semantic search: cannot follow changes: {e}");
        }
    }

    /// Current state, for the admin interface and `memex status`.
    pub fn semantic_status(&self) -> Result<SemanticStatus> {
        let semantic = &self.semantic;
        let enabled = matches!(self.store.get_setting(SETTING_ENABLED)?, Some(v) if v == "true");
        let (model, installed) = semantic.model_info();
        let mut install = lock(&semantic.install).clone();
        if install.state == InstallState::Idle {
            if let Some(error) = lock(&semantic.load_error).clone() {
                install = InstallStatus { state: InstallState::Failed, progress: None, error: Some(error) };
            }
        }
        let model_id =
            semantic.embedder().map(|e| e.id().to_string()).or_else(|| model.as_ref().map(|m| m.id.clone()));
        let (up_to_date, chunks) = match &model_id {
            Some(id) => (self.store.embeddings_up_to_date(id)?, self.store.embedding_counts(id)?.1),
            None => (0, 0),
        };
        let index = {
            let progress = lock(&semantic.progress);
            if progress.indexing {
                IndexStatus {
                    state: IndexState::Indexing,
                    notes_indexed: progress.notes_indexed,
                    notes_total: progress.notes_total,
                    chunks,
                }
            } else {
                drop(progress);
                let mut total = 0;
                let skipped = lock(&semantic.skipped).clone();
                for brain in self.store.list_brains()? {
                    // Names of a closed encrypted brain cannot be read:
                    // its notes are counted while it is open.
                    if self.is_encrypted(&brain) && !self.is_open(&brain.id) {
                        continue;
                    }
                    total += self
                        .store
                        .list_files(&brain.id)?
                        .into_iter()
                        .filter(|f| embeddable(&f.path))
                        // Files that cannot be embedded are not work left to do.
                        .filter(|f| !skipped.contains(&(brain.id.clone(), f.path.clone(), f.hash.clone())))
                        .count();
                }
                IndexStatus {
                    state: IndexState::Idle,
                    notes_indexed: up_to_date.min(total),
                    notes_total: total,
                    chunks,
                }
            }
        };
        Ok(SemanticStatus { enabled, model, installed, install, index })
    }

    /// Turns semantic search on or off. Turning it on installs the model in
    /// the background when it is missing, then indexes; turning it off stops
    /// indexing and unloads the model but keeps the vectors.
    pub fn semantic_set_enabled(self: &Arc<Self>, enabled: bool) -> Result<SemanticStatus> {
        self.store.set_setting(SETTING_ENABLED, if enabled { "true" } else { "false" })?;
        self.semantic.enabled.store(enabled, Ordering::SeqCst);
        if enabled {
            self.semantic_start();
            let (_, installed) = self.semantic.model_info();
            if !installed {
                self.semantic_install();
            }
        } else {
            // Searches fall back to keywords at once, not at the next tick.
            self.semantic.set_embedder(None);
        }
        self.semantic.send(Signal::Wake);
        self.semantic_status()
    }

    /// Downloads and installs the published model in the background.
    /// Progress and failures show in [`Service::semantic_status`].
    pub fn semantic_install(self: &Arc<Self>) {
        let semantic = self.semantic.clone();
        {
            let mut install = lock(&semantic.install);
            if matches!(install.state, InstallState::Downloading | InstallState::Verifying) {
                return;
            }
            *install = InstallStatus { state: InstallState::Downloading, progress: Some(0.0), error: None };
        }
        let Some(fetcher) = semantic.config().fetcher else {
            semantic.set_install(
                InstallState::Failed,
                None,
                Some(
                    "this server cannot download the model; install it with `memex model install --from <path>`"
                        .to_string(),
                ),
            );
            return;
        };
        let store = self.store.clone();
        let task = move || match semantic.download_and_install(fetcher.as_ref()) {
            Ok(manifest) => {
                tracing::info!("semantic search: model {} installed", manifest.id);
                if let Err(e) = store.set_setting(SETTING_MODEL, &manifest.id) {
                    tracing::warn!("semantic search: cannot record the installed model: {e}");
                }
                semantic.set_install(InstallState::Idle, None, None);
                semantic.send(Signal::Wake);
            }
            Err(e) => {
                tracing::warn!("semantic search: model installation failed: {e}");
                semantic.set_install(InstallState::Failed, None, Some(e));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("memex-model-install".into()).spawn(task) {
            self.semantic.set_install(
                InstallState::Failed,
                None,
                Some(format!("cannot start the installation: {e}")),
            );
        }
    }

    /// Drops every vector and embeds everything again.
    pub fn semantic_reindex(&self) -> Result<SemanticStatus> {
        self.semantic_purge()?;
        self.semantic.send(Signal::Wake);
        self.semantic_status()
    }

    /// Drops every vector. While semantic search is enabled they are
    /// computed again; disable it first to reclaim the space for good.
    pub fn semantic_purge(&self) -> Result<SemanticStatus> {
        // Taking the pass lock keeps a running pass from writing rows back
        // right after the purge with a stale plan.
        let guard = lock(&self.semantic.pass);
        self.store.purge_embeddings()?;
        self.semantic.invalidate(None);
        drop(guard);
        self.semantic_status()
    }

    /// Runs one indexing pass now, on the calling thread, including notes
    /// that changed a moment ago. The background worker does the same on its
    /// own; this is for commands and tests that need the result immediately.
    pub fn semantic_sync(&self) -> Result<PassReport> {
        self.semantic.refresh();
        self.semantic_pass(false).map(|(report, _)| report)
    }

    /// Number of indexing passes completed since the service was opened.
    pub fn semantic_passes(&self) -> usize {
        self.semantic.passes.load(Ordering::SeqCst)
    }

    /// One pass over every brain: embeds what is missing or outdated, drops
    /// what no longer has a note. Returns what was done and, when notes were
    /// left out because they changed too recently, when to come back.
    fn semantic_pass(&self, debounce: bool) -> Result<(PassReport, Option<Instant>)> {
        let semantic = &self.semantic;
        let _guard = lock(&semantic.pass);
        let mut report = PassReport::default();
        let Some(embedder) = semantic.embedder().filter(|_| semantic.enabled.load(Ordering::SeqCst)) else {
            return Ok((report, None));
        };
        let quiet = semantic.config().debounce;
        let now = Instant::now();
        let mut retry_at: Option<Instant> = None;

        // Plan first, for every brain, so that progress has a total from the start.
        struct Plan {
            brain: Brain,
            copies: Vec<(String, String)>,
            orphans: Vec<String>,
            todo: Vec<String>,
        }
        let mut plans = Vec::new();
        let (mut total, mut indexed) = (0usize, 0usize);
        let brains = self.store.list_brains()?;
        {
            // Brains deleted since the last pass.
            let mut cache = lock(&semantic.cache);
            cache.brains.retain(|id, _| brains.iter().any(|b| &b.id == id));
        }
        for brain in brains {
            // An encrypted brain is indexed while a member has it open.
            if self.is_encrypted(&brain) && !self.is_open(&brain.id) {
                continue;
            }
            let files = self.store.list_files(&brain.id)?;
            let states = self.store.embedding_states(&brain.id)?;
            let by_path: HashMap<&str, &memex_store::EmbeddingState> =
                states.iter().map(|s| (s.path.as_str(), s)).collect();
            // Content already embedded by this model, wherever it lives.
            let donors: HashMap<&str, &str> = states
                .iter()
                .filter(|s| s.model == embedder.id())
                .map(|s| (s.hash.as_str(), s.path.as_str()))
                .collect();
            let mut plan = Plan { brain, copies: Vec::new(), orphans: Vec::new(), todo: Vec::new() };
            let mut live: HashSet<&str> = HashSet::new();
            {
                let recent = lock(&semantic.recent);
                let skipped = lock(&semantic.skipped);
                for file in files.iter().filter(|f| embeddable(&f.path)) {
                    live.insert(file.path.as_str());
                    if skipped.contains(&(plan.brain.id.clone(), file.path.clone(), file.hash.clone())) {
                        continue;
                    }
                    total += 1;
                    let current = by_path
                        .get(file.path.as_str())
                        .is_some_and(|s| s.hash == file.hash && s.model == embedder.id());
                    if current {
                        indexed += 1;
                        continue;
                    }
                    // Content that already has vectors (a moved or copied
                    // note) takes them at once: there is no inference to
                    // save by waiting, and the path it left is about to
                    // lose them.
                    if let Some(donor) = donors.get(file.hash.as_str()) {
                        plan.copies.push((donor.to_string(), file.path.clone()));
                        continue;
                    }
                    let changed_at = recent.get(&(plan.brain.id.clone(), file.path.clone())).copied();
                    match changed_at.map(|at| at + quiet).filter(|due| debounce && *due > now) {
                        Some(due) => {
                            report.deferred += 1;
                            retry_at = Some(retry_at.map_or(due, |at: Instant| at.min(due)));
                        }
                        None => plan.todo.push(file.path.clone()),
                    }
                }
            }
            plan.orphans =
                states.iter().filter(|s| !live.contains(s.path.as_str())).map(|s| s.path.clone()).collect();
            plans.push(plan);
        }
        let work: usize = plans.iter().map(|p| p.copies.len() + p.todo.len()).sum();
        {
            let mut progress = lock(&semantic.progress);
            *progress = Progress { indexing: work > 0, notes_indexed: indexed, notes_total: total };
        }
        // Whatever happens below, the indicator must not stay on "indexing".
        struct Done<'a>(&'a Semantic);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                lock(&self.0.progress).indexing = false;
                self.0.passes.fetch_add(1, Ordering::SeqCst);
            }
        }
        let _done = Done(semantic);

        let options = ChunkOptions::default();
        for plan in plans {
            let brain = &plan.brain;
            if !plan.copies.is_empty() || !plan.orphans.is_empty() || !plan.todo.is_empty() {
                semantic.invalidate(Some(&brain.id));
            }
            // Copies come before removals: a moved note takes its vectors
            // from the path it left, which is about to be cleaned up.
            for (from, to) in &plan.copies {
                if self.store.copy_embeddings(&brain.id, from, to)? > 0 {
                    report.reused += 1;
                    lock(&semantic.progress).notes_indexed += 1;
                }
                lock(&semantic.recent).remove(&(brain.id.clone(), to.clone()));
            }
            for path in &plan.orphans {
                self.store.delete_embeddings(&brain.id, path)?;
                report.removed += 1;
            }
            if plan.todo.is_empty() {
                continue;
            }
            let vault = self.vault(brain)?;
            for batch in plan.todo.chunks(NOTE_BATCH) {
                if !semantic.enabled.load(Ordering::SeqCst) {
                    return Ok((report, None));
                }
                // (path, hash of what was read, chunk ranges), and all chunk texts in order.
                let mut notes: Vec<(&String, String, Vec<std::ops::Range<usize>>)> = Vec::new();
                let mut texts: Vec<String> = Vec::new();
                for path in batch {
                    // A note deleted since the plan was made is simply gone
                    // from the next plan.
                    let Ok(bytes) = NotePath::parse(path).and_then(|p| vault.read(&p)) else { continue };
                    let hash = content_hash(&bytes);
                    let Ok(text) = std::str::from_utf8(&bytes) else {
                        lock(&semantic.skipped).insert((brain.id.clone(), path.clone(), hash));
                        continue;
                    };
                    // Archived passages are not embedded.
                    let text = crate::archive::searchable_text(path, std::borrow::Cow::Borrowed(text));
                    let text = &text[..floor_boundary(&text, MAX_TEXT_BYTES)];
                    let title = context_title(path, text);
                    let tags = links::extract_tags(text);
                    let chunks = chunk_markdown(text, &NoteContext { title: &title, tags: &tags }, &options);
                    notes.push((path, hash, chunks.iter().map(|c| c.range.clone()).collect()));
                    texts.extend(chunks.into_iter().map(|c| c.text));
                }
                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                let mut vectors = embedder.embed(&refs).map_err(embed_error)?.into_iter();
                for (path, hash, ranges) in notes {
                    let rows: Vec<NewEmbedding> = ranges
                        .into_iter()
                        .zip(vectors.by_ref())
                        .map(|(range, v)| NewEmbedding {
                            start: range.start,
                            end: range.end,
                            vector: vector::to_bytes(&v),
                        })
                        .collect();
                    self.store.replace_embeddings(&brain.id, path, &hash, embedder.id(), &rows)?;
                    report.embedded += 1;
                    lock(&semantic.progress).notes_indexed += 1;
                    lock(&semantic.recent).remove(&(brain.id.clone(), path.clone()));
                }
                semantic.invalidate(Some(&brain.id));
            }
        }
        // Entries older than the quiet time no longer defer anything.
        lock(&semantic.recent).retain(|_, at| *at + quiet > now);
        Ok((report, retry_at))
    }

    /// Best passage per note that `allow` lets through, best first:
    /// `(path, score, byte range)`. The range is counted in the text that
    /// was embedded, which leaves archived passages out.
    pub(crate) fn semantic_ranked(
        &self,
        brain: &Brain,
        allow: &dyn Fn(&str) -> bool,
        embedder: &dyn Embedder,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, f32, std::ops::Range<usize>)>> {
        if query.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let query_vector = embedder.embed_query(query).map_err(embed_error)?;
        // No token of the query is known to the model: nothing can match.
        if query_vector.len() != embedder.dimensions() || query_vector.iter().all(|x| *x == 0.0) {
            return Ok(Vec::new());
        }
        let vectors = self.semantic.vectors(&brain.id, embedder)?;
        // Rights are resolved once per note, and chunks of notes the caller
        // cannot read are not scored at all: hidden content influences
        // neither the ranking nor, beyond this check, the time it takes.
        let readable: Vec<bool> = vectors.paths.iter().map(|path| allow(path)).collect();
        let scores = vector::scores(&vectors.data, vectors.dim, &query_vector, &|row| {
            readable[vectors.rows[row].0 as usize]
        });
        let mut best: Vec<Option<(f32, usize)>> = vec![None; vectors.paths.len()];
        for (row, score) in scores.iter().enumerate() {
            if !score.is_finite() || *score <= embedder.min_score() {
                continue;
            }
            let slot = &mut best[vectors.rows[row].0 as usize];
            if slot.is_none_or(|(held, _)| *score > held) {
                *slot = Some((*score, row));
            }
        }
        let mut ranked: Vec<(usize, f32, usize)> = best
            .iter()
            .enumerate()
            .filter_map(|(path, slot)| slot.map(|(score, row)| (path, score, row)))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| vectors.paths[a.0].cmp(&vectors.paths[b.0])));
        ranked.truncate(limit);
        Ok(ranked
            .into_iter()
            .map(|(path, score, row)| {
                let (_, start, end) = vectors.rows[row];
                (vectors.paths[path].clone(), score, start as usize..end as usize)
            })
            .collect())
    }

    /// Title and best passage of a ranked note, read from the brain. `None`
    /// when the note disappeared since it was embedded.
    fn passage(&self, brain: &Brain, path: &str, range: &std::ops::Range<usize>) -> Option<(String, String)> {
        let bytes = self.vault(brain).ok()?.read(&NotePath::parse(path).ok()?).ok()?;
        let text = crate::archive::searchable_text(path, String::from_utf8_lossy(&bytes));
        let title = links::title_of(path, &text);
        // The offsets describe the version that was embedded. If the note
        // changed since, they may point elsewhere: clamp, never panic.
        let start = floor_boundary(&text, range.start);
        let end = floor_boundary(&text, range.end.max(start));
        let mut passage = text[start..end].trim();
        if passage.is_empty() {
            // A note with a title and no body: show how it starts.
            let body = memex_embed::chunk::body_start(&text);
            passage = text[floor_boundary(&text, body)..].trim();
        }
        Some((title, truncate_chars(passage, EXCERPT_CHARS)))
    }

    /// Notes whose content is closest in meaning to `query`, among those the
    /// principal can read. Fails with `error-semantic-unavailable` when
    /// semantic search is off or the model is not installed.
    pub fn semantic_search(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticHit>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let embedder = self.semantic.embedder().filter(|_| self.semantic.available()).ok_or_else(|| {
            Error::new(
                ErrorKind::Conflict,
                "error-semantic-unavailable",
                "semantic search is not enabled on this server",
            )
        })?;
        let allow = self.searchable(&brain, &access, false, "")?;
        let ranked = self.semantic_ranked(&brain, &allow, embedder.as_ref(), query, limit.clamp(1, 100))?;
        Ok(ranked
            .into_iter()
            .filter_map(|(path, score, range)| {
                let (title, excerpt) = self.passage(&brain, &path, &range)?;
                Some(SemanticHit { path, title, excerpt, score })
            })
            .collect())
    }

    /// Search restricted to what the principal can read, by keywords, by
    /// meaning, or both.
    ///
    /// `mode` `None` means hybrid when semantic search is available and
    /// keyword otherwise. Asking for `semantic` or `hybrid` when it is not
    /// available falls back to `keyword`; the answer says which mode ran.
    ///
    /// Archived notes, notes replaced by another and archived passages are
    /// left out: see [`Service::search_in`].
    pub fn search_with(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        limit: usize,
        mode: Option<SearchMode>,
    ) -> Result<SearchResults> {
        self.search_in(p, brain_id, query, limit, mode, false)
    }

    /// [`Service::search_with`], also looking in what is archived when
    /// `include_archived` is set. Archived passages are found by their
    /// words only: they have no vectors.
    pub fn search_in(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        limit: usize,
        mode: Option<SearchMode>,
        include_archived: bool,
    ) -> Result<SearchResults> {
        self.search_within(p, brain_id, query, &SearchOptions { limit, mode, include_archived, folder: "" })
    }

    /// [`Service::search_in`], optionally restricted to one folder and
    /// what is below it (`options.folder`).
    ///
    /// The restriction is part of how candidates are chosen, on both
    /// sides: the full-text query only matches notes of the folder and the
    /// vectors of other notes are not compared. The best `limit` notes of
    /// the folder are therefore returned however many notes outside of it
    /// match better. Rights are unchanged: a folder holding nothing the
    /// caller can read, like one that does not exist, gives no result.
    pub fn search_within(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchResults> {
        let SearchOptions { limit, mode, include_archived, folder } = *options;
        let (brain, access) = self.open_brain(p, brain_id)?;
        let folder = crate::archive::search_folder(folder)?;
        let scope = if include_archived { memex_search::Scope::All } else { memex_search::Scope::Live };
        let within = scope.within(folder.as_str());
        let allow = self.searchable(&brain, &access, include_archived, folder.as_str())?;
        let limit = limit.clamp(1, 100);
        let embedder = self.semantic.embedder().filter(|_| self.semantic.available());
        let semantic_available = embedder.is_some();
        let mode = match (mode, &embedder) {
            (Some(SearchMode::Keyword), _) | (_, None) => SearchMode::Keyword,
            (Some(mode), Some(_)) => mode,
            (None, Some(_)) => SearchMode::Hybrid,
        };
        let keyword =
            |depth: usize| self.index(&brain)?.search_in(within, query, depth, &|path| access.can_read(path));
        let from_keyword = |hit: memex_search::Hit, matched: MatchKind, score: f32| SearchHit {
            path: hit.path,
            title: hit.title,
            snippet: hit.snippet,
            score,
            matched,
        };
        let from_semantic = |path: String, score: f32, range: &std::ops::Range<usize>| {
            let (title, passage) = self.passage(&brain, &path, range)?;
            let snippet = escape_html(&truncate_chars(&passage, SNIPPET_CHARS));
            Some(SearchHit { path, title, snippet, score, matched: MatchKind::Semantic })
        };

        let hits = match (mode, embedder) {
            (SearchMode::Semantic, Some(embedder)) => self
                .semantic_ranked(&brain, &allow, embedder.as_ref(), query, limit)?
                .into_iter()
                .filter_map(|(path, score, range)| from_semantic(path, score, &range))
                .collect(),
            (SearchMode::Hybrid, Some(embedder)) => {
                // Each side contributes more candidates than are returned:
                // a note ranked 15th by both sides can beat one ranked 3rd
                // by a single side.
                let depth = (limit * 3).clamp(30, 150);
                let keyword_hits = keyword(depth)?;
                let semantic_hits = self.semantic_ranked(&brain, &allow, embedder.as_ref(), query, depth)?;
                let keyword_paths: Vec<&str> = keyword_hits.iter().map(|h| h.path.as_str()).collect();
                let semantic_paths: Vec<&str> = semantic_hits.iter().map(|h| h.0.as_str()).collect();
                let fused = reciprocal_rank_fusion(&[&keyword_paths, &semantic_paths], RRF_K);
                let mut hits = Vec::with_capacity(limit);
                for entry in fused {
                    if hits.len() >= limit {
                        break;
                    }
                    let hit = match (entry.ranks[0], entry.ranks[1]) {
                        (Some(k), semantic) => {
                            let matched =
                                if semantic.is_some() { MatchKind::Both } else { MatchKind::Keyword };
                            Some(from_keyword(keyword_hits[k].clone(), matched, entry.score))
                        }
                        (None, Some(s)) => {
                            let (path, _, range) = &semantic_hits[s];
                            from_semantic(path.clone(), entry.score, range)
                        }
                        (None, None) => None,
                    };
                    hits.extend(hit);
                }
                hits
            }
            _ => keyword(limit)?
                .into_iter()
                .map(|hit| {
                    let score = hit.score;
                    from_keyword(hit, MatchKind::Keyword, score)
                })
                .collect(),
        };
        Ok(SearchResults { hits, mode, semantic_available })
    }
}

/// Body of the indexing thread.
fn worker(service: Weak<Service>, signals: mpsc::Receiver<Signal>) {
    // The first pass handles everything that changed while the server was down.
    let mut due: Option<Instant> = Some(Instant::now());
    loop {
        let wait = due.map_or(IDLE_TICK, |at| at.saturating_duration_since(Instant::now()));
        let mut received = match signals.recv_timeout(wait) {
            Ok(signal) => Some(signal),
            Err(RecvTimeoutError::Timeout) => None,
            // The service is gone.
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(service) = service.upgrade() else { return };
        let quiet = service.semantic.config().debounce;
        while let Some(signal) = received.take().or_else(|| signals.try_recv().ok()) {
            let at = match signal {
                Signal::Changed => Instant::now() + quiet,
                Signal::Wake => Instant::now(),
            };
            due = Some(due.map_or(at, |d| d.min(at)));
        }
        // The periodic look at the settings: another process may have
        // installed a model or switched semantic search on or off.
        if service.semantic.refresh() {
            due = Some(Instant::now());
        }
        if due.is_none_or(|at| at > Instant::now()) {
            continue;
        }
        due = match service.semantic_pass(true) {
            Ok((report, retry_at)) => {
                if report.embedded + report.reused + report.removed > 0 {
                    tracing::info!(
                        "semantic search: {} notes embedded, {} reused, {} removed",
                        report.embedded,
                        report.reused,
                        report.removed
                    );
                }
                retry_at
            }
            Err(e) => {
                tracing::warn!("semantic search: indexing failed: {e}");
                Some(Instant::now() + RETRY_DELAY)
            }
        };
    }
}

/// Turns service events into worker signals until the service is dropped.
fn forward_events(mut events: broadcast::Receiver<Event>, semantic: Arc<Semantic>) {
    loop {
        match events.blocking_recv() {
            Ok(Event::Changed { brain_id, change }) => {
                lock(&semantic.recent).insert((brain_id, change.path), Instant::now());
                semantic.send(Signal::Changed);
            }
            Ok(Event::BrainsChanged { .. }) => semantic.send(Signal::Wake),
            Ok(_) => {}
            // Events were dropped: which notes changed is unknown, but a
            // pass compares everything anyway.
            Err(broadcast::error::RecvError::Lagged(_)) => semantic.send(Signal::Wake),
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

#[cfg(test)]
mod tests;
