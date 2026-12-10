//! A headless sync client: keeps a local folder in step with one brain.
//!
//! The engine is transport-agnostic ([`Transport`]). Its safety rules:
//!
//! - a locally modified file is never deleted or overwritten by a pull: when
//!   both sides changed, the local version is pushed with its base and the
//!   server merges or keeps both;
//! - nothing received from the server can make it write outside its folder;
//! - every step leaves a state from which the next pass converges, whatever
//!   was or was not saved when the previous pass stopped.

use crate::ignore::{is_ignored, is_misnamed, TEMP_PREFIX};
use crate::protocol::*;
use memex_core::path::{is_prefix, join_under};
use memex_core::{content_hash, Error, ErrorKind, Level, NotePath, Result, MAX_FILE_SIZE};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Code of every error caused by the network rather than by the server's
/// answer. Callers treat it as "offline", never as a data problem.
pub const NETWORK_ERROR: &str = "error-network";

/// True when `e` only says that the server could not be reached.
pub fn is_network_error(e: &Error) -> bool {
    e.code == NETWORK_ERROR
}

/// How the client talks to the server.
pub trait Transport {
    fn snapshot(&self) -> Result<Snapshot>;
    fn changes(&self, since: i64) -> Result<ChangesPage>;
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>>;
    /// Writes the content [`Transport::blob`] would return to `out`, piece
    /// by piece when the transport can: a download then goes to the disk
    /// without being held in memory. An error of `out` (it refuses what
    /// goes past the largest file a brain accepts) is returned as it is.
    fn blob_to(&self, path: &str, hash: &str, out: &mut dyn BlobSink) -> Result<()> {
        out.put(&self.blob(path, hash)?)
    }
    fn push(&self, req: &PushRequest) -> Result<PushResponse>;
    /// Moves a file or a folder on the server, keeping its history. The
    /// default refuses, which makes the client fall back to delete + put.
    fn rename(&self, _from: &str, _to: &str) -> Result<()> {
        Err(Error::invalid("error-unsupported", "this transport cannot move files"))
    }
}

/// Where a download is written (see [`Transport::blob_to`]).
pub trait BlobSink {
    /// Takes the next piece of the content.
    fn put(&mut self, piece: &[u8]) -> Result<()>;
}

/// Margin over [`MAX_FILE_SIZE`] accepted in a download.
const DOWNLOAD_MARGIN: u64 = 1024 * 1024;

/// The largest download a client accepts: the largest file of a brain, and
/// a margin. No server sends more; one that tries is stopped there instead
/// of filling the memory or the disk of the device.
pub const MAX_DOWNLOAD: u64 = MAX_FILE_SIZE + DOWNLOAD_MARGIN;

/// The error for a download that goes past the bound.
pub(crate) fn download_too_large() -> Error {
    Error::new(ErrorKind::TooLarge, "error-too-large", "the server sent more than a file can hold")
}

/// A download on its way to a temporary file: hashed as it goes, and
/// refused past `limit`.
struct Download<'a> {
    file: &'a mut fs::File,
    hasher: blake3::Hasher,
    written: u64,
    limit: u64,
}

impl BlobSink for Download<'_> {
    fn put(&mut self, piece: &[u8]) -> Result<()> {
        self.written += piece.len() as u64;
        if self.written > self.limit {
            return Err(download_too_large());
        }
        self.hasher.update(piece);
        self.file.write_all(piece)?;
        Ok(())
    }
}

/// Size and modification time of a file when its hash was computed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatEntry {
    /// Nanoseconds since the UNIX epoch.
    pub mtime: i64,
    pub size: u64,
    pub hash: String,
}

/// Why a copy was set aside.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NoteKind {
    /// Overlapping edits: the copy is an ordinary, synced file.
    #[default]
    Conflict,
    /// The server refused a local edit; the copy is in the quarantine folder.
    Rejected,
    /// Access was withdrawn while the file had unsynced edits; the copy is
    /// in the quarantine folder.
    Orphaned,
}

/// A copy the user should look at. Kept until the copy is gone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConflictNote {
    /// Path of the file in the brain.
    pub path: String,
    /// Where the other version is: brain-relative for conflicts, prefixed
    /// with the quarantine label otherwise.
    pub conflict_path: String,
    #[serde(default)]
    pub kind: NoteKind,
}

/// What the client remembers between runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncState {
    pub cursor: i64,
    pub scope: String,
    /// For each synced path, the hash both sides last agreed on.
    pub files: BTreeMap<String, String>,
    /// Hashes of files that have not changed on disk since they were read,
    /// so that a pass does not read the whole tree again.
    #[serde(default)]
    pub stat: BTreeMap<String, StatEntry>,
    /// The caller's levels, from the last snapshot.
    #[serde(default)]
    pub access: Vec<AccessEntry>,
    /// Copies awaiting the user's attention.
    #[serde(default)]
    pub notes: Vec<ConflictNote>,
}

/// A local edit the server refused.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    pub path: String,
    pub code: String,
    pub message: String,
    /// Where the refused content was kept, when there was any.
    pub kept_as: Option<String>,
}

/// Summary of one sync pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncReport {
    pub downloaded: Vec<String>,
    pub uploaded: Vec<String>,
    pub deleted_locally: Vec<String>,
    pub deleted_remotely: Vec<String>,
    pub merged: Vec<String>,
    /// `(path, conflict copy)` pairs.
    pub conflicts: Vec<(String, String)>,
    /// `(path, error code)` for ops the server refused or that could not be
    /// applied locally.
    pub errors: Vec<(String, String)>,
    /// Remote renames applied as local moves: `(from, to)`.
    pub moved: Vec<(String, String)>,
    /// Local renames sent to the server as moves: `(from, to)`.
    pub renamed: Vec<(String, String)>,
    /// Locally modified files that are no longer visible on the server,
    /// moved to the quarantine folder: `(path, where)`.
    pub orphaned: Vec<(String, String)>,
    /// Local edits the server refused and that were rolled back.
    pub rejected: Vec<Rejection>,
    /// A full snapshot was taken (first run, or rights changed).
    pub full: bool,
    /// The caller's levels, when a snapshot was taken.
    pub access: Option<Vec<AccessEntry>>,
    /// `path → hash` of the replica when the pass ended.
    pub tree: BTreeMap<String, String>,
    /// Remote changes the replica now reflects, with what the server said
    /// about them, in the order they were applied.
    pub applied: Vec<AppliedChange>,
    /// Local changes the server does not have when the pass ends.
    pub pending: usize,
}

/// A remote change that the replica reflects after a pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppliedChange {
    pub path: String,
    /// Content hash after the change; `None` for a deletion.
    pub hash: Option<String>,
    pub author_name: Option<String>,
    pub via: Option<String>,
    pub client: Option<String>,
    pub at: Option<i64>,
    pub moved_from: Option<String>,
    pub moved_to: Option<String>,
}

/// What the server said about the latest change of a path.
#[derive(Debug, Clone, Default)]
struct Origin {
    author_name: Option<String>,
    via: Option<String>,
    client: Option<String>,
    at: Option<i64>,
    moved_from: Option<String>,
    moved_to: Option<String>,
}

type Origins = BTreeMap<String, Origin>;

fn applied(path: &str, hash: Option<&str>, origins: &Origins) -> AppliedChange {
    let origin = origins.get(path).cloned().unwrap_or_default();
    AppliedChange {
        path: path.to_string(),
        hash: hash.map(str::to_string),
        author_name: origin.author_name,
        via: origin.via,
        client: origin.client,
        at: origin.at,
        moved_from: origin.moved_from,
        moved_to: origin.moved_to,
    }
}

impl SyncReport {
    /// Nothing was transferred or changed on either side.
    pub fn is_noop(&self) -> bool {
        self.downloaded.is_empty()
            && self.uploaded.is_empty()
            && self.deleted_locally.is_empty()
            && self.deleted_remotely.is_empty()
            && self.merged.is_empty()
            && self.conflicts.is_empty()
            && self.errors.is_empty()
            && self.moved.is_empty()
            && self.renamed.is_empty()
            && self.orphaned.is_empty()
            && self.rejected.is_empty()
    }
}

/// The replica as it is on disk, compared with what was last synced.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalStatus {
    /// `path → hash` of every syncable file.
    pub tree: BTreeMap<String, String>,
    /// Number of local changes not yet on the server.
    pub pending: usize,
}

/// Returns a guard held while the client replaces, moves or deletes a file.
/// Lets an embedding application exclude its own writers for that moment.
pub type Gate = std::sync::Arc<dyn Fn() -> Box<dyn std::any::Any> + Send + Sync>;

/// Where files that must leave the replica without being lost are kept.
#[derive(Debug, Clone)]
pub struct Quarantine {
    /// A folder outside the replica. It is never synced.
    pub dir: PathBuf,
    /// How to present that folder in reports (for example
    /// `.memex-orphaned/agency`).
    pub label: String,
}

/// Told the caller's levels as soon as a snapshot arrives, before any file
/// is applied.
pub type AccessObserver = Box<dyn Fn(&[AccessEntry]) -> Result<()> + Send>;

pub struct SyncClient<T: Transport> {
    transport: T,
    root: PathBuf,
    state_path: PathBuf,
    pub device_id: String,
    pub device_name: String,
    quarantine: Option<Quarantine>,
    gate: Option<Gate>,
    on_access: Option<AccessObserver>,
    /// See [`MAX_DOWNLOAD`]; lowered by tests.
    max_download: u64,
}

/// Largest batch of content sent in one push request.
const PUSH_BATCH_BYTES: usize = 8 * 1024 * 1024;
/// Most ops in one push request (the server accepts more).
const PUSH_BATCH_OPS: usize = 500;
/// A hash is only cached for a file last modified this long before it was
/// read. A later write within the timestamp granularity of the file system
/// could otherwise leave size and time unchanged and go unnoticed.
const RACY_WINDOW_NS: i64 = 2_000_000_000;

/// How many times a scan is started over when the folder changes under it.
const SCAN_ATTEMPTS: u32 = 5;
/// Code of the error returned when the folder never held still: nothing is
/// wrong, the pass is simply due again.
pub const BUSY_ERROR: &str = "error-busy";

/// Code reported for a file or a folder that does not sync because of its
/// name (see `NotePath::parse` for what a name may be).
pub const MISNAMED_ERROR: &str = "error-path-invalid";

/// What a scan of the replica found.
struct Scanned {
    files: BTreeMap<String, LocalFile>,
    /// Files over the size limit.
    oversized: Vec<String>,
    /// Files and folders whose name no brain accepts.
    misnamed: Vec<String>,
}

/// Size and modification time, enough to notice that a file changed.
type Stamp = (i64, u64);

fn stamp_of(meta: &fs::Metadata) -> Stamp {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    (mtime, meta.len())
}

fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
struct LocalFile {
    hash: String,
    stamp: Stamp,
    /// The hash may go to the stat cache (see [`RACY_WINDOW_NS`]).
    cacheable: bool,
}

/// What the server lets the caller read, from a snapshot.
struct Visibility {
    access: Vec<AccessEntry>,
    roots: Vec<String>,
}

impl Visibility {
    fn can_read(&self, path: &str) -> bool {
        if self.access.is_empty() {
            self.roots.iter().any(|r| is_prefix(r, path))
        } else {
            level_at(&self.access, path) >= Level::Read
        }
    }
}

/// Working data of one pass.
struct Pass {
    local: BTreeMap<String, LocalFile>,
    report: SyncReport,
    /// A remote change could not be applied because the file moved under
    /// the pass (see [`Written::Skipped`]) and nothing guarantees that the
    /// push will settle it: the same changes must be looked at again.
    unsettled: bool,
}

enum Expect<'a> {
    /// Nothing may exist at the path.
    Absent,
    /// The file must still be the one that was scanned.
    Unchanged(&'a LocalFile),
}

enum Written {
    Done(Stamp),
    /// The file is not in the expected state any more: the user (or another
    /// program) touched it during the pass. Left alone; the next pass sees
    /// a local change.
    Skipped,
    /// Something on disk makes the write impossible (a folder where the file
    /// should go, a file where a folder is needed, a symbolic link).
    Blocked,
}

fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

fn stamp_text() -> String {
    let fmt = time::macros::format_description!("[year]-[month]-[day] [hour][minute]");
    time::OffsetDateTime::now_utc().format(&fmt).unwrap_or_default()
}

/// Server refusals that will not go away by retrying: the caller may not
/// write there (an unreadable path is reported as missing).
fn is_refusal(code: &str) -> bool {
    code == "error-forbidden" || code == "error-not-found"
}

impl<T: Transport> SyncClient<T> {
    /// `root` is the local folder; `state_path` a file outside of it.
    pub fn new(transport: T, root: &Path, state_path: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        Ok(SyncClient {
            transport,
            root: root.to_path_buf(),
            state_path: state_path.to_path_buf(),
            device_id: String::new(),
            device_name: "headless".into(),
            quarantine: None,
            gate: None,
            on_access: None,
            max_download: MAX_DOWNLOAD,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_max_download(&mut self, bytes: u64) {
        self.max_download = bytes;
    }

    /// Enables the quarantine: local edits the server refuses are rolled
    /// back, and files that leave the replica while holding unsynced edits
    /// are kept, both under `quarantine.dir`. Without it such files stay in
    /// place and are only reported.
    pub fn with_quarantine(mut self, quarantine: Quarantine) -> Self {
        self.quarantine = Some(quarantine);
        self
    }

    /// Sets the guard taken around every local replacement, move or delete.
    pub fn with_gate(mut self, gate: Gate) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Sets a function called with the caller's levels whenever a snapshot
    /// is taken, before its files are applied: an application showing the
    /// replica can then follow a change of rights without waiting for the
    /// transfers to end, and never shows more than the server allows.
    pub fn with_access_observer(mut self, observer: AccessObserver) -> Self {
        self.on_access = Some(observer);
        self
    }

    /// The transport this client talks through.
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// The saved state. A missing, empty or unreadable file is "no state":
    /// the next pass takes a snapshot and reconciles with what is on disk.
    ///
    /// A path that is not a valid name is forgotten here. A version of
    /// Memex that allowed more characters may have synced such a file; it
    /// is not scanned any more, and a tracked file that is not found by the
    /// scan reads as deleted locally. Forgotten, it is simply a file that
    /// does not sync: it stays on this device and on the server.
    pub fn state(&self) -> SyncState {
        let mut state: SyncState =
            fs::read(&self.state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        state.files.retain(|path, _| NotePath::parse(path).is_ok());
        state.stat.retain(|path, _| NotePath::parse(path).is_ok());
        state
    }

    fn save_state(&self, state: &SyncState) -> Result<()> {
        let dir = self.state_path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        // Written whole, flushed, then renamed: a crash leaves either the
        // previous state or the new one, never a truncated file.
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(state).map_err(Error::internal)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.state_path).map_err(|e| Error::internal(e.error))?;
        Ok(())
    }

    fn lock(&self) -> Option<Box<dyn std::any::Any>> {
        self.gate.as_ref().map(|gate| gate())
    }

    /// Validates the path: nothing coming from the server can escape `root`.
    /// Checked twice: the name must be one a brain accepts, and joined to
    /// the root by the rules of this platform it must still be below it.
    fn full_path(&self, path: &str) -> Result<PathBuf> {
        let p = NotePath::parse(path)?;
        if p.is_root() {
            return Err(Error::invalid("error-path-invalid", "the root is not a file"));
        }
        join_under(&self.root, p.as_str())
    }

    /// True when a component of `path` is a symbolic link: following it
    /// could lead outside the replica.
    fn crosses_symlink(&self, path: &str) -> bool {
        let mut full = self.root.clone();
        path.split('/').any(|segment| {
            full.push(segment);
            fs::symlink_metadata(&full).map(|m| m.file_type().is_symlink()).unwrap_or(false)
        })
    }

    fn write_local(&self, path: &str, bytes: &[u8], expect: Expect) -> Result<Written> {
        self.write_local_with(path, expect, |file| Ok(file.write_all(bytes)?))
    }

    /// Puts at `path` what `fill` writes, when the local file is in the
    /// `expect`ed state. `fill` writes to a temporary file next to the
    /// destination; if it fails nothing is left behind.
    fn write_local_with(
        &self,
        path: &str,
        expect: Expect,
        fill: impl FnOnce(&mut fs::File) -> Result<()>,
    ) -> Result<Written> {
        let full = self.full_path(path)?;
        if self.crosses_symlink(path) || full.is_dir() {
            return Ok(Written::Blocked);
        }
        let dir = full.parent().unwrap_or(&self.root);
        // The folders that are missing, deepest first: made below, and
        // removed again if the file never comes.
        let missing: Vec<&Path> = dir.ancestors().take_while(|folder| !folder.exists()).collect();
        if fs::create_dir_all(dir).is_err() {
            // A file sits where a folder is needed.
            return Ok(Written::Blocked);
        }
        let mut tmp = tempfile::Builder::new().prefix(TEMP_PREFIX).tempfile_in(dir)?;
        if let Err(e) = fill(tmp.as_file_mut()) {
            drop(tmp);
            for folder in missing {
                if fs::remove_dir(folder).is_err() {
                    break;
                }
            }
            return Err(e);
        }
        // The state will say that this content is on disk: make it true
        // before the state can be saved.
        tmp.as_file().sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o644))?;
        }
        let _guard = self.lock();
        match expect {
            Expect::Absent => {
                if let Err(e) = tmp.persist_noclobber(&full) {
                    return if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                        Ok(Written::Skipped)
                    } else {
                        Err(Error::internal(e.error))
                    };
                }
            }
            Expect::Unchanged(seen) => {
                match fs::symlink_metadata(&full) {
                    Ok(meta) if meta.is_file() && stamp_of(&meta) == seen.stamp => {}
                    _ => return Ok(Written::Skipped),
                }
                tmp.persist(&full).map_err(|e| Error::internal(e.error))?;
            }
        }
        Ok(Written::Done(stamp_of(&fs::metadata(&full)?)))
    }

    /// Removes folders left empty, up to the root.
    fn tidy(&self, full: &Path) {
        let mut dir = full.parent().map(Path::to_path_buf);
        while let Some(d) = dir.filter(|d| d != &self.root && d.starts_with(&self.root)) {
            if fs::remove_dir(&d).is_err() {
                break;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }

    /// Deletes a file if it is still the one that was scanned.
    fn delete_local(&self, path: &str, seen: &LocalFile) -> Result<bool> {
        let full = self.full_path(path)?;
        if self.crosses_symlink(path) {
            return Ok(false);
        }
        let _guard = self.lock();
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_file() && stamp_of(&meta) == seen.stamp => {}
            Ok(_) => return Ok(false),
            Err(_) => return Ok(true),
        }
        fs::remove_file(&full)?;
        self.tidy(&full);
        Ok(true)
    }

    /// Renames a file inside the replica if it is still the one that was
    /// scanned and nothing is in the way.
    fn move_local(&self, from: &str, seen: &LocalFile, to: &str) -> Result<bool> {
        let (src, dst) = (self.full_path(from)?, self.full_path(to)?);
        if self.crosses_symlink(from) || self.crosses_symlink(to) {
            return Ok(false);
        }
        let Some(dir) = dst.parent() else { return Ok(false) };
        if fs::create_dir_all(dir).is_err() {
            return Ok(false);
        }
        let _guard = self.lock();
        match fs::symlink_metadata(&src) {
            Ok(meta) if meta.is_file() && stamp_of(&meta) == seen.stamp => {}
            _ => return Ok(false),
        }
        if fs::symlink_metadata(&dst).is_ok() || fs::rename(&src, &dst).is_err() {
            return Ok(false);
        }
        self.tidy(&src);
        Ok(true)
    }

    /// A free path under the quarantine folder for `path`, tagged with
    /// `tag` when given. Returns `(absolute path, how to present it)`.
    fn quarantine_slot(&self, q: &Quarantine, path: &str, tag: Option<&str>) -> Result<(PathBuf, String)> {
        let p = NotePath::parse(path)?;
        let (stem, ext) = split_name(p.name());
        let parent = p.parent().unwrap_or_else(NotePath::root);
        for n in 1..1000 {
            let suffix = match (tag, n) {
                (None, 1) => String::new(),
                (None, n) => format!(" ({n})"),
                (Some(tag), 1) => format!(" ({tag} {})", stamp_text()),
                (Some(tag), n) => format!(" ({tag} {} {n})", stamp_text()),
            };
            let rel = parent.join(&format!("{stem}{suffix}{ext}"))?;
            let full = join_under(&q.dir, rel.as_str())?;
            if fs::symlink_metadata(&full).is_err() {
                return Ok((full, format!("{}/{}", q.label, rel)));
            }
        }
        Err(Error::internal("cannot find a free name in the quarantine folder"))
    }

    /// Moves a local file to the quarantine folder. `None` when the file is
    /// gone already.
    fn quarantine_file(&self, q: &Quarantine, path: &str, tag: Option<&str>) -> Result<Option<String>> {
        let full = self.full_path(path)?;
        let (dest, shown) = self.quarantine_slot(q, path, tag)?;
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        let _guard = self.lock();
        match fs::rename(&full, &dest) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            // The quarantine may be on another volume.
            Err(_) => {
                fs::copy(&full, &dest)?;
                fs::remove_file(&full)?;
            }
        }
        self.tidy(&full);
        Ok(Some(shown))
    }

    /// `path → hash` of every syncable local file, reading only the files
    /// whose size or modification time differ from `cache`. Also returns the
    /// files that are too large to sync, and the files and folders whose
    /// name no brain accepts.
    fn scan(&self, cache: &BTreeMap<String, StatEntry>) -> Result<Scanned> {
        struct Walk<'a> {
            cache: &'a BTreeMap<String, StatEntry>,
            started: i64,
            out: BTreeMap<String, LocalFile>,
            oversized: Vec<String>,
            misnamed: Vec<String>,
            /// Something listed was gone when it was looked at: the folder
            /// is being reorganized under the walk.
            unstable: bool,
        }
        fn walk(dir: &Path, prefix: &str, w: &mut Walk) -> Result<()> {
            let listing = match fs::read_dir(dir) {
                Ok(listing) => listing,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !prefix.is_empty() => {
                    w.unstable = true;
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            for entry in listing {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else { continue };
                let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                // Symbolic links are neither followed nor synced.
                let ft = entry.file_type()?;
                if ft.is_dir() {
                    // Skips reserved names and anything the server would refuse.
                    if NotePath::parse(&rel).is_ok() {
                        walk(&entry.path(), &rel, w)?;
                    } else if is_misnamed(&rel) {
                        w.misnamed.push(rel);
                    }
                } else if ft.is_file() && is_misnamed(&rel) {
                    w.misnamed.push(rel);
                } else if ft.is_file() && !is_ignored(&rel) {
                    let Ok(meta) = entry.metadata() else {
                        w.unstable = true;
                        continue;
                    };
                    let stamp = stamp_of(&meta);
                    if meta.len() > MAX_FILE_SIZE {
                        w.oversized.push(rel);
                        continue;
                    }
                    let cached = w.cache.get(&rel).filter(|c| (c.mtime, c.size) == stamp);
                    let hash = match cached {
                        Some(c) => c.hash.clone(),
                        None => match fs::read(entry.path()) {
                            Ok(bytes) => content_hash(&bytes),
                            Err(_) => {
                                w.unstable = true;
                                continue;
                            }
                        },
                    };
                    let cacheable = cached.is_some() || w.started - stamp.0 > RACY_WINDOW_NS;
                    w.out.insert(rel, LocalFile { hash, stamp, cacheable });
                }
            }
            Ok(())
        }
        // A file that was listed and then gone may have been deleted, or
        // moved along with its folder to a place the walk already passed:
        // the two cannot be told apart, and taking a move for a deletion
        // would push that deletion. Look again until the folder holds still.
        for attempt in 0..SCAN_ATTEMPTS {
            let mut w = Walk {
                cache,
                started: now_ns(),
                out: BTreeMap::new(),
                oversized: Vec::new(),
                misnamed: Vec::new(),
                unstable: false,
            };
            walk(&self.root, "", &mut w)?;
            if !w.unstable {
                // In the order the folder lists them, which is no order.
                w.misnamed.sort();
                return Ok(Scanned { files: w.out, oversized: w.oversized, misnamed: w.misnamed });
            }
            std::thread::sleep(std::time::Duration::from_millis(20 << attempt));
        }
        Err(Error::conflict(BUSY_ERROR, "the folder keeps changing; trying again shortly"))
    }

    /// Scans the replica like a pass would, with files that are too large
    /// standing for their last synced version so they are neither uploaded
    /// nor taken for deletions.
    fn scan_for_pass(
        &self,
        state: &SyncState,
        report: &mut SyncReport,
    ) -> Result<BTreeMap<String, LocalFile>> {
        let Scanned { files: mut local, oversized, misnamed } = self.scan(&state.stat)?;
        // Left where they are and said not to sync: renaming one is all it
        // takes to bring it in.
        for path in misnamed {
            report.errors.push((path, MISNAMED_ERROR.into()));
        }
        for path in oversized {
            if let Some(base) = state.files.get(&path) {
                local.insert(path.clone(), LocalFile { hash: base.clone(), stamp: (0, 0), cacheable: false });
            }
            report.errors.push((path, "error-too-large".into()));
        }
        Ok(local)
    }

    /// Compares the replica with the last synced state, without talking to
    /// the server.
    pub fn local_status(&self) -> Result<LocalStatus> {
        let state = self.state();
        let mut report = SyncReport::default();
        let local = self.scan_for_pass(&state, &mut report)?;
        let changed = local.iter().filter(|(path, f)| state.files.get(*path) != Some(&f.hash)).count();
        let deleted = state.files.keys().filter(|path| !local.contains_key(*path)).count();
        // Files that cannot be synced are still changes the server lacks.
        let unsyncable = report.errors.iter().filter(|(_, code)| code == "error-too-large").count();
        Ok(LocalStatus {
            tree: local.into_iter().map(|(path, f)| (path, f.hash)).collect(),
            pending: changed + deleted + unsyncable,
        })
    }

    fn record(pass: &mut Pass, path: &str, hash: &str, stamp: Stamp) {
        pass.local.insert(path.to_string(), LocalFile { hash: hash.to_string(), stamp, cacheable: false });
    }

    /// Downloads `hash` to `path` when the local file is in the `expect`ed
    /// state. Returns whether the replica now holds that version.
    fn fetch(
        &self,
        path: &str,
        hash: &str,
        expect: Expect,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<bool> {
        // Straight to a temporary file next to the destination, hashed on
        // the way: a large file is never held in memory.
        let mut actual = String::new();
        let written = self.write_local_with(path, expect, |file| {
            let mut download =
                Download { file, hasher: blake3::Hasher::new(), written: 0, limit: self.max_download };
            self.transport.blob_to(path, hash, &mut download)?;
            actual = download.hasher.finalize().to_hex().to_string();
            Ok(())
        });
        let written = match written {
            // More than a file can hold: this one is left out and said so,
            // the rest of the pass goes on.
            Err(e) if e.code == "error-too-large" => {
                pass.report.errors.push((path.to_string(), e.code));
                return Ok(false);
            }
            other => other?,
        };
        match written {
            Written::Done(stamp) => {
                // Record what was actually written: a server sending other
                // bytes than announced must not make them look synced.
                Self::record(pass, path, &actual, stamp);
                state.files.insert(path.to_string(), hash.to_string());
                Ok(true)
            }
            Written::Skipped => Ok(false),
            Written::Blocked => {
                pass.report.errors.push((path.to_string(), "error-exists".into()));
                Ok(false)
            }
        }
    }

    /// Brings the local copy to `remote` for one path, unless it was
    /// modified locally (then the push will sort it out).
    fn pull_one(
        &self,
        path: &str,
        remote: Option<&str>,
        visible: Option<&Visibility>,
        origins: &Origins,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<()> {
        let base = state.files.get(path).cloned();
        let loc = pass.local.get(path).cloned();
        let loc_hash = loc.as_ref().map(|f| f.hash.as_str());
        match remote {
            Some(hash) => {
                if loc_hash == Some(hash) {
                    state.files.insert(path.to_string(), hash.to_string());
                    // Also reported: an earlier pass may have written the
                    // file and died before saying so.
                    pass.report.applied.push(applied(path, Some(hash), origins));
                } else if loc_hash == base.as_deref() {
                    let expect = match &loc {
                        Some(seen) => Expect::Unchanged(seen),
                        None => Expect::Absent,
                    };
                    let before = pass.report.errors.len();
                    if self.fetch(path, hash, expect, state, pass)? {
                        pass.report.downloaded.push(path.to_string());
                        pass.report.applied.push(applied(path, Some(hash), origins));
                    } else if pass.report.errors.len() == before {
                        // Something appeared there since the scan. If it
                        // stays, the next pass pushes it; if it goes away
                        // again, only another look at this change brings
                        // the server's file.
                        pass.unsettled = true;
                    }
                }
                // else: changed on both sides; keep the base, push decides.
            }
            None => match (&loc, loc_hash == base.as_deref()) {
                (None, _) => {
                    state.files.remove(path);
                    pass.report.applied.push(applied(path, None, origins));
                }
                (Some(seen), true) => {
                    if self.delete_local(path, seen)? {
                        pass.local.remove(path);
                        state.files.remove(path);
                        pass.report.deleted_locally.push(path.to_string());
                        pass.report.applied.push(applied(path, None, origins));
                    }
                }
                (Some(_), false) => {
                    state.files.remove(path);
                    let hidden = visible.is_some_and(|v| !v.can_read(path));
                    // Out of sight on the server with edits it never
                    // received: pushing would be refused, deleting would
                    // lose them. Otherwise (deleted remotely but edited
                    // here) the file stays and is pushed again as a new one
                    // rather than silently lost.
                    if let (Some(q), true) = (&self.quarantine, hidden) {
                        if let Some(kept) = self.quarantine_file(q, path, None)? {
                            pass.local.remove(path);
                            state.notes.push(ConflictNote {
                                path: path.to_string(),
                                conflict_path: kept.clone(),
                                kind: NoteKind::Orphaned,
                            });
                            pass.report.orphaned.push((path.to_string(), kept));
                        }
                    }
                }
            },
        }
        Ok(())
    }

    /// Applies the latest remote state of a set of paths. `visible` is given
    /// when the set comes from a snapshot, where a missing file may have
    /// been deleted or hidden.
    fn apply_remote(
        &self,
        changes: BTreeMap<String, Option<String>>,
        visible: Option<&Visibility>,
        origins: &Origins,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<()> {
        // A name this client does not accept is not written, whatever the
        // server says (an older server, or one that means harm, may send
        // `D:x`, `NUL.md`, `../x`…). The file is left out and said not to
        // sync; the rest of the pass goes on.
        // Paths this replica never syncs are not tracked either, or their
        // absence from the next scan would read as a local deletion.
        let mut changes: BTreeMap<String, Option<String>> = changes
            .into_iter()
            .filter(|(path, remote)| {
                let valid = NotePath::parse(path).is_ok_and(|p| !p.is_root());
                let known = pass.report.errors.iter().any(|(p, code)| p == path && code == MISNAMED_ERROR);
                if !valid && remote.is_some() && !known {
                    pass.report.errors.push((path.clone(), MISNAMED_ERROR.into()));
                }
                valid && !is_ignored(path)
            })
            .collect();

        // A remote rename arrives as a delete and a put of the same content.
        // The local file follows it instead of being downloaded again. If it
        // holds unsynced edits they move along and are pushed to the new
        // path, with the renamed version as their base.
        let mut vanished: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (path, remote) in &changes {
            if remote.is_none() && pass.local.contains_key(path) {
                if let Some(base) = state.files.get(path) {
                    vanished.entry(base.clone()).or_default().push(path.clone());
                }
            }
        }
        let mut moves = Vec::new();
        for (path, remote) in &changes {
            let Some(hash) = remote else { continue };
            if pass.local.contains_key(path) || state.files.contains_key(path) {
                continue;
            }
            if let Some(from) = vanished.get_mut(hash).and_then(|list| list.pop()) {
                moves.push((from, path.clone(), hash.clone()));
            }
        }
        for (from, to, hash) in moves {
            let Some(seen) = pass.local.get(&from).cloned() else { continue };
            if self.move_local(&from, &seen, &to)? {
                pass.local.remove(&from);
                pass.local.insert(to.clone(), seen);
                state.files.remove(&from);
                state.files.insert(to.clone(), hash.clone());
                changes.remove(&from);
                changes.remove(&to);
                pass.report.applied.push(applied(&from, None, origins));
                pass.report.applied.push(applied(&to, Some(&hash), origins));
                pass.report.moved.push((from, to));
            }
        }

        // Deletions first: a file may have made way for a folder of the same
        // name, or the other way round.
        for (path, _) in changes.iter().filter(|(_, remote)| remote.is_none()) {
            self.pull_one(path, None, visible, origins, state, pass)?;
        }
        for (path, remote) in changes.iter().filter(|(_, remote)| remote.is_some()) {
            self.pull_one(path, remote.as_deref(), visible, origins, state, pass)?;
        }
        Ok(())
    }

    fn pull(&self, state: &mut SyncState, pass: &mut Pass) -> Result<()> {
        // No scope means no usable state: start from a snapshot.
        let mut page =
            if state.scope.is_empty() { None } else { Some(self.transport.changes(state.cursor)?) };
        let needs_full = match &page {
            Some(p) => p.scope != state.scope,
            None => true,
        };
        if needs_full {
            let snap = self.transport.snapshot()?;
            pass.report.full = true;
            if let Some(observer) = &self.on_access {
                observer(&snap.access)?;
            }
            let mut remote: BTreeMap<String, Option<String>> =
                snap.files.iter().map(|f| (f.path.clone(), Some(f.hash.clone()))).collect();
            // Tracked files that vanished from the snapshot were deleted, or
            // moved out of what we may see.
            for path in state.files.keys() {
                remote.entry(path.clone()).or_insert(None);
            }
            let visible = Visibility { access: snap.access.clone(), roots: snap.roots.clone() };
            // A snapshot only knows who touched each file last.
            let origins: Origins = snap
                .files
                .iter()
                .map(|f| {
                    let origin =
                        Origin { author_name: f.author_name.clone(), at: f.at, ..Default::default() };
                    (f.path.clone(), origin)
                })
                .collect();
            self.apply_remote(remote, Some(&visible), &origins, state, pass)?;
            state.cursor = snap.seq;
            state.access = snap.access.clone();
            pass.report.access = Some(snap.access);
            if pass.unsettled {
                // Without a scope the next pass takes a snapshot again.
                state.scope.clear();
                return Ok(());
            }
            state.scope = snap.scope;
            page = None;
        }
        loop {
            let p = match page.take() {
                Some(p) => p,
                None => self.transport.changes(state.cursor)?,
            };
            if p.scope != state.scope {
                // Rights changed while pulling: the next pass starts over
                // from a snapshot rather than trusting this page.
                state.scope.clear();
                return Ok(());
            }
            // Only the latest state of each path matters.
            let mut latest: BTreeMap<String, Option<String>> = BTreeMap::new();
            let mut origins = Origins::new();
            for c in &p.changes {
                latest.insert(c.path.clone(), if c.op == Op::Delete { None } else { c.hash.clone() });
                origins.insert(
                    c.path.clone(),
                    Origin {
                        author_name: c.author_name.clone(),
                        via: c.via.clone(),
                        client: c.client.clone(),
                        at: c.at,
                        moved_from: c.moved_from.clone(),
                        moved_to: c.moved_to.clone(),
                    },
                );
            }
            self.apply_remote(latest, None, &origins, state, pass)?;
            if pass.unsettled {
                // The cursor stays: replaying a page is harmless.
                return Ok(());
            }
            state.cursor = p.cursor;
            if !p.more {
                break;
            }
        }
        Ok(())
    }

    /// Sends local renames as moves, so that the server keeps one history
    /// and no content travels. Whatever cannot be moved stays in `puts` and
    /// `deletes` and goes through the ordinary path.
    fn push_renames(
        &self,
        puts: &mut Vec<String>,
        deletes: &mut Vec<String>,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<()> {
        // A rename shows as a tracked path that vanished and an untracked
        // file with the same content.
        let mut fresh: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for path in puts.iter().filter(|p| !state.files.contains_key(*p)) {
            if let Some(f) = pass.local.get(path) {
                fresh.entry(f.hash.clone()).or_default().push(path.clone());
            }
        }
        let mut pairs: Vec<(String, String)> = Vec::new();
        for from in deletes.iter() {
            let Some(candidates) = state.files.get(from).and_then(|hash| fresh.get_mut(hash)) else {
                continue;
            };
            if candidates.is_empty() {
                continue;
            }
            // Prefer the candidate that kept the file name (a move to
            // another folder) when several files share the content.
            let name = from.rsplit('/').next().unwrap_or_default();
            let at = candidates.iter().position(|c| c.rsplit('/').next() == Some(name)).unwrap_or(0);
            pairs.push((from.clone(), candidates.remove(at)));
        }
        if pairs.is_empty() {
            return Ok(());
        }

        let mut done: BTreeSet<(String, String)> = BTreeSet::new();
        // Whole folders first: one move on the server, and the rights
        // attached to the folder follow it.
        let mut folders: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();
        for (from, to) in &pairs {
            if let Some(dirs) = renamed_folder(from, to) {
                folders.entry(dirs).or_default().push((from.clone(), to.clone()));
            }
        }
        for ((from_dir, to_dir), members) in folders {
            let tracked = state.files.keys().filter(|p| is_prefix(&from_dir, p)).count();
            let left_behind = pass.local.keys().any(|p| is_prefix(&from_dir, p));
            let arrived = pass.local.keys().filter(|p| is_prefix(&to_dir, p)).count();
            if tracked != members.len() || arrived != members.len() || left_behind {
                continue;
            }
            match self.transport.rename(&from_dir, &to_dir) {
                Ok(()) => done.extend(members),
                Err(e) if is_network_error(&e) => return Err(e),
                // Refused (a hidden sub-folder, a name taken meanwhile…):
                // the files go one by one.
                Err(_) => {}
            }
        }
        for (from, to) in &pairs {
            if done.contains(&(from.clone(), to.clone())) {
                continue;
            }
            match self.transport.rename(from, to) {
                Ok(()) => {
                    done.insert((from.clone(), to.clone()));
                }
                Err(e) if is_network_error(&e) => return Err(e),
                Err(_) => {}
            }
        }
        for (from, to) in done {
            // The server moved whatever it had at `from`. If that was a
            // newer version than ours, the next pull brings it: the local
            // file equals the base recorded here, so it is simply updated.
            if let Some(hash) = state.files.remove(&from) {
                state.files.insert(to.clone(), hash);
            }
            puts.retain(|p| *p != to);
            deletes.retain(|p| *p != from);
            pass.report.renamed.push((from, to));
        }
        Ok(())
    }

    fn push(&self, state: &mut SyncState, pass: &mut Pass) -> Result<()> {
        let mut puts: Vec<String> = pass
            .local
            .iter()
            .filter(|(path, f)| state.files.get(*path) != Some(&f.hash))
            .map(|(path, _)| path.clone())
            .collect();
        let mut deletes: Vec<String> =
            state.files.keys().filter(|path| !pass.local.contains_key(*path)).cloned().collect();
        self.push_renames(&mut puts, &mut deletes, state, pass)?;

        let mut batch: Vec<PushOp> = Vec::new();
        let mut batch_bytes = 0;
        for path in deletes {
            let base = state.files.get(&path).cloned();
            batch.push(PushOp::Delete { path, base });
            if batch.len() >= PUSH_BATCH_OPS {
                self.push_batch(std::mem::take(&mut batch), state, pass)?;
            }
        }
        // Files are read one batch at a time, so that a large first upload
        // does not have to fit in memory.
        for path in puts {
            let full = self.full_path(&path)?;
            let Ok(meta) = fs::metadata(&full) else { continue };
            if meta.len() > MAX_FILE_SIZE {
                pass.report.errors.push((path, "error-too-large".into()));
                continue;
            }
            let Ok(bytes) = fs::read(&full) else { continue };
            // What is sent is what the results will be compared against.
            Self::record(pass, &path, &content_hash(&bytes), stamp_of(&meta));
            let op = PushOp::put(&path, state.files.get(&path).cloned(), &bytes);
            let size = match &op {
                PushOp::Put { content, .. } => content.len(),
                PushOp::Delete { .. } => 0,
            };
            if !batch.is_empty() && (batch_bytes + size > PUSH_BATCH_BYTES || batch.len() >= PUSH_BATCH_OPS) {
                self.push_batch(std::mem::take(&mut batch), state, pass)?;
                batch_bytes = 0;
            }
            batch_bytes += size;
            batch.push(op);
        }
        if !batch.is_empty() {
            self.push_batch(batch, state, pass)?;
        }
        Ok(())
    }

    fn push_batch(&self, ops: Vec<PushOp>, state: &mut SyncState, pass: &mut Pass) -> Result<()> {
        let req = PushRequest {
            device_id: Some(self.device_id.clone()).filter(|d| !d.is_empty()),
            device_name: Some(self.device_name.clone()),
            ops,
        };
        let res = self.transport.push(&req)?;
        for (op, result) in req.ops.iter().zip(res.results) {
            // The server answers in request order; an answer about another
            // path is not acted upon.
            let about = match &result {
                PushResult::Ok { path, .. }
                | PushResult::Merged { path, .. }
                | PushResult::Conflict { path, .. }
                | PushResult::Kept { path, .. }
                | PushResult::Error { path, .. } => path,
            };
            if about != op.path() {
                return Err(Error::internal("push results do not match the request"));
            }
            self.handle_result(op, result, state, pass)?;
        }
        // Each batch is settled on its own: saving here means an
        // interruption does not send it again.
        self.save_progress(state, pass)
    }

    /// Replaces the file that was pushed by another version, unless it was
    /// edited again in the meantime.
    fn replace_pushed(
        &self,
        path: &str,
        bytes: &[u8],
        hash: &str,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<bool> {
        let written = match pass.local.get(path).cloned() {
            Some(seen) => self.write_local(path, bytes, Expect::Unchanged(&seen))?,
            None => self.write_local(path, bytes, Expect::Absent)?,
        };
        match written {
            Written::Done(stamp) => {
                Self::record(pass, path, &content_hash(bytes), stamp);
                state.files.insert(path.to_string(), hash.to_string());
                Ok(true)
            }
            // The base stays what it was: the newer local edit goes out on
            // the next pass against the version it really started from.
            Written::Skipped => Ok(false),
            Written::Blocked => {
                pass.report.errors.push((path.to_string(), "error-exists".into()));
                Ok(false)
            }
        }
    }

    /// The server refused an op for good. Keeps the refused content aside
    /// and brings the file back to the server's version, so the replica
    /// does not show something that will never be accepted.
    fn roll_back(
        &self,
        q: &Quarantine,
        op: &PushOp,
        code: &str,
        message: &str,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<()> {
        let path = op.path();
        let mut kept_as = None;
        if let PushOp::Put { .. } = op {
            kept_as = self.quarantine_file(q, path, Some("rejected"))?;
            pass.local.remove(path);
        }
        if let Some(base) = state.files.get(path).cloned() {
            match self.transport.blob(path, &base) {
                Ok(bytes) => match self.write_local(path, &bytes, Expect::Absent)? {
                    Written::Done(stamp) => Self::record(pass, path, &content_hash(&bytes), stamp),
                    // Something reappeared there: the next pass looks at it.
                    Written::Skipped | Written::Blocked => {}
                },
                Err(e) if is_network_error(&e) => return Err(e),
                // Not readable any more: nothing to restore.
                Err(_) => {
                    state.files.remove(path);
                }
            }
        }
        if let Some(kept) = &kept_as {
            state.notes.push(ConflictNote {
                path: path.to_string(),
                conflict_path: kept.clone(),
                kind: NoteKind::Rejected,
            });
        }
        pass.report.rejected.push(Rejection {
            path: path.to_string(),
            code: code.to_string(),
            message: message.to_string(),
            kept_as,
        });
        Ok(())
    }

    fn handle_result(
        &self,
        op: &PushOp,
        result: PushResult,
        state: &mut SyncState,
        pass: &mut Pass,
    ) -> Result<()> {
        match result {
            PushResult::Ok { path, hash: Some(hash) } => {
                state.files.insert(path.clone(), hash);
                pass.report.uploaded.push(path);
            }
            PushResult::Ok { path, hash: None } => {
                state.files.remove(&path);
                if matches!(op, PushOp::Delete { .. }) {
                    pass.report.deleted_remotely.push(path);
                }
            }
            PushResult::Merged { path, hash, content } => {
                let Some(bytes) = decode(&content) else {
                    return Err(Error::internal("merged content is not valid base64"));
                };
                if self.replace_pushed(&path, &bytes, &hash, state, pass)? {
                    pass.report.merged.push(path);
                }
            }
            PushResult::Conflict { path, server_hash, conflict_path, conflict_hash } => {
                // Our version now lives in the conflict copy; take the server's.
                NotePath::parse(&conflict_path)?;
                if !pass.local.contains_key(&conflict_path) && !is_ignored(&conflict_path) {
                    self.fetch(&conflict_path, &conflict_hash, Expect::Absent, state, pass)?;
                }
                let bytes = self.transport.blob(&path, &server_hash)?;
                self.replace_pushed(&path, &bytes, &server_hash, state, pass)?;
                if !state.notes.iter().any(|n| n.conflict_path == conflict_path) {
                    state.notes.push(ConflictNote {
                        path: path.clone(),
                        conflict_path: conflict_path.clone(),
                        kind: NoteKind::Conflict,
                    });
                }
                pass.report.conflicts.push((path, conflict_path));
            }
            PushResult::Kept { path, server_hash } => {
                if self.fetch(&path, &server_hash, Expect::Absent, state, pass)? {
                    pass.report.downloaded.push(path);
                }
            }
            PushResult::Error { path, code, message } => {
                match &self.quarantine {
                    Some(q) if is_refusal(&code) => self.roll_back(q, op, &code, &message, state, pass)?,
                    // Kept in place and reported; the next pass tries again.
                    _ => {}
                }
                pass.report.errors.push((path, code));
            }
        }
        Ok(())
    }

    /// Brings the list of copies awaiting attention in line with the disk:
    /// a copy that is gone has been dealt with, and every file named like a
    /// conflict copy is listed, whichever device produced it.
    fn refresh_notes<'a>(
        &self,
        notes: &mut Vec<ConflictNote>,
        tree: impl Iterator<Item = &'a String> + Clone,
    ) {
        let present: BTreeSet<&String> = tree.clone().collect();
        notes.retain(|note| match note.kind {
            NoteKind::Conflict => present.contains(&note.conflict_path),
            NoteKind::Rejected | NoteKind::Orphaned => self.quarantine.as_ref().is_some_and(|q| {
                note.conflict_path
                    .strip_prefix(&q.label)
                    .map(|rel| q.dir.join(rel.trim_start_matches('/')).exists())
                    .unwrap_or(false)
            }),
        });
        for copy in tree {
            if let Some(path) = conflict_origin(copy) {
                if !notes.iter().any(|n| n.conflict_path == *copy) {
                    notes.push(ConflictNote { path, conflict_path: copy.clone(), kind: NoteKind::Conflict });
                }
            }
        }
    }

    /// The copies awaiting attention, given the replica as it is on disk.
    pub fn notes(&self, tree: &BTreeMap<String, String>) -> Vec<ConflictNote> {
        let mut notes = self.state().notes;
        self.refresh_notes(&mut notes, tree.keys());
        notes
    }

    /// Saves what is settled so far, with the hash cache.
    fn save_progress(&self, state: &mut SyncState, pass: &Pass) -> Result<()> {
        state.stat = pass
            .local
            .iter()
            .filter(|(_, f)| f.cacheable)
            .map(|(path, f)| {
                (path.clone(), StatEntry { mtime: f.stamp.0, size: f.stamp.1, hash: f.hash.clone() })
            })
            .collect();
        self.save_state(state)
    }

    /// One full pass: pull, push, save.
    ///
    /// On failure the progress made so far is saved too: every recorded
    /// hash is one both sides agreed on, and replaying the remaining remote
    /// changes later is harmless.
    pub fn sync_once(&self) -> Result<SyncReport> {
        let (report, outcome) = self.sync_pass();
        outcome.map(|_| report)
    }

    /// Like [`SyncClient::sync_once`], but the report is returned even when
    /// the pass fails: it then describes what was done before the failure,
    /// and the replica as it is.
    pub fn sync_pass(&self) -> (SyncReport, Result<()>) {
        let mut state = self.state();
        let mut report = SyncReport::default();
        let local = match self.scan_for_pass(&state, &mut report) {
            Ok(local) => local,
            Err(e) => return (report, Err(e)),
        };
        let mut pass = Pass { local, report, unsettled: false };

        let mut outcome = self.pull(&mut state, &mut pass);
        if outcome.is_ok() {
            outcome = self.save_progress(&mut state, &pass).and_then(|_| self.push(&mut state, &mut pass));
        }
        self.refresh_notes(&mut state.notes, pass.local.keys());
        let saved = self.save_progress(&mut state, &pass);
        let unsynced = pass.local.iter().filter(|(path, f)| state.files.get(*path) != Some(&f.hash)).count()
            + state.files.keys().filter(|path| !pass.local.contains_key(*path)).count();
        // Files that cannot be synced at all are changes the server lacks too.
        let unsyncable = pass.report.errors.iter().filter(|(_, code)| code == "error-too-large").count();
        pass.report.pending = unsynced + unsyncable;
        pass.report.tree = pass.local.into_iter().map(|(path, f)| (path, f.hash)).collect();
        (pass.report, outcome.and(saved))
    }
}

/// For a file named like a conflict copy (`plan (conflict Ada 2026-12-03
/// 1432).md`), the path of the file it is a copy of (`plan.md`).
pub fn conflict_origin(path: &str) -> Option<String> {
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    };
    let (stem, ext) = split_name(name);
    let inner = stem.strip_suffix(')')?;
    let (original, _) = inner.rsplit_once(" (conflict ")?;
    (!original.is_empty()).then(|| format!("{dir}{original}{ext}"))
}

/// When `from → to` can be explained by a folder being renamed (the trailing
/// segments are the same), returns `(old folder, new folder)`.
fn renamed_folder(from: &str, to: &str) -> Option<(String, String)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (from.split('/').collect(), to.split('/').collect());
    let common = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    if common == 0 || common >= a.len() || common >= b.len() {
        return None;
    }
    let (from_dir, to_dir) = (a[..a.len() - common].join("/"), b[..b.len() - common].join("/"));
    // A folder cannot move into itself, and the server refuses it.
    if is_prefix(&from_dir, &to_dir) || is_prefix(&to_dir, &from_dir) {
        return None;
    }
    Some((from_dir, to_dir))
}

/// Maps an HTTP error answer to the error vocabulary. An answer without a
/// Memex error body (a gateway, a captive portal) counts as a network
/// problem: it says nothing about the data.
pub(crate) fn error_from_status(status: u16, body: &serde_json::Value) -> Error {
    let kind = match status {
        401 => ErrorKind::Unauthorized,
        403 => ErrorKind::Forbidden,
        404 => ErrorKind::NotFound,
        409 => ErrorKind::Conflict,
        413 => ErrorKind::TooLarge,
        429 => ErrorKind::RateLimited,
        400..=499 => ErrorKind::Invalid,
        _ => ErrorKind::Internal,
    };
    Error::new(
        kind,
        body["error"]["code"].as_str().unwrap_or(NETWORK_ERROR),
        body["error"]["message"].as_str().unwrap_or("request failed").to_string(),
    )
}
