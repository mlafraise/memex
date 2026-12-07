use crate::{Event, Service};
use memex_core::perm::Access;
use memex_core::{
    content_hash, Action, Brain, Change, ChangeOp, Error, FileMeta, Level, NotePath, Principal, Result,
};
use memex_search::links::extract_links;
use memex_store::NewChange;
use memex_vault::{merge3, Author, FileOp, MergeOutcome};
use serde::Serialize;
use std::collections::BTreeMap;

/// One row of a brain's tree, as seen by one principal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TreeEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: i64,
    /// Content hash (files only).
    pub hash: Option<String>,
    pub updated_at: i64,
    pub updated_by: Option<String>,
    /// Effective level of the caller on this entry.
    pub level: Level,
    /// The folder has rights of its own (it does not simply inherit).
    pub restricted: bool,
    /// The note is archived, or replaced by another note.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

#[derive(Debug, Clone)]
pub struct FileContent {
    pub meta: FileMeta,
    pub bytes: Vec<u8>,
}

/// How a write treats a version it did not expect on the server.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteMode {
    /// Replace whatever is there.
    Overwrite,
    /// Fail if the file already exists.
    Create,
    /// Fail with a conflict unless the current hash is this one.
    IfMatch(String),
    /// The caller edited the version `base` (`None`: it believed the file did
    /// not exist). If the server moved on, merge; if that fails, keep both.
    Merge { base: Option<String> },
}

#[derive(Debug, Clone)]
pub enum WriteOutcome {
    /// The content was stored as given.
    Written { meta: FileMeta },
    /// The server already had exactly this content.
    Unchanged { meta: FileMeta },
    /// Concurrent edits were merged; `content` is what the file now holds.
    Merged { meta: FileMeta, content: Vec<u8> },
    /// Edits overlap. The server version was kept at `meta.path`; the
    /// caller's version was saved next to it as `conflict_path`.
    Conflict { meta: FileMeta, conflict_path: String, conflict_meta: FileMeta },
}

impl WriteOutcome {
    /// Metadata of the file at the path that was written to.
    pub fn meta(&self) -> &FileMeta {
        match self {
            WriteOutcome::Written { meta }
            | WriteOutcome::Unchanged { meta }
            | WriteOutcome::Merged { meta, .. }
            | WriteOutcome::Conflict { meta, .. } => meta,
        }
    }
}

/// Splits a file name into stem and extension (dot included).
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Hides the other end of a rename from someone who cannot read it: a file
/// moved out of (or into) a folder the caller does not see must not reveal
/// where it went (or came from).
pub fn redact_change(access: &Access, mut change: Change) -> Change {
    change.moved_from = change.moved_from.filter(|from| access.can_read(from));
    change.moved_to = change.moved_to.filter(|to| access.can_read(to));
    change
}

/// What a commit does besides applying its ops as the caller.
#[derive(Debug, Default)]
pub(crate) struct CommitOptions {
    /// The changes are on disk already: record them, write nothing.
    pub found: bool,
    /// `(from, to)` of the renames among the ops, so that the log says a
    /// file moved rather than that one vanished and another appeared.
    pub moves: Vec<(String, String)>,
    /// When the changes were made, if not now.
    pub at: Option<i64>,
    /// The single op is a save of the editor.
    pub autosave: Option<Autosave>,
}

/// How a save of the editor enters the history.
#[derive(Debug)]
pub(crate) struct Autosave {
    /// When the entry of the history it belongs to began.
    pub started: i64,
    /// The previous save of that entry, which this one replaces there.
    pub continues: Option<memex_store::AutosaveEntry>,
}

/// Saves of the editor to one note by one person make a single entry of the
/// history while they fall within this many seconds of the first of them.
/// The editor saves a little over a second after the last keystroke; this
/// is the finest grain at which the history of a note being typed is kept.
pub const AUTOSAVE_WINDOW_SECS: i64 = 300;

pub(crate) fn is_text_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".md", ".markdown", ".txt", ".canvas"].iter().any(|ext| lower.ends_with(ext))
}

pub(crate) fn forbidden_or_missing(access: &Access, path: &NotePath) -> Error {
    // Do not reveal whether an unreadable path exists.
    if access.can_read(path.as_str()) {
        Error::forbidden()
    } else {
        Error::not_found("file")
    }
}

impl Service {
    fn author(&self, p: &Principal) -> Author {
        let name = match &p.client {
            Some(client) => format!("{} (via {})", p.user_name, client),
            None => p.user_name.clone(),
        };
        Author { name, email: format!("{}@users.memex.invalid", p.user_id) }
    }

    /// Applies ops to disk + history, records them, updates the search index
    /// and broadcasts the changes. The caller has already authorized them
    /// and holds the brain's write lock.
    pub(crate) fn commit(
        &self,
        p: &Principal,
        brain: &Brain,
        ops: Vec<FileOp>,
        message: &str,
    ) -> Result<Vec<Change>> {
        self.commit_with(p, brain, ops, message, &CommitOptions::default())
    }

    pub(crate) fn commit_with(
        &self,
        p: &Principal,
        brain: &Brain,
        ops: Vec<FileOp>,
        message: &str,
        options: &CommitOptions,
    ) -> Result<Vec<Change>> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        // Files found on disk are there already: recording them cannot be
        // refused, only what Memex itself is asked to write.
        if !options.found {
            self.check_storage_quota(brain, &ops)?;
        }
        let vault = self.vault(brain)?;
        // The history of an encrypted brain names no file.
        let message = if self.is_encrypted(brain) { "Encrypted change" } else { message };
        let message = match &p.client {
            Some(client) => format!("{message}\n\nVia: {} ({client})", p.via.as_str()),
            None => format!("{message}\n\nVia: {}", p.via.as_str()),
        };
        // The commit of the save this one continues is replaced, when it is
        // still the latest of the brain: one entry, one commit.
        let replace = options
            .autosave
            .as_ref()
            .and_then(|a| a.continues.as_ref())
            .and_then(|e| e.commit_oid.as_deref());
        let applied = if options.found {
            vault.record_found(&ops, &self.author(p), &message)?
        } else {
            vault.apply_replacing(&ops, &self.author(p), &message, replace)?
        };
        let new: Vec<NewChange> = ops
            .iter()
            .zip(&applied.blobs)
            .map(|(op, blob)| {
                let (op_kind, hash, size) = match op {
                    FileOp::Put { bytes, .. } => {
                        (ChangeOp::Put, Some(content_hash(bytes)), bytes.len() as i64)
                    }
                    FileOp::Delete { .. } => (ChangeOp::Delete, None, 0),
                };
                NewChange {
                    path: op.path().as_str().to_string(),
                    op: op_kind,
                    hash,
                    size,
                    blob_oid: blob.clone(),
                    // Someone known by name only (a change made on another
                    // instance) has no account here.
                    author_id: Some(p.user_id.clone()).filter(|id| !id.is_empty()),
                    author_name: p.user_name.clone(),
                    via: p.via.as_str().to_string(),
                    client: p.client.clone(),
                    commit_oid: Some(applied.commit.clone()),
                    at: options.at,
                    moved_from: match op {
                        FileOp::Put { path, .. } => options
                            .moves
                            .iter()
                            .find(|(_, to)| to == path.as_str())
                            .map(|(from, _)| from.clone()),
                        FileOp::Delete { .. } => None,
                    },
                    moved_to: match op {
                        FileOp::Delete { path } => options
                            .moves
                            .iter()
                            .find(|(from, _)| from == path.as_str())
                            .map(|(_, to)| to.clone()),
                        FileOp::Put { .. } => None,
                    },
                }
            })
            .collect();
        let changes = match (&options.autosave, new.as_slice()) {
            (Some(autosave), [save]) => vec![self.store.record_autosave(
                &brain.id,
                save,
                autosave.started,
                autosave.continues.as_ref().map(|e| e.seq),
            )?],
            _ => self.store.record_changes(&brain.id, &new)?,
        };
        self.index_ops(brain, &ops);
        // What is known of the reads of a note follows it when it moves
        // and goes when it is deleted.
        for op in &ops {
            if let FileOp::Delete { path } = op {
                let to =
                    options.moves.iter().find(|(from, _)| from == path.as_str()).map(|(_, to)| to.as_str());
                self.reads_moved(brain, path.as_str(), to);
            }
        }
        for change in &changes {
            self.emit(Event::Changed { brain_id: brain.id.clone(), change: change.clone() });
        }
        Ok(changes)
    }

    /// Keeps the search index and the link graph in step with a write.
    /// Indexing problems are logged, never fatal: the file itself is safe.
    pub(crate) fn index_ops(&self, brain: &Brain, ops: &[FileOp]) {
        // Whatever happens below, files or links changed.
        let _changed = self.links.changing();
        let index = match self.index(brain) {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!("search index unavailable for {}: {e}", brain.slug);
                return;
            }
        };
        for op in ops {
            let path = op.path().as_str();
            let result = match op {
                FileOp::Put { bytes, .. } if is_text_path(path) => match std::str::from_utf8(bytes) {
                    Ok(text) => {
                        let links = if op.path().is_markdown() { extract_links(text) } else { Vec::new() };
                        self.store.set_links(&brain.id, path, &links).and_then(|_| index.upsert(path, text))
                    }
                    Err(_) => index.remove(path),
                },
                FileOp::Put { .. } => Ok(()),
                FileOp::Delete { .. } => index.remove(path),
            };
            if let Err(e) = result {
                let path = if self.is_encrypted(brain) { "(encrypted)" } else { path };
                tracing::warn!("cannot index {}:{path}: {e}", brain.slug);
            }
        }
    }

    // ----- reading ----------------------------------------------------

    /// The whole tree the principal can see, sorted by path.
    pub fn tree(&self, p: &Principal, brain_id: &str) -> Result<Vec<TreeEntry>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let vault = self.vault(&brain)?;
        let mut granted = std::collections::HashSet::new();
        for g in self.store.list_grants(&brain.id)? {
            if !g.path.is_empty() {
                granted.insert(self.plain_path(&brain.id, g.path)?);
            }
        }
        let mut out: BTreeMap<String, TreeEntry> = BTreeMap::new();
        let dir_entry = |path: &str| TreeEntry {
            path: path.to_string(),
            is_dir: true,
            size: 0,
            hash: None,
            updated_at: 0,
            updated_by: None,
            level: access.level(path),
            restricted: granted.contains(path) && access.can_read(path),
            archived: false,
        };
        for d in vault.scan()?.into_iter().filter(|e| e.is_dir) {
            if access.can_see_dir(&d.path) {
                out.insert(d.path.clone(), dir_entry(&d.path));
            }
        }
        let archived = self.archived_notes(&brain)?;
        for f in self.store.list_files(&brain.id)? {
            if !access.can_read(&f.path) {
                continue;
            }
            // Make sure every ancestor is listed even if the folder is gone from disk.
            let mut parent = NotePath::parse(&f.path)?.parent();
            while let Some(dir) = parent.filter(|d| !d.is_root()) {
                out.entry(dir.as_str().to_string()).or_insert_with(|| dir_entry(dir.as_str()));
                parent = dir.parent();
            }
            out.insert(
                f.path.clone(),
                TreeEntry {
                    level: access.level(&f.path),
                    is_dir: false,
                    size: f.size,
                    hash: Some(f.hash),
                    updated_at: f.updated_at,
                    updated_by: f.updated_by,
                    restricted: false,
                    archived: archived.contains(&f.path),
                    path: f.path,
                },
            );
        }
        Ok(out.into_values().collect())
    }

    pub fn read(&self, p: &Principal, brain_id: &str, path: &str) -> Result<FileContent> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !access.can(&path, Action::Read) {
            return Err(Error::not_found("file"));
        }
        let meta = self.store.get_file(&brain.id, path.as_str())?.ok_or_else(|| Error::not_found("file"))?;
        let bytes = self.vault(&brain)?.read(&path)?;
        self.store.mark_read(&brain.id, Some(path.as_str()))?;
        self.note_read(p, &brain, path.as_str());
        Ok(FileContent { meta, bytes })
    }

    /// Metadata only (no content read).
    pub fn stat(&self, p: &Principal, brain_id: &str, path: &str) -> Result<FileMeta> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !access.can(&path, Action::Read) {
            return Err(Error::not_found("file"));
        }
        self.store.get_file(&brain.id, path.as_str())?.ok_or_else(|| Error::not_found("file"))
    }

    /// Past versions are only served for a path that still holds a file, or
    /// to an owner of the path. Rights are attached to paths, so the history
    /// of a path that was moved away or deleted could otherwise be read by
    /// whoever can read that (now empty) location today.
    fn can_read_past(&self, brain: &Brain, access: &Access, path: &NotePath) -> Result<bool> {
        if !access.can(path, Action::Read) {
            return Ok(false);
        }
        Ok(access.level(path.as_str()) >= Level::Owner
            || self.store.get_file(&brain.id, path.as_str())?.is_some())
    }

    /// Changes of one file, most recent first.
    pub fn history(&self, p: &Principal, brain_id: &str, path: &str, limit: i64) -> Result<Vec<Change>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !self.can_read_past(&brain, &access, &path)? {
            return Err(Error::not_found("file"));
        }
        // Whoever lists versions may ask for any of them next.
        self.store.mark_read(&brain.id, Some(path.as_str()))?;
        let changes = self.store.path_history(&brain.id, path.as_str(), limit.clamp(1, 500))?;
        Ok(changes.into_iter().map(|c| redact_change(&access, c)).collect())
    }

    /// Content of `path` as it was at change `seq`.
    pub fn read_version(&self, p: &Principal, brain_id: &str, path: &str, seq: i64) -> Result<Vec<u8>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !self.can_read_past(&brain, &access, &path)? {
            return Err(Error::not_found("file"));
        }
        self.store.mark_read(&brain.id, Some(path.as_str()))?;
        let oid = self
            .store
            .blob_for_seq(&brain.id, path.as_str(), seq)?
            .ok_or_else(|| Error::not_found("version"))?;
        self.vault(&brain)?.read_version(&path, &oid)
    }

    /// Content of a past version identified by its content hash (sync).
    pub fn read_by_hash(&self, p: &Principal, brain_id: &str, path: &str, hash: &str) -> Result<Vec<u8>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let path = NotePath::parse(path)?;
        if !access.can(&path, Action::Read) {
            return Err(Error::not_found("file"));
        }
        self.store.mark_read(&brain.id, Some(path.as_str()))?;
        if let Some(meta) = self.store.get_file(&brain.id, path.as_str())? {
            if meta.hash == hash {
                return self.vault(&brain)?.read(&path);
            }
        }
        if !self.can_read_past(&brain, &access, &path)? {
            return Err(Error::not_found("version"));
        }
        let oid = self
            .store
            .blob_for_hash(&brain.id, path.as_str(), hash)?
            .ok_or_else(|| Error::not_found("version"))?;
        self.vault(&brain)?.read_version(&path, &oid)
    }

    /// Latest changes the principal can see, most recent first.
    pub fn recent_changes(&self, p: &Principal, brain_id: &str, limit: usize) -> Result<Vec<Change>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let limit = limit.clamp(1, 500);
        self.store.mark_read(&brain.id, None)?;
        let raw = self.store.recent_changes(&brain.id, (limit * 5) as i64)?;
        Ok(raw
            .into_iter()
            .filter(|c| access.can_read(&c.path))
            .take(limit)
            .map(|c| redact_change(&access, c))
            .collect())
    }

    /// Changes after `since` the principal can see, oldest first, plus the
    /// sequence number the caller is now up to date with.
    pub fn changes_since(
        &self,
        p: &Principal,
        brain_id: &str,
        since: i64,
        limit: i64,
    ) -> Result<(Vec<Change>, i64)> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let limit = limit.clamp(1, 5000);
        // The caller learns the hash of every version listed, and may hold
        // any of them as the base of a later edit.
        self.store.mark_read(&brain.id, None)?;
        let raw = self.store.changes_since(&brain.id, since, limit)?;
        let cursor =
            if (raw.len() as i64) < limit { brain.seq } else { raw.last().map(|c| c.seq).unwrap_or(since) };
        let visible =
            raw.into_iter().filter(|c| access.can_read(&c.path)).map(|c| redact_change(&access, c)).collect();
        Ok((visible, cursor.max(since)))
    }

    /// Notes that the caller was given the list of the brain's files with
    /// their hashes, to hold as the bases of later edits (a sync snapshot).
    pub fn mark_listed(&self, brain_id: &str) -> Result<()> {
        self.store.mark_read(brain_id, None)
    }

    // ----- writing ----------------------------------------------------

    pub fn write(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        bytes: Vec<u8>,
        mode: WriteMode,
    ) -> Result<WriteOutcome> {
        self.write_as(p, brain_id, path, bytes, mode, false)
    }

    /// A save of the editor: [`Service::write`], except for how the change
    /// enters the history. Successive saves of one note by one person make
    /// a single entry while they fall within [`AUTOSAVE_WINDOW_SECS`] of the
    /// first: the entry shows the latest of them.
    ///
    /// Nothing changes for whoever follows the brain: each save is a change
    /// of its own in the log, with its own sequence number, and a version
    /// that anyone but its writer was given stays readable by its hash.
    /// Only versions nobody else ever saw are dropped.
    ///
    /// It applies to a person saving through the web interface on top of
    /// the version they hold. Anything else — another interface, an AI
    /// client, a creation, a merge, a conflict — is recorded as by
    /// [`Service::write`].
    pub fn autosave(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        bytes: Vec<u8>,
        mode: WriteMode,
    ) -> Result<WriteOutcome> {
        self.write_as(p, brain_id, path, bytes, mode, true)
    }

    fn write_as(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        bytes: Vec<u8>,
        mode: WriteMode,
        autosave: bool,
    ) -> Result<WriteOutcome> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        // Held from the first look at the file to the end of the change:
        // the decision below is made on what the index says now.
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let path = NotePath::parse(path)?;
        if !access.can(&path, Action::Write) {
            return Err(forbidden_or_missing(&access, &path));
        }
        if bytes.len() as u64 > memex_core::MAX_FILE_SIZE {
            return Err(Error::new(
                memex_core::ErrorKind::TooLarge,
                "error-too-large",
                "file exceeds the 50 MB limit",
            ));
        }
        let mut current = self.store.get_file(&brain.id, path.as_str())?;
        if current.is_none() {
            // A file put there outside of Memex and not reconciled yet (an
            // editor, a sync pass still running): record it first, so that
            // this write is judged against it like against any existing
            // version, and so that it stays in the history.
            let vault = self.vault(&brain)?;
            if let Ok(found) = vault.read(&path) {
                self.commit_with(
                    &Self::external_principal(),
                    &brain,
                    vec![FileOp::Put { path: path.clone(), bytes: found }],
                    "External changes",
                    &CommitOptions { found: true, ..Default::default() },
                )?;
                current = self.store.get_file(&brain.id, path.as_str())?;
            }
        }
        let new_hash = content_hash(&bytes);
        let verb = if current.is_some() { "Update" } else { "Create" };

        // A creation is an entry of its own, and so is what does not come
        // from a person typing in the web interface.
        let autosave = autosave
            && current.is_some()
            && p.via == memex_core::Via::Web
            && p.client.is_none()
            && !p.user_id.is_empty();
        let store_as_given = |bytes: Vec<u8>| -> Result<WriteOutcome> {
            let autosave = if autosave { Some(self.autosave_entry(p, &brain, &path)?) } else { None };
            self.commit_with(
                p,
                &brain,
                vec![FileOp::Put { path: path.clone(), bytes }],
                &format!("{verb} {path}"),
                &CommitOptions { autosave, ..Default::default() },
            )?;
            Ok(WriteOutcome::Written { meta: self.must_stat(&brain, &path)? })
        };

        match (&mode, current) {
            (_, Some(cur)) if cur.hash == new_hash => Ok(WriteOutcome::Unchanged { meta: cur }),
            (WriteMode::Create, Some(_)) => {
                Err(Error::conflict("error-exists", "a file with this name already exists"))
            }
            (WriteMode::IfMatch(expected), Some(cur)) if &cur.hash != expected => {
                Err(Error::conflict("error-conflict", "the file was changed by someone else in the meantime"))
            }
            (WriteMode::IfMatch(_), None) => {
                Err(Error::conflict("error-conflict", "the file no longer exists"))
            }
            (WriteMode::Merge { base }, Some(cur)) if base.as_deref() != Some(cur.hash.as_str()) => {
                self.merge_write(p, &brain, &path, bytes, base.as_deref(), cur)
            }
            _ => store_as_given(bytes),
        }
    }

    /// Where a save of the editor made now goes: into the entry the
    /// previous save of the same person opened, while that entry is younger
    /// than the window; into a new entry otherwise.
    fn autosave_entry(&self, p: &Principal, brain: &Brain, path: &NotePath) -> Result<Autosave> {
        let now = memex_core::now();
        let window = self.autosave_window.load(std::sync::atomic::Ordering::Relaxed);
        let continues = self
            .store
            .open_autosave_entry(&brain.id, path.as_str(), &p.user_id, p.via.as_str())?
            .filter(|entry| (0..window).contains(&(now - entry.started)));
        Ok(Autosave { started: continues.as_ref().map_or(now, |entry| entry.started), continues })
    }

    fn must_stat(&self, brain: &Brain, path: &NotePath) -> Result<FileMeta> {
        self.store
            .get_file(&brain.id, path.as_str())?
            .ok_or_else(|| Error::internal("file vanished after write"))
    }

    /// The server version differs from the one the caller started from.
    fn merge_write(
        &self,
        p: &Principal,
        brain: &Brain,
        path: &NotePath,
        ours: Vec<u8>,
        base: Option<&str>,
        current: FileMeta,
    ) -> Result<WriteOutcome> {
        let vault = self.vault(brain)?;
        let theirs = vault.read(path)?;
        // A caller with no memory of this file (a sync client that lost its
        // state) sending a version the file already went through is behind,
        // not in conflict: it gets the current version.
        if base.is_none()
            && self.store.blob_for_hash(&brain.id, path.as_str(), &content_hash(&ours))?.is_some()
        {
            return Ok(WriteOutcome::Merged { meta: current, content: theirs });
        }
        if path.is_markdown() {
            if let (Ok(ours_text), Ok(theirs_text)) =
                (std::str::from_utf8(&ours), std::str::from_utf8(&theirs))
            {
                // Without a known base, merge against an empty document: only
                // identical or purely additive edits will go through.
                let base_bytes = match base {
                    Some(hash) => match self.store.blob_for_hash(&brain.id, path.as_str(), hash)? {
                        Some(oid) => vault.read_version(path, &oid).unwrap_or_default(),
                        None => Vec::new(),
                    },
                    None => Vec::new(),
                };
                let base_text = String::from_utf8(base_bytes).unwrap_or_default();
                if let MergeOutcome::Clean(merged) = merge3(&base_text, ours_text, theirs_text) {
                    let merged = merged.into_bytes();
                    if content_hash(&merged) == current.hash {
                        return Ok(WriteOutcome::Merged { meta: current, content: merged });
                    }
                    self.commit(
                        p,
                        brain,
                        vec![FileOp::Put { path: path.clone(), bytes: merged.clone() }],
                        &format!("Merge {path}"),
                    )?;
                    return Ok(WriteOutcome::Merged { meta: self.must_stat(brain, path)?, content: merged });
                }
            }
        }
        // A client that never received the answer to an earlier push sends
        // the same content again: point it at the copy made then instead of
        // piling up duplicates.
        if let Some(existing) = self.existing_conflict_copy(p, brain, path, &ours)? {
            return Ok(WriteOutcome::Conflict {
                meta: current,
                conflict_path: existing.path.clone(),
                conflict_meta: existing,
            });
        }
        // Keep both: the caller's version goes to a conflict file.
        let conflict = self.conflict_path(brain, path, &p.user_name)?;
        if !self.access(p, brain)?.can(&conflict, Action::Write) {
            // The caller may write this one file but not its folder: there is
            // nowhere to keep its version, so nothing is written.
            return Err(Error::conflict(
                "error-conflict",
                "the file was changed by someone else in the meantime",
            ));
        }
        self.commit(
            p,
            brain,
            vec![FileOp::Put { path: conflict.clone(), bytes: ours }],
            &format!("Conflict copy of {path}"),
        )?;
        Ok(WriteOutcome::Conflict {
            meta: current,
            conflict_path: conflict.as_str().to_string(),
            conflict_meta: self.must_stat(brain, &conflict)?,
        })
    }

    /// A conflict copy of `path`, next to it, that already holds exactly
    /// `ours` and that the caller can read.
    fn existing_conflict_copy(
        &self,
        p: &Principal,
        brain: &Brain,
        path: &NotePath,
        ours: &[u8],
    ) -> Result<Option<FileMeta>> {
        let (stem, ext) = split_name(path.name());
        let parent = path.parent().unwrap_or_else(NotePath::root);
        let prefix = format!("{stem} (conflict ");
        let suffix = format!("){ext}");
        let hash = content_hash(ours);
        let access = self.access(p, brain)?;
        let siblings = if parent.is_root() {
            self.store.list_files(&brain.id)?
        } else {
            self.store.list_files_under(&brain.id, parent.as_str())?
        };
        Ok(siblings.into_iter().find(|f| {
            f.hash == hash
                && access.can_read(&f.path)
                && NotePath::parse(&f.path).ok().is_some_and(|candidate| {
                    candidate.parent().as_ref() == Some(&parent)
                        && candidate.name().starts_with(&prefix)
                        && candidate.name().ends_with(&suffix)
                })
        }))
    }

    /// `note (conflict Ada 2026-12-02 1432).md`, made unique if needed.
    fn conflict_path(&self, brain: &Brain, path: &NotePath, user: &str) -> Result<NotePath> {
        let (stem, ext) = split_name(path.name());
        let who: String = user
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
            .take(40)
            .collect();
        let fmt = time::macros::format_description!("[year]-[month]-[day] [hour][minute]");
        let stamp = time::OffsetDateTime::now_utc().format(&fmt).unwrap_or_default();
        let parent = path.parent().unwrap_or_else(NotePath::root);
        let vault = self.vault(brain)?;
        for n in 1..1000 {
            let suffix = if n == 1 { String::new() } else { format!(" {n}") };
            let candidate = parent.join(&format!("{stem} (conflict {} {stamp}{suffix}){ext}", who.trim()))?;
            if self.store.get_file(&brain.id, candidate.as_str())?.is_none() && !vault.is_dir(&candidate) {
                return Ok(candidate);
            }
        }
        Err(Error::internal("cannot find a free conflict file name"))
    }

    /// Creates an empty folder.
    pub fn mkdir(&self, p: &Principal, brain_id: &str, path: &str) -> Result<()> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let path = NotePath::parse(path)?;
        if path.is_root() {
            return Err(Error::invalid("error-path-invalid", "invalid path"));
        }
        if !access.can(&path, Action::Write) {
            return Err(forbidden_or_missing(&access, &path));
        }
        if self.store.get_file(&brain.id, path.as_str())?.is_some() {
            return Err(Error::conflict("error-exists", "a file with this name already exists"));
        }
        self.vault(&brain)?.create_dir(&path)?;
        self.emit(Event::ScopeChanged { brain_id: brain.id, user_id: None });
        Ok(())
    }

    /// Files at or below `path` — all of which the caller must be able to
    /// write, otherwise the whole operation is refused.
    ///
    /// A narrower right anywhere below `path` refuses it too, whether or not
    /// that sub-folder holds files, so the answer says nothing about what a
    /// hidden folder contains.
    fn writable_subtree(
        &self,
        p: &Principal,
        brain: &Brain,
        access: &Access,
        path: &NotePath,
    ) -> Result<Vec<FileMeta>> {
        if !self.admin_reads_all(p) {
            for (granted, _) in self.store.user_grants(&brain.id, &p.user_id)? {
                let granted = self.plain_path(&brain.id, granted)?;
                if memex_core::path::is_prefix(path.as_str(), &granted)
                    && access.level(&granted) < Level::Editor
                {
                    return Err(Error::forbidden());
                }
            }
        }
        let files = self.store.list_files_under(&brain.id, path.as_str())?;
        for f in &files {
            if access.level(&f.path) < Level::Editor {
                return Err(Error::forbidden());
            }
        }
        Ok(files)
    }

    /// Deletes a file, or a folder and everything in it. With `if_match`, a
    /// file is only deleted if it still has that hash. Returns the number of
    /// files deleted.
    pub fn delete(&self, p: &Principal, brain_id: &str, path: &str, if_match: Option<&str>) -> Result<usize> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        // Held from the first look at the file to the end of the change:
        // the decision below is made on what the index says now.
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let path = NotePath::parse(path)?;
        if path.is_root() {
            return Err(Error::invalid("error-path-invalid", "the root cannot be deleted"));
        }
        if !access.can(&path, Action::Write) {
            return Err(forbidden_or_missing(&access, &path));
        }
        let vault = self.vault(&brain)?;
        if let Some(meta) = self.store.get_file(&brain.id, path.as_str())? {
            if let Some(expected) = if_match {
                if meta.hash != expected {
                    return Err(Error::conflict(
                        "error-conflict",
                        "the file was changed by someone else in the meantime",
                    ));
                }
            }
            self.commit(p, &brain, vec![FileOp::Delete { path: path.clone() }], &format!("Delete {path}"))?;
            return Ok(1);
        }
        if !vault.is_dir(&path) {
            return Err(Error::not_found("file"));
        }
        let files = self.writable_subtree(p, &brain, &access, &path)?;
        let ops = files
            .iter()
            .map(|f| Ok(FileOp::Delete { path: NotePath::parse(&f.path)? }))
            .collect::<Result<Vec<_>>>()?;
        self.commit(p, &brain, ops, &format!("Delete folder {path}"))?;
        vault.remove_empty_dir(&path)?;
        self.store.delete_grants_under(&brain.id, &self.stored_path(&brain.id, path.as_str())?)?;
        self.emit(Event::ScopeChanged { brain_id: brain.id.clone(), user_id: None });
        Ok(files.len())
    }

    /// Moves or renames a file or a folder. Rights attached to a moved folder
    /// follow it.
    pub fn rename(&self, p: &Principal, brain_id: &str, from: &str, to: &str) -> Result<()> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        // Held from the first look at the file to the end of the change:
        // the decision below is made on what the index says now.
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let from = NotePath::parse(from)?;
        let to = NotePath::parse(to)?;
        if from.is_root() || to.is_root() || to.starts_with(&from) {
            return Err(Error::invalid("error-path-invalid", "invalid move"));
        }
        if !access.can(&from, Action::Write) {
            return Err(forbidden_or_missing(&access, &from));
        }
        if !access.can(&to, Action::Write) {
            return Err(Error::forbidden());
        }
        let vault = self.vault(&brain)?;
        // The disk is asked too: a file may be there that the index has not
        // heard of yet, and a move must never replace it.
        if self.store.get_file(&brain.id, to.as_str())?.is_some() || vault.is_dir(&to) || vault.is_file(&to) {
            return Err(Error::conflict("error-exists", "something with this name already exists"));
        }
        if self.store.get_file(&brain.id, from.as_str())?.is_some() {
            let bytes = vault.read(&from)?;
            let moves = vec![(from.as_str().to_string(), to.as_str().to_string())];
            self.commit_with(
                p,
                &brain,
                vec![FileOp::Delete { path: from.clone() }, FileOp::Put { path: to.clone(), bytes }],
                &format!("Move {from} to {to}"),
                &CommitOptions { moves, ..Default::default() },
            )?;
            return Ok(());
        }
        if !vault.is_dir(&from) {
            return Err(Error::not_found("file"));
        }
        let files = self.writable_subtree(p, &brain, &access, &from)?;
        let mut ops = Vec::with_capacity(files.len() * 2);
        let mut moves = Vec::with_capacity(files.len());
        for f in &files {
            let src = NotePath::parse(&f.path)?;
            let dst = src.rebase(&from, &to).ok_or_else(|| Error::internal("path outside moved folder"))?;
            if access.level(dst.as_str()) < Level::Editor {
                return Err(Error::forbidden());
            }
            let bytes = vault.read(&src)?;
            moves.push((src.as_str().to_string(), dst.as_str().to_string()));
            ops.push(FileOp::Delete { path: src });
            ops.push(FileOp::Put { path: dst, bytes });
        }
        // Recreate the folder structure (including empty folders) at the destination.
        let sub_dirs: Vec<NotePath> = vault
            .scan()?
            .into_iter()
            .filter(|e| e.is_dir)
            .filter_map(|e| NotePath::parse(&e.path).ok())
            .filter(|d| d.starts_with(&from))
            .collect();
        self.commit_with(
            p,
            &brain,
            ops,
            &format!("Move folder {from} to {to}"),
            &CommitOptions { moves, ..Default::default() },
        )?;
        vault.create_dir(&to)?;
        for d in sub_dirs {
            if let Some(dst) = d.rebase(&from, &to) {
                vault.create_dir(&dst)?;
            }
        }
        vault.remove_empty_dir(&from)?;
        self.store.rebase_grants(
            &brain.id,
            &self.stored_path(&brain.id, from.as_str())?,
            &self.stored_path(&brain.id, to.as_str())?,
        )?;
        self.emit(Event::ScopeChanged { brain_id: brain.id.clone(), user_id: None });
        Ok(())
    }

    /// Full-text search restricted to what the principal can read.
    pub fn search(
        &self,
        p: &Principal,
        brain_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<memex_search::Hit>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        self.index(&brain)?.search(query, limit.clamp(1, 100), &|path| access.can_read(path))
    }
}
