//! Importing notes that already exist: a folder (an Obsidian vault, plain
//! Markdown files) or a `.zip` archive (a Notion export, among others).
//!
//! An import is a short-lived session of one user:
//!
//! 1. [`Service::import_begin`] checks the right to import to the chosen
//!    place. Given the list of the source files, it decides at once what
//!    becomes of each ([`plan`]) and answers with the files to send.
//! 2. The files arrive one by one ([`Service::import_file`]); or the
//!    session is handed an archive ([`Service::import_zip`]) or, in the
//!    desktop app, a folder of the computer ([`Service::import_folder`]),
//!    which are read here, one file at a time.
//! 3. [`Service::import_finish`] writes what is left and answers with the
//!    report.
//!
//! Nothing is ever held whole in memory: files are written to the brain in
//! batches of bounded size, each through the same path as any other write
//! (rights, quota, history, search index, events), under the name of the
//! importing user. A batch is one entry of the history. A file whose name
//! is taken is never replaced: it is left out and reported.

mod links;
mod plan;
#[cfg(test)]
mod tests;

pub use plan::{Kind as SourceKind, Skip, SourceFile};

use crate::files::forbidden_or_missing;
use crate::Service;
use links::LinkMap;
use memex_core::perm::Access;
use memex_core::{content_hash, Action, Brain, Error, ErrorKind, NotePath, Principal, Result, MAX_FILE_SIZE};
use memex_vault::FileOp;
use plan::Fate;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A session nobody touched for this long is forgotten.
pub const IMPORT_IDLE: Duration = Duration::from_secs(3600);
/// Sessions one user may have open; the oldest gives way to a new one.
const SESSIONS_PER_USER: usize = 4;

/// Bounds of an import. The size of one file is [`MAX_FILE_SIZE`], as for
/// any upload.
#[derive(Debug, Clone)]
pub struct ImportLimits {
    /// Files one import may bring in.
    pub max_files: usize,
    /// Their total size, in bytes; also the largest archive accepted.
    pub max_bytes: u64,
    /// Entries one source may list, what is left out included.
    pub max_entries: usize,
    /// An archive whose content is more than this many times its own size
    /// is refused unread…
    pub max_zip_ratio: u64,
    /// …unless that content is smaller than this, in bytes.
    pub zip_ratio_floor: u64,
    /// A batch is written once it holds this many bytes…
    pub batch_bytes: usize,
    /// …or this many files.
    pub batch_files: usize,
    /// Files named in each list of the report.
    pub report_list: usize,
}

impl Default for ImportLimits {
    fn default() -> Self {
        ImportLimits {
            max_files: 50_000,
            max_bytes: 2 * 1024 * 1024 * 1024,
            max_entries: 200_000,
            max_zip_ratio: 100,
            zip_ratio_floor: 64 * 1024 * 1024,
            batch_bytes: 32 * 1024 * 1024,
            batch_files: 2000,
            report_list: 200,
        }
    }
}

/// Where an import goes.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportTarget {
    /// A new brain, named after the source.
    NewBrain,
    /// A folder named after the source, in `folder` of an existing brain
    /// (`""`: at its root).
    Folder { brain: String, folder: String },
    /// The root of an existing brain, like a new one: for a brain the
    /// caller has just created for this import where the service could
    /// not (the desktop app creates it on its server).
    Root { brain: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportState {
    /// Waiting for files, or for the archive.
    Open,
    /// An archive or a folder is being read.
    Running,
    Done,
    Failed,
}

/// The brain an import writes to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportBrain {
    pub id: String,
    pub slug: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportFailure {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkippedFile {
    pub path: String,
    /// See [`Skip::code`].
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenamedFile {
    pub from: String,
    pub to: String,
}

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: usize,
    pub renamed: usize,
    /// Links rewritten to follow a renamed file.
    pub links_rewritten: usize,
    /// Links to a renamed file left as written: no certain replacement.
    pub links_left: usize,
    /// Bytes written to the brain.
    pub bytes: u64,
    /// Entries the import made in the history of the brain.
    pub history_entries: usize,
    /// The source was a Notion export: identifiers were dropped from names.
    pub notion: bool,
    /// The folder of the brain the files went to (`""`: its root).
    pub folder: String,
    /// Number of files left out, by reason.
    pub skipped_reasons: BTreeMap<&'static str, usize>,
    /// The files left out, hidden and housekeeping ones aside (capped).
    pub skipped_files: Vec<SkippedFile>,
    /// The files imported under another name (capped).
    pub renamed_files: Vec<RenamedFile>,
    /// The notes holding links that were left as written (capped).
    pub links_left_in: Vec<String>,
    /// A list above is not complete.
    pub truncated: bool,
}

/// An import as its owner sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportStatus {
    pub id: String,
    pub state: ImportState,
    /// Files to import, once known.
    pub total: usize,
    /// Files dealt with so far.
    pub done: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brain: Option<ImportBrain>,
    /// Positions, in the list given to [`Service::import_begin`], of the
    /// files to send. Only in the answer to that call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub upload: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ImportFailure>,
    /// Present once the import is done or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<ImportReport>,
}

/// The part of a session its owner can read while it runs.
struct Progress {
    state: ImportState,
    total: usize,
    done: usize,
    brain: Option<ImportBrain>,
    error: Option<ImportFailure>,
    report: Option<ImportReport>,
    touched: Instant,
}

enum Slot {
    /// Not part of the import, or dealt with.
    Closed,
    Wanted {
        from: String,
        to: NotePath,
        renamed: bool,
    },
}

enum Target {
    New,
    /// `nested`: in a folder of `folder` named after the source.
    Existing {
        brain_id: String,
        folder: NotePath,
        nested: bool,
    },
}

struct Session {
    /// Name of the source: the folder or the archive.
    name: String,
    target: Target,
    brain_id: Option<String>,
    slots: Vec<Slot>,
    planned: bool,
    links: Option<LinkMap>,
    buffer: Vec<(usize, Vec<u8>)>,
    buffered: usize,
    received: u64,
    report: ImportReport,
    /// The uploaded archive, removed with the session.
    zip: Option<PathBuf>,
}

struct Entry {
    id: String,
    user_id: String,
    created: Instant,
    progress: Mutex<Progress>,
    session: Mutex<Session>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl Entry {
    fn status(&self) -> ImportStatus {
        let progress = lock(&self.progress);
        ImportStatus {
            id: self.id.clone(),
            state: progress.state,
            total: progress.total,
            done: progress.done,
            brain: progress.brain.clone(),
            upload: Vec::new(),
            error: progress.error.clone(),
            report: progress.report.clone(),
        }
    }

    fn advance(&self, files: usize) {
        let mut progress = lock(&self.progress);
        progress.done += files;
        progress.touched = Instant::now();
    }

    fn idle(&self) -> Duration {
        lock(&self.progress).touched.elapsed()
    }
}

/// The imports under way, and their bounds.
#[derive(Default)]
pub(crate) struct Imports {
    limits: std::sync::RwLock<ImportLimits>,
    sessions: Mutex<HashMap<String, Arc<Entry>>>,
    /// Archives left by a previous run were removed.
    swept: std::sync::Once,
}

fn too_many(limit: usize) -> Error {
    Error::new(ErrorKind::TooLarge, "error-import-too-many", format!("an import holds at most {limit} files"))
}

fn too_large(limit: u64) -> Error {
    Error::new(
        ErrorKind::TooLarge,
        "error-import-too-large",
        format!("an import holds at most {} MiB", limit / (1024 * 1024)),
    )
}

fn bad_zip() -> Error {
    Error::invalid("error-import-zip", "this file is not a zip archive that can be read")
}

fn closed() -> Error {
    Error::conflict("error-import-closed", "this import is over")
}

/// The name of a brain, or of a folder, made of the name of a source.
fn brain_name(source: &str) -> String {
    let name: String = source.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    let name = name.trim().to_string();
    if name.is_empty() {
        "Import".to_string()
    } else {
        name
    }
}

impl ImportReport {
    fn skip(&mut self, path: &str, reason: Skip, cap: usize) {
        self.skipped += 1;
        *self.skipped_reasons.entry(reason.code()).or_default() += 1;
        // Hidden and housekeeping files are expected to stay behind: they
        // are counted, and do not crowd the list.
        if matches!(reason, Skip::Hidden | Skip::System) {
            return;
        }
        if self.skipped_files.len() < cap {
            self.skipped_files.push(SkippedFile { path: path.to_string(), reason: reason.code() });
        } else {
            self.truncated = true;
        }
    }
}

/// Removes the folder every entry of an archive is in, when there is one:
/// `Vault/a.md` and `Vault/b/c.md` are `a.md` and `b/c.md` of the import.
fn strip_common_root(files: &mut [SourceFile]) {
    let top = |path: &str| path.split_once('/').map(|(top, _)| top.to_string());
    let mut content =
        files.iter().filter(|f| !f.path.starts_with("__MACOSX/") && !f.path.starts_with(['/', '.']));
    let Some(root) = content.next().and_then(|f| top(&f.path)) else { return };
    if root == ".." || !content.all(|f| top(&f.path).as_deref() == Some(root.as_str())) {
        return;
    }
    let prefix = format!("{root}/");
    for file in files.iter_mut() {
        if let Some(rest) = file.path.strip_prefix(&prefix) {
            file.path = rest.to_string();
        }
    }
}

/// Lists the files below `root`. Symbolic links are listed, never
/// followed; a hidden folder is one entry, not walked.
fn walk(root: &Path, max_entries: usize) -> Result<(Vec<SourceFile>, Vec<PathBuf>)> {
    let unreadable = || Error::invalid("error-import-source", "this folder cannot be read");
    if !std::fs::metadata(root).map_err(|_| unreadable())?.is_dir() {
        return Err(unreadable());
    }
    let mut files = Vec::new();
    let mut paths = Vec::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if rel.is_empty() => return Err(unreadable()),
            Err(e) => {
                tracing::warn!("import: cannot read a folder of the source: {e}");
                continue;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let Ok(kind) = entry.file_type() else { continue };
            let file = if kind.is_symlink() {
                SourceFile { path, size: 0, kind: SourceKind::Symlink }
            } else if kind.is_dir() {
                if !name.starts_with('.') {
                    pending.push((entry.path(), path));
                    continue;
                }
                SourceFile::new(path, 0)
            } else if kind.is_file() {
                SourceFile::new(path, entry.metadata().map(|m| m.len()).unwrap_or(0))
            } else {
                continue;
            };
            if files.len() >= max_entries {
                return Err(too_many(max_entries));
            }
            files.push(file);
            paths.push(entry.path());
        }
    }
    Ok((files, paths))
}

/// Reads at most [`MAX_FILE_SIZE`] bytes of a source.
fn read_bounded(source: impl Read) -> std::result::Result<Vec<u8>, Skip> {
    let mut bytes = Vec::new();
    source.take(MAX_FILE_SIZE + 1).read_to_end(&mut bytes).map_err(|_| Skip::Unreadable)?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(Skip::TooLarge);
    }
    Ok(bytes)
}

impl Service {
    pub fn import_limits(&self) -> ImportLimits {
        self.imports.limits.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Changes the bounds of the imports that begin from now on.
    pub fn set_import_limits(&self, limits: ImportLimits) {
        *self.imports.limits.write().unwrap_or_else(|p| p.into_inner()) = limits;
    }

    /// Where uploaded archives wait to be read.
    fn import_dir(&self) -> PathBuf {
        self.data_dir().join("imports")
    }

    fn import_entry(&self, p: &Principal, id: &str) -> Result<Arc<Entry>> {
        // Someone else's import does not exist.
        lock(&self.imports.sessions)
            .get(id)
            .filter(|entry| entry.user_id == p.user_id)
            .cloned()
            .ok_or_else(|| Error::not_found("import"))
    }

    fn import_forget(&self, entry: &Entry) {
        lock(&self.imports.sessions).remove(&entry.id);
        // A session being read keeps its lock; its archive goes when the
        // reading ends.
        if let Ok(mut session) = entry.session.try_lock() {
            if let Some(zip) = session.zip.take() {
                let _ = std::fs::remove_file(zip);
            }
        }
    }

    /// Opens an import of the source called `name` (the folder, or the
    /// archive without its extension).
    ///
    /// With `files`, the list of what the source holds, the import is
    /// planned now: the answer names, in `upload`, the files to send with
    /// [`Service::import_file`], and a new brain is created. Without it,
    /// the session waits for [`Service::import_zip`] or
    /// [`Service::import_folder`], and a new brain is only created once
    /// the source was read and found acceptable. `hidden` counts hidden
    /// files the caller already left out of `files`, for the report.
    pub fn import_begin(
        &self,
        p: &Principal,
        target: ImportTarget,
        name: &str,
        files: Option<Vec<SourceFile>>,
        hidden: usize,
    ) -> Result<ImportStatus> {
        let target = match target {
            ImportTarget::NewBrain => {
                if !self.can_create_brain(p) {
                    return Err(Error::new(
                        ErrorKind::Forbidden,
                        "error-brain-creation-disabled",
                        "creating brains is disabled on this instance",
                    ));
                }
                self.check_brain_quota(p)?;
                Target::New
            }
            ImportTarget::Folder { brain, folder } => {
                let (brain, access) = self.open_brain(p, &brain)?;
                let folder = NotePath::parse(&folder)?;
                if !access.can(&folder, Action::Write) {
                    return Err(forbidden_or_missing(&access, &folder));
                }
                Target::Existing { brain_id: brain.id, folder, nested: true }
            }
            ImportTarget::Root { brain } => {
                let (brain, access) = self.open_brain(p, &brain)?;
                let folder = NotePath::root();
                if !access.can(&folder, Action::Write) {
                    return Err(forbidden_or_missing(&access, &folder));
                }
                Target::Existing { brain_id: brain.id, folder, nested: false }
            }
        };
        self.imports.swept.call_once(|| {
            let _ = std::fs::remove_dir_all(self.import_dir());
        });
        let entry = Arc::new(Entry {
            id: memex_core::new_id(),
            user_id: p.user_id.clone(),
            created: Instant::now(),
            progress: Mutex::new(Progress {
                state: ImportState::Open,
                total: 0,
                done: 0,
                brain: None,
                error: None,
                report: None,
                touched: Instant::now(),
            }),
            session: Mutex::new(Session {
                name: brain_name(name),
                target,
                brain_id: None,
                slots: Vec::new(),
                planned: false,
                links: None,
                buffer: Vec::new(),
                buffered: 0,
                received: 0,
                report: ImportReport::default(),
                zip: None,
            }),
        });
        let mut status = entry.status();
        if let Some(files) = files {
            let mut session = lock(&entry.session);
            session.report.skipped += hidden;
            if hidden > 0 {
                *session.report.skipped_reasons.entry(Skip::Hidden.code()).or_default() += hidden;
            }
            status.upload = self.import_plan(p, &entry, &mut session, files)?;
            drop(session);
            status = ImportStatus { upload: status.upload, ..entry.status() };
        }
        let mut sessions = lock(&self.imports.sessions);
        let stale: Vec<Arc<Entry>> = sessions.values().filter(|e| e.idle() > IMPORT_IDLE).cloned().collect();
        let mut mine: Vec<Arc<Entry>> = sessions
            .values()
            .filter(|e| e.user_id == p.user_id && e.idle() <= IMPORT_IDLE)
            .cloned()
            .collect();
        mine.sort_by_key(|e| e.created);
        let over = (mine.len() + 1).saturating_sub(SESSIONS_PER_USER);
        sessions.insert(entry.id.clone(), entry);
        drop(sessions);
        for old in stale.iter().chain(mine.iter().take(over)) {
            self.import_forget(old);
        }
        Ok(status)
    }

    /// Decides what becomes of each source file, creates the brain of a
    /// new-brain import, and returns the positions of the files wanted.
    /// Refuses the whole import, with nothing created, when it holds
    /// nothing to import or is over the limits.
    fn import_plan(
        &self,
        p: &Principal,
        entry: &Entry,
        session: &mut Session,
        files: Vec<SourceFile>,
    ) -> Result<Vec<usize>> {
        let limits = self.import_limits();
        if files.len() > limits.max_entries {
            return Err(too_many(limits.max_entries));
        }
        let plan = plan::plan(&files);
        let wanted = || {
            files
                .iter()
                .zip(&plan.fates)
                .filter(|(_, fate)| matches!(fate, Fate::Import { .. }))
                .map(|(f, _)| f)
        };
        match wanted().count() {
            0 => return Err(Error::invalid("error-import-empty", "there is nothing to import here")),
            n if n > limits.max_files => return Err(too_many(limits.max_files)),
            _ => {}
        }
        if wanted().map(|f| f.size).fold(0u64, u64::saturating_add) > limits.max_bytes {
            return Err(too_large(limits.max_bytes));
        }

        let (brain, prefix) = match &session.target {
            Target::New => (self.create_brain(p, &session.name)?, NotePath::root()),
            Target::Existing { brain_id, folder, nested } => {
                let (brain, _) = self.open_brain(p, brain_id)?;
                if !nested {
                    (brain, folder.clone())
                } else {
                    // Beside what the folder already holds, never mixed in.
                    let name = plan::clean_segment(&session.name, false).unwrap_or_else(|| "Import".into());
                    (brain, folder.join(&name)?)
                }
            }
        };
        session.brain_id = Some(brain.id.clone());
        session.report.notion = plan.notion;
        session.report.folder = prefix.as_str().to_string();

        let mut upload = Vec::new();
        let mut slots = Vec::with_capacity(files.len());
        let mut changed = false;
        for (index, (file, fate)) in files.into_iter().zip(plan.fates).enumerate() {
            let slot = match fate {
                Fate::Skip(reason) => {
                    session.report.skip(&file.path, reason, limits.report_list);
                    Slot::Closed
                }
                // Too deep, once below the destination.
                Fate::Import { to, renamed } => match prefix.join(&to) {
                    Ok(full) => {
                        changed |= to != file.path;
                        upload.push(index);
                        Slot::Wanted { from: file.path, to: full, renamed }
                    }
                    Err(_) => {
                        session.report.skip(&file.path, Skip::InvalidName, limits.report_list);
                        Slot::Closed
                    }
                },
            };
            slots.push(slot);
        }
        // Links only need a look when some name is not what it was.
        session.links = changed.then(|| {
            LinkMap::new(slots.iter().filter_map(|slot| match slot {
                Slot::Wanted { from, to, .. } => Some((from.as_str(), to.as_str())),
                Slot::Closed => None,
            }))
        });
        session.slots = slots;
        session.planned = true;
        let mut progress = lock(&entry.progress);
        progress.total = upload.len();
        progress.brain = Some(ImportBrain { id: brain.id, slug: brain.slug, name: brain.name });
        Ok(upload)
    }

    /// Records the failure of an import: what was written stays, and the
    /// report says how far it went.
    fn import_failed(&self, entry: &Entry, session: &mut Session, error: &Error) {
        session.buffer = Vec::new();
        session.buffered = 0;
        session.slots = Vec::new();
        session.links = None;
        let mut progress = lock(&entry.progress);
        progress.state = ImportState::Failed;
        progress.error = Some(ImportFailure { code: error.code.clone(), message: error.message.clone() });
        progress.report = Some(session.report.clone());
    }

    /// Takes the file at position `index` of the list given to
    /// [`Service::import_begin`]. It is written with the batch it
    /// completes, or by [`Service::import_finish`].
    pub fn import_file(&self, p: &Principal, id: &str, index: usize, bytes: Vec<u8>) -> Result<ImportStatus> {
        let entry = self.import_entry(p, id)?;
        let mut session = lock(&entry.session);
        if lock(&entry.progress).state != ImportState::Open {
            return Err(closed());
        }
        let fed = self.import_feed(p, &entry, &mut session, index, Ok(bytes));
        if let Err(e) = &fed {
            // A file nobody asked for is the caller's mistake, not the end
            // of the import.
            if e.kind != ErrorKind::Invalid {
                self.import_failed(&entry, &mut session, e);
            }
        }
        drop(session);
        fed.map(|()| entry.status())
    }

    fn import_feed(
        &self,
        p: &Principal,
        entry: &Entry,
        session: &mut Session,
        index: usize,
        content: std::result::Result<Vec<u8>, Skip>,
    ) -> Result<()> {
        let limits = self.import_limits();
        let Some(Slot::Wanted { from, .. }) = session.slots.get(index) else {
            return Err(Error::invalid("error-invalid", "this file is not part of the import"));
        };
        let bytes = match content {
            Ok(bytes) if bytes.len() as u64 <= MAX_FILE_SIZE => bytes,
            other => {
                let reason = other.err().unwrap_or(Skip::TooLarge);
                let from = from.clone();
                session.report.skip(&from, reason, limits.report_list);
                session.slots[index] = Slot::Closed;
                entry.advance(1);
                return Ok(());
            }
        };
        // What was announced is not what counts: what arrives is.
        session.received += bytes.len() as u64;
        if session.received > limits.max_bytes {
            return Err(too_large(limits.max_bytes));
        }
        // Twice the same file: the second copy takes the place of the first.
        if let Some(sent) = session.buffer.iter_mut().find(|(i, _)| *i == index) {
            session.buffered = session.buffered - sent.1.len() + bytes.len();
            sent.1 = bytes;
        } else {
            session.buffered += bytes.len();
            session.buffer.push((index, bytes));
        }
        if session.buffered >= limits.batch_bytes || session.buffer.len() >= limits.batch_files {
            self.import_flush(p, entry, session)?;
        }
        Ok(())
    }

    /// Writes the files received so far to the brain, as one entry of its
    /// history. Each is checked like a single write would be: the right
    /// to write there, and that nothing has its name.
    fn import_flush(&self, p: &Principal, entry: &Entry, session: &mut Session) -> Result<()> {
        if session.buffer.is_empty() {
            return Ok(());
        }
        let limits = self.import_limits();
        let brain_id = session.brain_id.clone().ok_or_else(|| Error::internal("import without a brain"))?;
        let (brain, access) = self.open_brain(p, &brain_id)?;
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let batch = std::mem::take(&mut session.buffer);
        session.buffered = 0;
        let count = batch.len();
        let mut ops = Vec::with_capacity(count);
        let mut written = Vec::with_capacity(count);
        let mut taken = Taken::default();
        for (index, bytes) in batch {
            let Slot::Wanted { from, to, renamed } =
                std::mem::replace(&mut session.slots[index], Slot::Closed)
            else {
                continue;
            };
            if let Some(reason) = self.import_refusal(&brain, &access, &to, &bytes, &mut taken)? {
                session.report.skip(&from, reason, limits.report_list);
                continue;
            }
            let bytes = match (&session.links, to.is_markdown(), std::str::from_utf8(&bytes)) {
                (Some(links), true, Ok(text)) => {
                    let done = links.rewrite(&from, to.as_str(), text);
                    session.report.links_rewritten += done.rewritten;
                    session.report.links_left += done.left;
                    if done.left > 0 {
                        if session.report.links_left_in.len() < limits.report_list {
                            session.report.links_left_in.push(to.as_str().to_string());
                        } else {
                            session.report.truncated = true;
                        }
                    }
                    done.text.map(String::into_bytes).unwrap_or(bytes)
                }
                _ => bytes,
            };
            written.push((from, to.as_str().to_string(), renamed, bytes.len() as u64));
            ops.push(FileOp::Put { path: to, bytes });
        }
        if !ops.is_empty() {
            let message = format!("Import {} files from {}", ops.len(), session.name);
            self.commit(p, &brain, ops, &message)?;
            session.report.history_entries += 1;
        }
        for (from, to, renamed, size) in written {
            session.report.imported += 1;
            session.report.bytes += size;
            if renamed {
                session.report.renamed += 1;
                if session.report.renamed_files.len() < limits.report_list {
                    session.report.renamed_files.push(RenamedFile { from, to });
                } else {
                    session.report.truncated = true;
                }
            }
        }
        entry.advance(count);
        Ok(())
    }

    /// Why `bytes` cannot be written at `to`, if anything forbids it. An
    /// import adds to a brain: it never replaces what is there.
    fn import_refusal(
        &self,
        brain: &Brain,
        access: &Access,
        to: &NotePath,
        bytes: &[u8],
        taken: &mut Taken,
    ) -> Result<Option<Skip>> {
        if !access.can(to, Action::Write) {
            return Ok(Some(Skip::Forbidden));
        }
        if let Some(existing) = self.store.get_file(&brain.id, to.as_str())? {
            let same = existing.hash == content_hash(bytes);
            return Ok(Some(if same { Skip::Identical } else { Skip::Exists }));
        }
        let vault = self.vault(brain)?;
        // A file or a folder the index has not heard of yet.
        if vault.is_file(to) || vault.is_dir(to) {
            return Ok(Some(Skip::Exists));
        }
        // No folder on the way may be a file.
        let mut parent = to.parent();
        while let Some(dir) = parent.filter(|dir| !dir.is_root()) {
            if !taken.folders.contains(dir.as_str()) {
                if self.store.get_file(&brain.id, dir.as_str())?.is_some() || vault.is_file(&dir) {
                    return Ok(Some(Skip::Exists));
                }
                taken.folders.insert(dir.as_str().to_string());
            }
            parent = dir.parent();
        }
        Ok(None)
    }

    /// Writes what is left of the import and closes it. The files that
    /// were announced and never sent are reported as such.
    pub fn import_finish(&self, p: &Principal, id: &str) -> Result<ImportStatus> {
        let entry = self.import_entry(p, id)?;
        let mut session = lock(&entry.session);
        // Read on its own: the lock must be free again for the answer.
        let state = lock(&entry.progress).state;
        match state {
            ImportState::Open => {}
            // Asked twice: the answer is the same.
            ImportState::Done => return Ok(entry.status()),
            _ => return Err(closed()),
        }
        if !session.planned {
            return Err(Error::invalid("error-import-empty", "there is nothing to import here"));
        }
        let finished = self.import_close(p, &entry, &mut session);
        if let Err(e) = &finished {
            self.import_failed(&entry, &mut session, e);
        }
        drop(session);
        finished.map(|()| entry.status())
    }

    fn import_close(&self, p: &Principal, entry: &Entry, session: &mut Session) -> Result<()> {
        self.import_flush(p, entry, session)?;
        let limits = self.import_limits();
        for slot in std::mem::take(&mut session.slots) {
            if let Slot::Wanted { from, .. } = slot {
                session.report.skip(&from, Skip::NotReceived, limits.report_list);
            }
        }
        session.links = None;
        if let Some(brain) =
            session.brain_id.as_deref().and_then(|id| self.store.get_brain(id).ok().flatten())
        {
            let detail = format!("{} file(s)", session.report.imported);
            self.audit(p, "brain.imported", &brain.slug, &detail);
        }
        // Embeddings follow the events of the writes; a pass makes sure
        // none was missed if the listener fell behind.
        self.semantic_wake();
        let mut progress = lock(&entry.progress);
        progress.state = ImportState::Done;
        progress.report = Some(session.report.clone());
        progress.touched = Instant::now();
        Ok(())
    }

    /// Reads a whole source into the import: plans it, then feeds each
    /// wanted file, read by `read` when its turn comes.
    fn import_run(
        &self,
        p: &Principal,
        entry: &Entry,
        session: &mut Session,
        files: Vec<SourceFile>,
        mut read: impl FnMut(usize) -> std::result::Result<Vec<u8>, Skip>,
    ) -> Result<()> {
        let wanted = self.import_plan(p, entry, session, files)?;
        for index in wanted {
            let content = read(index);
            self.import_feed(p, entry, session, index, content)?;
        }
        self.import_close(p, entry, session)
    }

    /// Takes a session that waits for its source and marks it as running.
    fn import_start<'a>(&self, entry: &'a Entry) -> Result<MutexGuard<'a, Session>> {
        let session = lock(&entry.session);
        let mut progress = lock(&entry.progress);
        if progress.state != ImportState::Open || session.planned {
            return Err(closed());
        }
        progress.state = ImportState::Running;
        progress.touched = Instant::now();
        drop(progress);
        Ok(session)
    }

    /// Where the archive of the import `id` is to be stored before
    /// [`Service::import_zip`] reads it. Refused for an encrypted brain:
    /// the archive would lie on the disk in clear; its files can be sent
    /// one by one instead.
    ///
    /// Also answers with the largest archive to accept: the size limit of
    /// an import, or what the storage limit of a member allows if that is
    /// less, so that an account cannot fill the disk with what it could
    /// never import.
    pub fn import_zip_file(&self, p: &Principal, id: &str) -> Result<(PathBuf, u64)> {
        let entry = self.import_entry(p, id)?;
        let mut session = lock(&entry.session);
        if lock(&entry.progress).state != ImportState::Open || session.planned {
            return Err(closed());
        }
        if let Target::Existing { brain_id, .. } = &session.target {
            let (brain, _) = self.open_brain(p, brain_id)?;
            if self.is_encrypted(&brain) {
                return Err(Error::conflict(
                    "error-import-encrypted",
                    "an archive cannot be imported into an encrypted brain: import the folder instead",
                ));
            }
        }
        let dir = self.import_dir();
        if self.private {
            crate::private::create_dir_all(&dir)?;
        } else {
            std::fs::create_dir_all(&dir)?;
        }
        let path = dir.join(format!("{}.zip", entry.id));
        session.zip = Some(path.clone());
        let mut limit = self.import_limits().max_bytes;
        let quota = self.setting_int(crate::quota::MAX_STORAGE_MB);
        if quota > 0 && p.role != memex_core::Role::Admin {
            limit = limit.min((quota as u64).saturating_mul(1024 * 1024));
        }
        Ok((path, limit))
    }

    /// Imports the `.zip` archive at `path`, then closes the import.
    ///
    /// Nothing is unpacked to the disk: each entry is read into memory,
    /// within the size limit of a file, and written with its batch. The
    /// archive is refused unread when it lists too many entries, announces
    /// more than the size limit of an import, or more than
    /// [`ImportLimits::max_zip_ratio`] times its own size. Entries that
    /// are symbolic links, are protected by a password or whose path
    /// leaves the archive are left out.
    pub fn import_zip(&self, p: &Principal, id: &str, path: &Path) -> Result<ImportStatus> {
        let entry = self.import_entry(p, id)?;
        let mut session = self.import_start(&entry)?;
        let ran = self.import_read_zip(p, &entry, &mut session, path);
        if let Err(e) = &ran {
            self.import_failed(&entry, &mut session, e);
        }
        if let Some(zip) = session.zip.take() {
            let _ = std::fs::remove_file(zip);
        }
        drop(session);
        ran.map(|()| entry.status())
    }

    fn import_read_zip(
        &self,
        p: &Principal,
        entry: &Entry,
        session: &mut Session,
        path: &Path,
    ) -> Result<()> {
        let limits = self.import_limits();
        let file = std::fs::File::open(path)?;
        let zip_size = file.metadata()?.len().max(1);
        if zip_size > limits.max_bytes {
            return Err(too_large(limits.max_bytes));
        }
        let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|_| bad_zip())?;
        if archive.len() > limits.max_entries {
            return Err(too_many(limits.max_entries));
        }
        let mut files = Vec::new();
        // Position in the archive of each listed file.
        let mut positions = Vec::new();
        let mut announced: u64 = 0;
        for position in 0..archive.len() {
            let Ok(item) = archive.by_index_raw(position) else { return Err(bad_zip()) };
            if item.is_dir() {
                continue;
            }
            // A name that is not text is imported under what can be read of it.
            let name = String::from_utf8_lossy(item.name_raw()).into_owned();
            let kind = if item.is_symlink() {
                SourceKind::Symlink
            } else if item.encrypted() {
                SourceKind::Encrypted
            } else {
                SourceKind::File
            };
            announced = announced.saturating_add(item.size());
            files.push(SourceFile { path: name, size: item.size(), kind });
            positions.push(position);
        }
        if announced > limits.zip_ratio_floor && announced / zip_size > limits.max_zip_ratio {
            return Err(Error::new(
                ErrorKind::TooLarge,
                "error-import-zip-bomb",
                "this archive unpacks to far more than its size and was not read",
            ));
        }
        strip_common_root(&mut files);
        self.import_run(p, entry, session, files, |index| {
            let item = archive.by_index(positions[index]).map_err(|_| Skip::Unreadable)?;
            read_bounded(item)
        })
    }

    /// Imports the folder `dir` of this computer, then closes the import.
    /// For the desktop app: a server never reads a path it is given.
    ///
    /// The folder is only read. Symbolic links are not followed. A folder
    /// that holds the notes of Memex, or is one of them, is refused.
    pub fn import_folder(&self, p: &Principal, id: &str, dir: &Path) -> Result<ImportStatus> {
        let entry = self.import_entry(p, id)?;
        let mut session = self.import_start(&entry)?;
        let ran = self.import_read_folder(p, &entry, &mut session, dir);
        if let Err(e) = &ran {
            self.import_failed(&entry, &mut session, e);
        }
        drop(session);
        ran.map(|()| entry.status())
    }

    fn import_read_folder(
        &self,
        p: &Principal,
        entry: &Entry,
        session: &mut Session,
        dir: &Path,
    ) -> Result<()> {
        let source = std::fs::canonicalize(dir)
            .map_err(|_| Error::invalid("error-import-source", "this folder cannot be read"))?;
        if let Ok(brains) = std::fs::canonicalize(self.brains_dir()) {
            if source.starts_with(&brains) || brains.starts_with(&source) {
                return Err(Error::invalid(
                    "error-import-source",
                    "this folder holds the notes of Memex: choose a folder outside of it",
                ));
            }
        }
        let (files, paths) = walk(&source, self.import_limits().max_entries)?;
        self.import_run(p, entry, session, files, |index| {
            let path = &paths[index];
            // Replaced by a link since it was listed: not followed either.
            if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
                return Err(Skip::Unreadable);
            }
            read_bounded(std::fs::File::open(path).map_err(|_| Skip::Unreadable)?)
        })
    }

    pub fn import_status(&self, p: &Principal, id: &str) -> Result<ImportStatus> {
        Ok(self.import_entry(p, id)?.status())
    }

    /// Forgets an import. What it already wrote stays in the brain.
    pub fn import_cancel(&self, p: &Principal, id: &str) -> Result<()> {
        let entry = self.import_entry(p, id)?;
        self.import_forget(&entry);
        Ok(())
    }
}

impl Service {
    /// Indexes a batch made of puts only with a single commit of the
    /// search index. Returns false when the batch is not one, or when
    /// that failed: the caller then indexes file by file.
    pub(crate) fn index_puts(
        &self,
        brain: &Brain,
        index: &memex_search::SearchIndex,
        ops: &[FileOp],
    ) -> bool {
        let mut docs = Vec::new();
        for op in ops {
            let FileOp::Put { path, bytes } = op else { return false };
            if !crate::files::is_text_path(path.as_str()) {
                continue;
            }
            // Text that is not text is left to the careful path.
            let Ok(text) = std::str::from_utf8(bytes) else { return false };
            let links =
                if path.is_markdown() { memex_search::links::extract_links(text) } else { Vec::new() };
            if self.store.set_links(&brain.id, path.as_str(), &links).is_err() {
                return false;
            }
            docs.push((path.as_str().to_string(), text.to_string()));
        }
        index.upsert_many(&docs).is_ok()
    }
}

/// What a batch already knows of the brain it is written to.
#[derive(Default)]
struct Taken {
    /// Folders checked not to be files.
    folders: HashSet<String>,
}
