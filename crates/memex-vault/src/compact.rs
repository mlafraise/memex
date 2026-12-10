//! Compaction of a history repository.
//!
//! Every commit leaves a handful of loose objects: one file each, however
//! small. Compaction gathers the loose objects that are still in use into
//! one pack file and removes the others, which appear when a commit is
//! replaced (see [`crate::Vault::apply_replacing`]).
//!
//! What is in use: everything reachable from `HEAD`, and the blobs the
//! caller lists as referenced. The second set matters because a version
//! whose commit was replaced is no longer reachable from `HEAD`, yet stays
//! readable for as long as the change log points at its blob.
//!
//! The work is safe against writers and against being interrupted:
//!
//! - A pack and its index are complete and flushed to disk under a
//!   temporary name before they get their final name, and every object in
//!   them is read back and checked before the first loose file is deleted.
//!   Stopped at any point, the repository holds every object at least once.
//! - Nothing is deleted on the word of a look taken while commits could be
//!   written. The slow part (walking the history, writing the pack) runs
//!   beside writers; the deletion runs under the lock every commit takes,
//!   after looking again at what `HEAD` and the change log refer to now.
//!
//! Compaction never needs the key of an encrypted brain: it moves objects
//! as they are stored.

use crate::history::{git_err, open_options, repo_lock};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use gix::objs::{CommitRefIter, Find, Kind, TreeRefIter};
use gix::odb::Header;
use gix::ObjectId;
use memex_core::{Error, Result};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// When a history is worth compacting.
#[derive(Debug, Clone)]
pub struct CompactOptions {
    /// Fewer loose objects than this are left alone: a pack for a handful
    /// of objects saves nothing.
    pub min_loose: usize,
    /// From this many packs on, everything in use is rewritten into a
    /// single pack and the others are removed. Each run adds at most one
    /// pack, and a reader looks an object up in every pack.
    pub max_packs: usize,
}

impl Default for CompactOptions {
    fn default() -> Self {
        CompactOptions { min_loose: 64, max_packs: 8 }
    }
}

/// What a compaction did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactReport {
    /// Objects written to the new pack.
    pub packed: usize,
    /// Loose object files removed: now in a pack, or in use by nothing.
    pub loose_removed: usize,
    /// Older packs removed after their content was rewritten.
    pub packs_removed: usize,
}

/// Leftovers of an interrupted run are removed once they are this old.
const STALE: Duration = Duration::from_secs(3600);
const TMP_PREFIX: &str = "tmp-memex-";

struct Layout {
    objects: PathBuf,
    packs: PathBuf,
}

impl Layout {
    fn loose_path(&self, id: &ObjectId) -> PathBuf {
        let hex = id.to_string();
        self.objects.join(&hex[..2]).join(&hex[2..])
    }

    fn is_loose(&self, id: &ObjectId) -> bool {
        self.loose_path(id).is_file()
    }

    /// Ids of the loose objects.
    fn loose(&self) -> Result<Vec<ObjectId>> {
        let mut out = Vec::new();
        for dir in fs::read_dir(&self.objects)? {
            let dir = dir?;
            let Ok(prefix) = dir.file_name().into_string() else { continue };
            if prefix.len() != 2 || !dir.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(dir.path())? {
                let Ok(rest) = file?.file_name().into_string() else { continue };
                if let Ok(id) = ObjectId::from_hex(format!("{prefix}{rest}").as_bytes()) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// Paths of the pack indexes (`pack-*.idx`), sorted.
    fn pack_indexes(&self) -> Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(&self.packs) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.starts_with("pack-") && name.ends_with(".idx") {
                out.push(path);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Removes what an interrupted run left behind: temporary files, and
    /// packs that never got their index (git ignores those).
    fn remove_leftovers(&self) {
        let Ok(entries) = fs::read_dir(&self.packs) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let orphan =
                name.starts_with("pack-") && name.ends_with(".pack") && !path.with_extension("idx").exists();
            if !(name.starts_with(TMP_PREFIX) || orphan) {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|at| SystemTime::now().duration_since(at).ok())
                .is_some_and(|age| age > STALE);
            if old {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Removes a file that may be read-only (loose objects are).
fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let mut permissions = fs::metadata(path)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            fs::set_permissions(path, permissions)?;
            fs::remove_file(path)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn sync_dir(dir: &Path) {
    // Not every platform can flush a directory; where it cannot, the
    // rename is as durable as the file system makes it.
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
}

/// Adds to `out` what a commit or a tree refers to, with its kind.
fn references(kind: Kind, data: &[u8], hash: gix::hash::Kind, out: &mut Vec<(ObjectId, Kind)>) -> Result<()> {
    match kind {
        Kind::Commit => {
            out.push((CommitRefIter::from_bytes(data, hash).tree_id().map_err(git_err)?, Kind::Tree));
            out.extend(CommitRefIter::from_bytes(data, hash).parent_ids().map(|id| (id, Kind::Commit)));
        }
        Kind::Tree => {
            for entry in TreeRefIter::from_bytes(data, hash) {
                let entry = entry.map_err(git_err)?;
                // A commit in a tree is a submodule: it lives elsewhere.
                if entry.mode.is_commit() {
                    continue;
                }
                let kind = if entry.mode.is_tree() { Kind::Tree } else { Kind::Blob };
                out.push((entry.oid.to_owned(), kind));
            }
        }
        Kind::Blob | Kind::Tag => {}
    }
    Ok(())
}

/// The commit `HEAD` points at; `None` for a history without a commit.
/// A `HEAD` that cannot be read is an error, never an empty history.
fn head_commit(repo: &gix::Repository) -> Result<Option<ObjectId>> {
    Ok(repo.head().map_err(git_err)?.id().map(|id| id.detach()))
}

fn parse_ids(hex: Vec<String>) -> Vec<ObjectId> {
    hex.iter().filter_map(|h| ObjectId::from_hex(h.as_bytes()).ok()).collect()
}

/// Where an object went in the pack: its id, the CRC-32 of its entry and
/// the offset of that entry.
type PackEntry = (ObjectId, u32, u64);

/// A pack being written: `PACK`, version 2, the entries, a checksum.
struct PackWriter {
    out: BufWriter<File>,
    hasher: gix::hash::Hasher,
    offset: u64,
    /// `(id, crc32 of the entry, offset of the entry)`.
    entries: Vec<PackEntry>,
}

impl PackWriter {
    fn new(file: File, count: u32) -> Result<PackWriter> {
        let mut writer = PackWriter {
            out: BufWriter::new(file),
            hasher: gix::hash::hasher(gix::hash::Kind::Sha1),
            offset: 0,
            entries: Vec::with_capacity(count as usize),
        };
        let mut header = Vec::with_capacity(12);
        header.extend_from_slice(b"PACK");
        header.extend_from_slice(&2u32.to_be_bytes());
        header.extend_from_slice(&count.to_be_bytes());
        writer.put(&header)?;
        Ok(writer)
    }

    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes)?;
        self.hasher.update(bytes);
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// Appends one whole (non-delta) object.
    fn add(&mut self, id: ObjectId, kind: Kind, data: &[u8]) -> Result<()> {
        let type_bits: u8 = match kind {
            Kind::Commit => 1,
            Kind::Tree => 2,
            Kind::Blob => 3,
            Kind::Tag => 4,
        };
        // Type and size: 4 bits of size next to the type, then 7 at a time.
        let mut size = data.len() as u64;
        let mut entry = Vec::with_capacity(data.len() / 2 + 16);
        let mut byte = (type_bits << 4) | (size & 0x0f) as u8;
        size >>= 4;
        while size != 0 {
            entry.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        entry.push(byte);
        let mut deflate = ZlibEncoder::new(entry, Compression::default());
        deflate.write_all(data)?;
        let entry = deflate.finish()?;
        self.entries.push((id, crc32fast::hash(&entry), self.offset));
        self.put(&entry)
    }

    /// Ends the pack and flushes it to disk. Returns its checksum and the
    /// entries, for the index.
    fn finish(mut self) -> Result<(ObjectId, Vec<PackEntry>)> {
        let checksum = self.hasher.try_finalize().map_err(git_err)?;
        self.out.write_all(checksum.as_slice())?;
        let file = self.out.into_inner().map_err(|e| Error::internal(e.to_string()))?;
        file.sync_all()?;
        Ok((checksum, self.entries))
    }
}

/// Writes the index (version 2) of a pack and flushes it to disk.
fn write_index(file: File, mut entries: Vec<PackEntry>, pack_checksum: &ObjectId) -> Result<()> {
    entries.sort_by_key(|entry| entry.0);
    let mut bytes = Vec::with_capacity(8 + 256 * 4 + entries.len() * 28 + 40);
    bytes.extend_from_slice(b"\xfftOc");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    // For each first byte, how many ids start with it or a smaller one.
    let mut fanout = [0u32; 256];
    for (id, _, _) in &entries {
        fanout[id.as_slice()[0] as usize] += 1;
    }
    let mut total = 0u32;
    for count in fanout {
        total += count;
        bytes.extend_from_slice(&total.to_be_bytes());
    }
    for (id, _, _) in &entries {
        bytes.extend_from_slice(id.as_slice());
    }
    for (_, crc, _) in &entries {
        bytes.extend_from_slice(&crc.to_be_bytes());
    }
    // Offsets that do not fit 31 bits go to a second table of 64-bit ones.
    let mut large = Vec::new();
    for (_, _, offset) in &entries {
        if *offset < 0x8000_0000 {
            bytes.extend_from_slice(&(*offset as u32).to_be_bytes());
        } else {
            bytes.extend_from_slice(&(0x8000_0000u32 | large.len() as u32).to_be_bytes());
            large.push(*offset);
        }
    }
    for offset in large {
        bytes.extend_from_slice(&offset.to_be_bytes());
    }
    bytes.extend_from_slice(pack_checksum.as_slice());
    let mut hasher = gix::hash::hasher(gix::hash::Kind::Sha1);
    hasher.update(&bytes);
    bytes.extend_from_slice(hasher.try_finalize().map_err(git_err)?.as_slice());
    let mut file = file;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Compacts the history repository in `git_dir` if it is worth it.
///
/// `referenced` lists the blob ids the change log points at. It is called
/// twice: before the pack is built, and again under the repository lock
/// before anything is deleted.
///
/// Returns `None` when there was nothing to do, or when another compaction
/// of this repository is running.
pub fn compact_history(
    git_dir: &Path,
    referenced: &dyn Fn() -> Result<Vec<String>>,
    options: &CompactOptions,
) -> Result<Option<CompactReport>> {
    compact(git_dir, referenced, options, &|| {})
}

/// [`compact_history`]; `before_deleting` runs once the pack is in place
/// and before the repository lock is taken, where writers can still work.
fn compact(
    git_dir: &Path,
    referenced: &dyn Fn() -> Result<Vec<String>>,
    options: &CompactOptions,
    before_deleting: &dyn Fn(),
) -> Result<Option<CompactReport>> {
    if !git_dir.join("HEAD").exists() {
        return Ok(None);
    }
    // One compaction of a repository at a time.
    let running = repo_lock(&git_dir.join("compaction"));
    let Ok(_running) = running.try_lock() else { return Ok(None) };

    let layout = Layout { objects: git_dir.join("objects"), packs: git_dir.join("objects").join("pack") };
    layout.remove_leftovers();
    let old_packs = layout.pack_indexes()?;
    // Everything in use is rewritten, instead of adding to what is packed.
    let full = old_packs.len() >= options.max_packs.max(1);

    // The order matters: an object is written before anything refers to
    // it, so whatever `HEAD` and the change log refer to at this point is
    // on disk when the loose objects are listed next.
    let repo = gix::open_opts(git_dir, open_options()).map_err(git_err)?;
    let hash = repo.object_hash();
    let listed = parse_ids(referenced()?);
    let head = head_commit(&repo)?;
    let loose = layout.loose()?;
    if loose.len() < options.min_loose && !full {
        return Ok(None);
    }
    let loose_set: HashSet<ObjectId> = loose.iter().copied().collect();

    // What goes into the new pack. When adding to what is packed, the walk
    // stops at packed objects: a pack only ever received objects together
    // with everything they refer to.
    let mut keep: Vec<(ObjectId, Kind)> = Vec::new();
    let mut seen: HashSet<ObjectId> = HashSet::new();
    let mut stack: Vec<(ObjectId, Kind)> = head.map(|id| (id, Kind::Commit)).into_iter().collect();
    let mut buf = Vec::new();
    while let Some((id, kind)) = stack.pop() {
        if seen.contains(&id) || (!full && !loose_set.contains(&id)) {
            continue;
        }
        if kind != Kind::Blob {
            let object = repo
                .objects
                .try_find(&id, &mut buf)
                .map_err(git_err)?
                .ok_or_else(|| Error::internal(format!("history error: object {id} is missing")))?;
            references(object.kind, object.data, hash, &mut stack)?;
        }
        seen.insert(id);
        keep.push((id, kind));
    }
    for id in listed {
        let present = if full {
            repo.objects.try_header(&id).map_err(git_err)?.is_some()
        } else {
            loose_set.contains(&id)
        };
        if present && seen.insert(id) {
            keep.push((id, Kind::Blob));
        }
    }

    let mut report = CompactReport::default();
    let mut new_index: Option<PathBuf> = None;
    if !keep.is_empty() {
        fs::create_dir_all(&layout.packs)?;
        let tmp_pack =
            tempfile::Builder::new().prefix(TMP_PREFIX).suffix(".pack").tempfile_in(&layout.packs)?;
        let tmp_index =
            tempfile::Builder::new().prefix(TMP_PREFIX).suffix(".idx").tempfile_in(&layout.packs)?;
        let count =
            u32::try_from(keep.len()).map_err(|_| Error::internal("history error: too many objects"))?;
        let mut pack = PackWriter::new(tmp_pack.as_file().try_clone()?, count)?;
        for (id, _) in &keep {
            let object = repo
                .objects
                .try_find(id, &mut buf)
                .map_err(git_err)?
                .ok_or_else(|| Error::internal(format!("history error: object {id} is missing")))?;
            pack.add(*id, object.kind, object.data)?;
        }
        let (checksum, entries) = pack.finish()?;
        write_index(tmp_index.as_file().try_clone()?, entries, &checksum)?;
        // The pack is named after what it holds, as git does.
        let mut ids: Vec<ObjectId> = keep.iter().map(|(id, _)| *id).collect();
        ids.sort();
        let mut name = gix::hash::hasher(gix::hash::Kind::Sha1);
        for id in &ids {
            name.update(id.as_slice());
        }
        let name = format!("pack-{}", name.try_finalize().map_err(git_err)?);
        let (pack_path, index_path) =
            (layout.packs.join(format!("{name}.pack")), layout.packs.join(format!("{name}.idx")));
        // Readers look for indexes: the pack is in place before its index.
        tmp_pack.persist(&pack_path).map_err(|e| Error::internal(e.error))?;
        tmp_index.persist(&index_path).map_err(|e| Error::internal(e.error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Read-only, as git makes its packs, and readable by no one the
            // history folder itself is closed to.
            let folder = fs::metadata(&layout.packs)?.permissions().mode();
            for path in [&pack_path, &index_path] {
                fs::set_permissions(path, fs::Permissions::from_mode(0o444 & folder))?;
            }
        }
        sync_dir(&layout.packs);

        // Before anything is deleted: every object reads back from the
        // new pack, through a reader that knows nothing of how it was
        // written, and is the object its id says.
        let written = gix::odb::pack::Bundle::at(&index_path, hash).map_err(git_err)?;
        let mut inflate = gix::zlib::Inflate::default();
        for (id, _) in &keep {
            let intact = written
                .find(id, &mut buf, &mut inflate, &mut gix::odb::pack::cache::Never)
                .ok()
                .flatten()
                .is_some_and(|(object, _)| {
                    gix::objs::compute_hash(hash, object.kind, object.data).is_ok_and(|found| found == *id)
                });
            if !intact {
                return Err(Error::internal(format!(
                    "history error: object {id} does not read back from the new pack; nothing was removed"
                )));
            }
        }
        report.packed = keep.len();
        new_index = Some(index_path);
    }

    before_deleting();
    // From here on no commit is being written.
    let lock = repo_lock(git_dir);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(index) = &new_index {
        if !index.exists() {
            // The repository was replaced under us (a conversion).
            return Ok(None);
        }
    }
    let repo = gix::open_opts(git_dir, open_options()).map_err(git_err)?;
    // Loose objects that came into use since the first look: a commit made
    // meanwhile may refer to an object that was in use by nothing before.
    // The walk goes through whatever is not in the new pack; when adding to
    // what is packed it stops at packed objects, as above.
    let mut in_use: HashSet<ObjectId> = HashSet::new();
    // An object in use that only an older pack holds: that pack must stay.
    let mut only_in_old_pack = false;
    let mut visited: HashSet<ObjectId> = HashSet::new();
    let mut stack: Vec<(ObjectId, Kind)> =
        head_commit(&repo)?.map(|id| (id, Kind::Commit)).into_iter().collect();
    while let Some((id, kind)) = stack.pop() {
        if seen.contains(&id) || !visited.insert(id) {
            continue;
        }
        if layout.is_loose(&id) {
            in_use.insert(id);
        } else if full {
            only_in_old_pack = true;
        } else {
            continue;
        }
        if kind != Kind::Blob {
            let object = repo
                .objects
                .try_find(&id, &mut buf)
                .map_err(git_err)?
                .ok_or_else(|| Error::internal(format!("history error: object {id} is missing")))?;
            references(object.kind, object.data, hash, &mut stack)?;
        }
    }
    for id in parse_ids(referenced()?) {
        if seen.contains(&id) {
            continue;
        }
        if layout.is_loose(&id) {
            in_use.insert(id);
        } else if full && repo.objects.try_header(&id).map_err(git_err)?.is_some() {
            only_in_old_pack = true;
        }
    }

    // Loose objects listed at the start, unless they came into use: they
    // are in the new pack, or in use by nothing. Objects written since
    // were not listed and are left for the next run.
    for id in &loose {
        if !in_use.contains(id) && remove_file(&layout.loose_path(id)).is_ok() {
            report.loose_removed += 1;
        }
    }
    if full && !only_in_old_pack {
        for index in &old_packs {
            if new_index.as_ref() == Some(index) || index.with_extension("keep").exists() {
                continue;
            }
            // The index first: without it the pack is not looked at. A pack
            // that cannot be removed now (a reader holds it open, on some
            // systems) is rewritten and removed by a later run.
            if remove_file(index).is_ok() {
                for extension in ["pack", "rev", "bitmap"] {
                    let _ = remove_file(&index.with_extension(extension));
                }
                report.packs_removed += 1;
            }
        }
        sync_dir(&layout.packs);
    }
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Author, FileOp, Vault};
    use memex_core::NotePath;
    use std::cell::RefCell;

    struct Env {
        dir: tempfile::TempDir,
        vault: Vault,
        /// What the change log would point at.
        blobs: RefCell<Vec<String>>,
    }

    const EVERY_TIME: CompactOptions = CompactOptions { min_loose: 1, max_packs: 1000 };

    impl Env {
        fn new() -> Env {
            let dir = tempfile::tempdir().unwrap();
            let vault = Vault::open(&dir.path().join("brain"), &dir.path().join("history.git")).unwrap();
            Env { dir, vault, blobs: RefCell::default() }
        }

        fn git_dir(&self) -> PathBuf {
            self.dir.path().join("history.git")
        }

        fn layout(&self) -> Layout {
            Layout { objects: self.git_dir().join("objects"), packs: self.git_dir().join("objects/pack") }
        }

        /// Saves `text` at `path`; returns `(commit, blob)`.
        fn save(&self, path: &str, text: &str, replace: Option<&str>) -> (String, String) {
            let author = Author { name: "Ada".into(), email: "ada@example.test".into() };
            let ops = [FileOp::Put { path: NotePath::parse(path).unwrap(), bytes: text.as_bytes().to_vec() }];
            let applied = self.vault.apply_replacing(&ops, &author, "save", replace).unwrap();
            let blob = applied.blobs[0].clone().unwrap();
            self.blobs.borrow_mut().push(blob.clone());
            (applied.commit, blob)
        }

        fn forget(&self, blob: &str) {
            self.blobs.borrow_mut().retain(|b| b != blob);
        }

        fn compact(&self, options: &CompactOptions) -> Option<CompactReport> {
            compact_history(&self.git_dir(), &|| Ok(self.blobs.borrow().clone()), options).unwrap()
        }

        fn text(&self, blob: &str) -> Option<String> {
            self.vault.read_blob(blob).ok().map(|bytes| String::from_utf8(bytes).unwrap())
        }

        /// `git fsck` agrees that the repository is whole, where there is a git.
        fn fsck(&self) {
            let Ok(out) = std::process::Command::new("git")
                .arg("--git-dir")
                .arg(self.git_dir())
                .args(["fsck", "--strict", "--no-dangling"])
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .output()
            else {
                return;
            };
            assert!(out.status.success(), "git fsck: {}", String::from_utf8_lossy(&out.stderr));
            assert!(out.stderr.is_empty(), "git fsck: {}", String::from_utf8_lossy(&out.stderr));
        }
    }

    #[test]
    fn loose_objects_go_into_a_pack_and_every_version_still_reads() {
        let e = Env::new();
        let saved: Vec<(String, String)> = (0..40)
            .map(|i| (format!("version {i} {}", "text ".repeat(i * 7)), format!("Notes/n{}.md", i % 5)))
            .map(|(text, path)| (e.save(&path, &text, None).1, text))
            .collect();
        let loose = e.layout().loose().unwrap().len();
        assert!(loose >= 40 * 3, "a save leaves a blob, trees and a commit: {loose}");

        let report = e.compact(&EVERY_TIME).unwrap();
        assert_eq!(report.packed, loose);
        assert_eq!(report.loose_removed, loose);
        assert!(e.layout().loose().unwrap().is_empty());
        assert_eq!(e.layout().pack_indexes().unwrap().len(), 1);
        for (blob, text) in &saved {
            assert_eq!(e.text(blob).as_deref(), Some(text.as_str()));
        }
        assert_eq!(e.vault.commit_count().unwrap(), 40);
        e.fsck();

        // The history goes on, and the next run only handles what is new.
        let (_, blob) = e.save("Notes/n1.md", "after", None);
        let report = e.compact(&EVERY_TIME).unwrap();
        assert!(report.packed >= 3 && report.packed < 10, "{report:?}");
        assert_eq!(e.text(&blob).as_deref(), Some("after"));
        assert_eq!(e.vault.commit_count().unwrap(), 41);
        assert_eq!(e.layout().pack_indexes().unwrap().len(), 2);
        e.fsck();
        // Nothing to do: nothing done.
        assert_eq!(e.compact(&EVERY_TIME), None);
    }

    #[test]
    fn few_loose_objects_are_left_alone() {
        let e = Env::new();
        e.save("a.md", "one", None);
        assert_eq!(e.compact(&CompactOptions::default()), None);
        assert!(!e.layout().loose().unwrap().is_empty());
    }

    #[test]
    fn a_replaced_commit_goes_and_its_blob_stays_while_referenced() {
        let e = Env::new();
        let (_, first) = e.save("a.md", "created", None);
        let (c1, kept) = e.save("a.md", "typed once", None);
        let (c2, dropped) = e.save("a.md", "typed twice", Some(&c1));
        let (c3, last) = e.save("a.md", "typed three times", Some(&c2));
        assert_eq!(e.vault.commit_count().unwrap(), 2, "the three saves are one commit");
        // Replacing something that is not the latest commit is a plain commit.
        let (c4, _) = e.save("b.md", "other", Some(&c1));
        assert_eq!(e.vault.commit_count().unwrap(), 3);
        assert_ne!(c3, c4);

        // The log lets go of one of the replaced versions.
        e.forget(&dropped);
        let before = e.layout().loose().unwrap().len();
        let report = e.compact(&EVERY_TIME).unwrap();
        assert!(report.packed < before, "replaced commits and their trees are not packed: {report:?}");
        assert_eq!(report.loose_removed, before);
        assert_eq!(e.text(&first).as_deref(), Some("created"));
        assert_eq!(e.text(&kept).as_deref(), Some("typed once"), "referenced, though no commit reaches it");
        assert_eq!(e.text(&last).as_deref(), Some("typed three times"));
        assert_eq!(e.text(&dropped), None);
        e.fsck();
    }

    #[test]
    fn many_packs_are_rewritten_into_one() {
        let e = Env::new();
        let mut saved = Vec::new();
        for i in 0..4 {
            let text = format!("round {i}");
            saved.push((e.save("a.md", &text, None).1, text));
            e.compact(&EVERY_TIME).unwrap();
        }
        // A version that was packed, then let go of.
        let (gone, _) = saved.remove(1);
        let (c, typed) = e.save("a.md", "typed", None);
        e.compact(&EVERY_TIME).unwrap();
        e.save("a.md", "typed more", Some(&c));
        e.forget(&gone);
        assert_eq!(e.layout().pack_indexes().unwrap().len(), 5);

        let report = e.compact(&CompactOptions { min_loose: 1000, max_packs: 5 }).unwrap();
        assert_eq!(report.packs_removed, 5);
        assert_eq!(e.layout().pack_indexes().unwrap().len(), 1);
        assert!(e.layout().loose().unwrap().is_empty());
        // The vault opened before all this still finds everything.
        for (blob, text) in &saved {
            assert_eq!(e.text(blob).as_deref(), Some(text.as_str()));
        }
        assert_eq!(e.text(&typed).as_deref(), Some("typed"), "referenced by the log");
        // `gone` is still reachable from a commit: a commit that was not
        // replaced keeps what it holds.
        assert_eq!(e.text(&gone).as_deref(), Some("round 1"));
        assert_eq!(e.vault.commit_count().unwrap(), 5);
        e.fsck();
        // And the history goes on from there.
        e.save("a.md", "later", None);
        assert_eq!(e.vault.commit_count().unwrap(), 6);
    }

    /// A save made while the pack was being written reuses an object that
    /// nothing referred to when compaction first looked.
    #[test]
    fn an_object_that_comes_back_into_use_during_compaction_is_kept() {
        for max_packs in [1000, 1] {
            let e = Env::new();
            let (c1, _) = e.save("a.md", "draft", None);
            let (_, orphan) = e.save("a.md", "draft, typed", Some(&c1));
            // Packed while in use…
            e.compact(&EVERY_TIME).unwrap();
            let (c3, _) = e.save("b.md", "x", None);
            // …then let go of, with a loose object in the same case.
            e.forget(&orphan);
            let (_, loose_orphan) = e.save("b.md", "x, typed", Some(&c3));
            e.save("b.md", "x, typed again", None);
            e.forget(&loose_orphan);

            let options = CompactOptions { min_loose: 1, max_packs };
            let referenced = || Ok(e.blobs.borrow().clone());
            compact(&e.git_dir(), &referenced, &options, &|| {
                // Both contents are saved again, in commits of their own.
                assert_eq!(e.save("c.md", "draft, typed", None).1, orphan);
                assert_eq!(e.save("d.md", "x, typed", None).1, loose_orphan);
            })
            .unwrap()
            .unwrap();
            assert_eq!(e.text(&orphan).as_deref(), Some("draft, typed"), "max_packs {max_packs}");
            assert_eq!(e.text(&loose_orphan).as_deref(), Some("x, typed"), "max_packs {max_packs}");
            e.fsck();
            // Once nothing moves, the next run finishes the job.
            e.compact(&options);
            assert_eq!(e.text(&orphan).as_deref(), Some("draft, typed"));
            assert_eq!(e.text(&loose_orphan).as_deref(), Some("x, typed"));
            assert_eq!(e.vault.commit_count().unwrap(), 5);
            e.fsck();
        }
    }

    /// Stopped after the pack was put in place and before the loose files
    /// were removed: every object is there twice, and the next run copes.
    #[test]
    fn an_interrupted_run_loses_nothing() {
        let e = Env::new();
        let (_, blob) = e.save("a.md", "kept", None);
        let objects = e.layout().objects;
        let copy = e.dir.path().join("copy");
        let loose = e.layout().loose().unwrap();
        for id in &loose {
            let to = copy.join(id.to_string());
            fs::create_dir_all(&copy).unwrap();
            fs::copy(e.layout().loose_path(id), to).unwrap();
        }
        e.compact(&EVERY_TIME).unwrap();
        for id in &loose {
            let to = e.layout().loose_path(id);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(copy.join(id.to_string()), to).unwrap();
        }
        // Stopped earlier still: a pack without its index, temporary files.
        let old = SystemTime::now() - Duration::from_secs(2 * 3600);
        for name in ["tmp-memex-abc.pack", "pack-0000.pack"] {
            let path = objects.join("pack").join(name);
            fs::write(&path, b"partial").unwrap();
            File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
        }
        fs::write(objects.join("pack/tmp-memex-recent.idx"), b"in progress elsewhere").unwrap();

        let report = e.compact(&EVERY_TIME).unwrap();
        assert_eq!(report.loose_removed, loose.len());
        assert!(e.layout().loose().unwrap().is_empty());
        assert_eq!(e.text(&blob).as_deref(), Some("kept"));
        assert!(!objects.join("pack/tmp-memex-abc.pack").exists());
        assert!(!objects.join("pack/pack-0000.pack").exists());
        assert!(objects.join("pack/tmp-memex-recent.idx").exists(), "too recent to be a leftover");
        fs::remove_file(objects.join("pack/tmp-memex-recent.idx")).unwrap();
        e.fsck();
    }
}
