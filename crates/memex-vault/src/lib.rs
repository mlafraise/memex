//! On-disk storage of a brain.
//!
//! A brain is a plain folder of files (Obsidian-compatible). Its history is
//! kept in a *separate* bare git repository, written directly with `gix`: one
//! commit per change, no index and no working tree involved.
//!
//! An encrypted brain is the same thing with unreadable names and contents:
//! a vault opened with the brain's cipher translates on the way in and out,
//! so the folder and the history only ever hold the encrypted form.
//!
//! This crate knows nothing about users or rights; callers must authorize
//! first. It does guarantee that no operation escapes the brain folder.
//!
//! A server opens its vaults as private ([`VaultOptions`]): what they create
//! is then readable by the account running Memex only. The desktop app does
//! not, since its brain folders are the user's own, shared with other tools.

mod compact;
mod history;
pub mod merge;
pub mod watch;

pub use compact::{compact_history, CompactOptions, CompactReport};
pub use history::Author;
pub use merge::{merge3, MergeOutcome};

use history::History;
use memex_core::path::join_under;
use memex_core::{Error, NotePath, Result, MAX_FILE_SIZE};
use memex_crypt::BrainCipher;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A write as it reaches the disk and the history: the stored path, and
/// the stored bytes of a put.
pub(crate) struct StoredOp<'a> {
    pub path: Cow<'a, str>,
    pub bytes: Option<Cow<'a, [u8]>>,
}

/// A write to apply to a brain.
#[derive(Debug, Clone)]
pub enum FileOp {
    Put { path: NotePath, bytes: Vec<u8> },
    Delete { path: NotePath },
}

impl FileOp {
    pub fn path(&self) -> &NotePath {
        match self {
            FileOp::Put { path, .. } | FileOp::Delete { path } => path,
        }
    }
}

/// Result of [`Vault::apply`].
#[derive(Debug, Clone)]
pub struct Applied {
    /// Id of the commit recording the change.
    pub commit: String,
    /// For each op, in order: the git blob id (`None` for deletions).
    pub blobs: Vec<Option<String>>,
}

/// One entry found while scanning the brain folder.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// How a vault creates files and folders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VaultOptions {
    /// Folders are created with mode 0700 and files with mode 0600 (Unix),
    /// whatever the umask of the process: nothing the vault writes is
    /// readable by another account of the machine. Without it, files get
    /// the usual 0644 and folders what the umask gives.
    pub private: bool,
}

pub struct Vault {
    root: PathBuf,
    history: History,
    /// Serializes writers: disk and history must advance together.
    write_lock: Mutex<()>,
    /// Set for an encrypted brain.
    cipher: Option<Arc<BrainCipher>>,
    options: VaultOptions,
    /// Files and folders already reported as left out by [`Vault::scan`],
    /// so that each is logged once and not at every listing.
    reported: Mutex<HashSet<String>>,
}

impl Vault {
    /// Opens the brain stored in `root`, creating the folder and its history
    /// repository (`git_dir`) if needed.
    pub fn open(root: &Path, git_dir: &Path) -> Result<Vault> {
        Self::open_with(root, git_dir, None, VaultOptions::default())
    }

    /// Opens an encrypted brain: names and contents go through `cipher`.
    pub fn open_sealed(root: &Path, git_dir: &Path, cipher: Arc<BrainCipher>) -> Result<Vault> {
        Self::open_with(root, git_dir, Some(cipher), VaultOptions::default())
    }

    /// Opens a brain, encrypted when `cipher` is given, with `options`.
    pub fn open_with(
        root: &Path,
        git_dir: &Path,
        cipher: Option<Arc<BrainCipher>>,
        options: VaultOptions,
    ) -> Result<Vault> {
        create_dirs(root, options.private)?;
        let root = root.canonicalize()?;
        let history = History::open(git_dir)?;
        if options.private {
            // Also for folders made before the vault was private.
            make_private(&root)?;
            make_private(git_dir)?;
        }
        Ok(Vault { root, history, write_lock: Mutex::new(()), cipher, options, reported: Mutex::default() })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The path as it is stored: itself, or its encrypted form.
    fn stored<'a>(&self, path: &'a NotePath) -> Result<Cow<'a, str>> {
        match &self.cipher {
            None => Ok(Cow::Borrowed(path.as_str())),
            Some(cipher) => {
                cipher.store_path(path.as_str()).map(Cow::Owned).map_err(|e| Error::from_crypt(e, "a path"))
            }
        }
    }

    /// What is stored for `bytes` at `stored_path`.
    fn seal<'a>(&self, stored_path: &str, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        match &self.cipher {
            None => Cow::Borrowed(bytes),
            Some(cipher) => Cow::Owned(cipher.seal_file(stored_path, bytes)),
        }
    }

    /// What was stored at `stored_path`, readable again. Bytes that do not
    /// open are an error: they are never returned as they are.
    fn unseal(&self, stored_path: &str, bytes: Vec<u8>) -> Result<Vec<u8>> {
        match &self.cipher {
            None => Ok(bytes),
            Some(cipher) => cipher.open_file(stored_path, &bytes).map_err(|e| Error::from_crypt(e, "a file")),
        }
    }

    /// Resolves `path` inside the brain, refusing to follow any symlink.
    fn resolve(&self, path: &NotePath) -> Result<PathBuf> {
        self.resolve_stored(&self.stored(path)?)
    }

    fn resolve_stored(&self, stored: &str) -> Result<PathBuf> {
        // Whatever the name is, where it leads is below the root.
        let target = join_under(&self.root, stored)?;
        let mut full = self.root.clone();
        for seg in stored.split('/').filter(|s| !s.is_empty()) {
            full.push(seg);
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(Error::invalid("error-path-invalid", "symbolic links are not allowed"));
                }
                _ => {}
            }
        }
        Ok(target)
    }

    pub fn read(&self, path: &NotePath) -> Result<Vec<u8>> {
        let stored = self.stored(path)?;
        let full = self.resolve_stored(&stored)?;
        if !full.is_file() {
            return Err(Error::not_found("file"));
        }
        self.unseal(&stored, fs::read(full)?)
    }

    pub fn is_file(&self, path: &NotePath) -> bool {
        self.resolve(path).map(|p| p.is_file()).unwrap_or(false)
    }

    pub fn is_dir(&self, path: &NotePath) -> bool {
        self.resolve(path).map(|p| p.is_dir()).unwrap_or(false)
    }

    /// Creates a (possibly nested) folder. Folders are not versioned.
    pub fn create_dir(&self, path: &NotePath) -> Result<()> {
        let full = self.resolve(path)?;
        if full.is_file() {
            return Err(Error::conflict("error-exists", "a file with this name already exists"));
        }
        create_dirs(&full, self.options.private)?;
        Ok(())
    }

    /// Removes a folder left empty (recursively removes empty sub-folders).
    /// Fails if any file remains.
    pub fn remove_empty_dir(&self, path: &NotePath) -> Result<()> {
        if path.is_root() {
            return Ok(());
        }
        let full = self.resolve(path)?;
        if !full.is_dir() {
            return Ok(());
        }
        fn has_files(dir: &Path) -> std::io::Result<bool> {
            for e in fs::read_dir(dir)? {
                let e = e?;
                let ft = e.file_type()?;
                if !ft.is_dir() || has_files(&e.path())? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        if has_files(&full)? {
            return Err(Error::conflict("error-conflict", "folder is not empty"));
        }
        fs::remove_dir_all(full)?;
        Ok(())
    }

    /// The ops as they are stored.
    fn stored_ops<'a>(&self, ops: &'a [FileOp]) -> Result<Vec<StoredOp<'a>>> {
        ops.iter()
            .map(|op| {
                if op.path().is_root() {
                    return Err(Error::invalid("error-path-invalid", "the root is not a file"));
                }
                let path = self.stored(op.path())?;
                let bytes = match op {
                    FileOp::Put { bytes, .. } => Some(self.seal(&path, bytes)),
                    FileOp::Delete { .. } => None,
                };
                Ok(StoredOp { path, bytes })
            })
            .collect()
    }

    /// Applies `ops` to disk and records them as a single commit.
    pub fn apply(&self, ops: &[FileOp], author: &Author, message: &str) -> Result<Applied> {
        self.apply_replacing(ops, author, message, None)
    }

    /// Like [`Vault::apply`], but when the latest commit of the history is
    /// `replace`, the new commit takes its place instead of following it.
    /// For successive saves that make one entry of the history: the
    /// history then holds one commit for them, not one per save.
    ///
    /// The blobs of the replaced commit are no longer reachable from the
    /// history's head. They stay readable by id for as long as
    /// [`compact_history`] is told they are referenced.
    pub fn apply_replacing(
        &self,
        ops: &[FileOp],
        author: &Author,
        message: &str,
        replace: Option<&str>,
    ) -> Result<Applied> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        // Validate everything before touching anything.
        let stored = self.stored_ops(ops)?;
        let mut targets = Vec::with_capacity(ops.len());
        for (op, stored) in ops.iter().zip(&stored) {
            let path = op.path();
            let full = self.resolve_stored(&stored.path)?;
            if let Some(bytes) = &stored.bytes {
                // The limit holds for what is stored: an encrypted file is
                // slightly larger than its content.
                if bytes.len() as u64 > MAX_FILE_SIZE {
                    return Err(Error::new(
                        memex_core::ErrorKind::TooLarge,
                        "error-too-large",
                        "file exceeds the 50 MB limit",
                    ));
                }
                if full.is_dir() {
                    return Err(Error::conflict("error-exists", "a folder with this name already exists"));
                }
                // No ancestor may be a regular file.
                let mut anc = path.parent();
                while let Some(a) = anc {
                    if !a.is_root() && self.resolve(&a)?.is_file() {
                        return Err(Error::conflict("error-exists", "a parent of this path is a file"));
                    }
                    anc = a.parent();
                }
            }
            targets.push(full);
        }

        // History first: if this fails nothing changed on disk.
        let (commit, blobs) = self.history.commit(&stored, author, message, replace)?;

        for (op, full) in stored.iter().zip(&targets) {
            match &op.bytes {
                Some(bytes) => write_atomic(full, bytes, self.options.private)?,
                None => match fs::remove_file(full) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                },
            }
        }
        Ok(Applied { commit, blobs })
    }

    /// Records `ops` as one commit in the history **without touching the
    /// brain folder**: for changes that are already on disk (files edited
    /// outside of Memex). The bytes of a put are what the caller read from
    /// the file; writing them back, as [`Vault::apply`] would, could undo an
    /// edit made since they were read. Invariant: after this call the folder
    /// is byte for byte what it was before it.
    pub fn record_found(&self, ops: &[FileOp], author: &Author, message: &str) -> Result<Applied> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        let (commit, blobs) = self.history.commit(&self.stored_ops(ops)?, author, message, None)?;
        Ok(Applied { commit, blobs })
    }

    /// Reads a past version by git blob id.
    pub fn read_blob(&self, oid: &str) -> Result<Vec<u8>> {
        if self.cipher.is_some() {
            return Err(Error::internal("a version of an encrypted brain is read with its path"));
        }
        self.history.read_blob(oid)
    }

    /// Reads the past version of `path` held by a git blob. An encrypted
    /// version only opens at the path it was written for.
    pub fn read_version(&self, path: &NotePath, oid: &str) -> Result<Vec<u8>> {
        let bytes = self.history.read_blob(oid)?;
        self.unseal(&self.stored(path)?, bytes)
    }

    /// Number of commits in the history (mostly for tests and status output).
    pub fn commit_count(&self) -> Result<usize> {
        self.history.commit_count()
    }

    /// Recursively lists files and folders, sorted by path. Symlinks and
    /// reserved names are skipped.
    ///
    /// So is anything whose name is not a valid [`NotePath`] (a name with
    /// `:` or `?`, `NUL.md`…, which a file made outside of Memex, or by an
    /// older version, can have): it stays on disk untouched, is not part of
    /// the brain, and is logged once so that someone can rename it.
    ///
    /// In an encrypted brain, what does not carry an encrypted name is not
    /// part of the brain and is skipped the same way; sizes are those of
    /// the stored files.
    pub fn scan(&self) -> Result<Vec<DiskEntry>> {
        let mut out = Vec::new();
        self.scan_dir(&self.root, "", &mut out)?;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn scan_dir(&self, dir: &Path, prefix: &str, out: &mut Vec<DiskEntry>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else { continue };
            let name = match &self.cipher {
                None => name,
                Some(_) if name.starts_with(".memex-tmp-") => continue,
                Some(cipher) => match cipher.plain_path(&name) {
                    Ok(plain) => plain,
                    Err(_) => continue,
                },
            };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if let Err(e) = NotePath::parse(&rel) {
                self.report_left_out(&name, &rel, &e);
                continue;
            }
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                out.push(DiskEntry { path: rel.clone(), is_dir: true, size: 0 });
                self.scan_dir(&entry.path(), &rel, out)?;
            } else if ft.is_file() {
                if name.starts_with(".memex-tmp-") {
                    continue;
                }
                out.push(DiskEntry { path: rel, is_dir: false, size: entry.metadata()?.len() });
            }
        }
        Ok(())
    }
}

impl Vault {
    /// Logs, once per name, that `rel` is on disk but not in the brain.
    /// Names Memex reserves or writes itself are expected and say nothing.
    fn report_left_out(&self, name: &str, rel: &str, why: &Error) {
        let lower = name.to_ascii_lowercase();
        if [".git", ".memex", ".trash"].contains(&lower.as_str()) || name.starts_with(".memex-tmp-") {
            return;
        }
        if self.reported.lock().unwrap_or_else(|p| p.into_inner()).insert(rel.to_string()) {
            tracing::warn!(
                "{} is left out of the brain: its name is not allowed ({}). \
                 Rename it on disk to make it visible.",
                self.root.join(rel).display(),
                why.message
            );
        }
    }
}

/// Creates `dir` and its missing parents; closed to other accounts when
/// `private`.
fn create_dirs(dir: &Path, private: bool) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(not(unix))]
    let _ = private;
    builder.create(dir)
}

/// Removes the rights of the group and of others on `path`.
fn make_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        if mode & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Writes `bytes` to `dest` through a temporary file and an atomic rename.
fn write_atomic(dest: &Path, bytes: &[u8], private: bool) -> Result<()> {
    let dir = dest.parent().ok_or_else(|| Error::internal("file has no parent directory"))?;
    create_dirs(dir, private)?;
    let mut tmp = tempfile::Builder::new().prefix(".memex-tmp-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Set explicitly: the umask of the process has no say.
        let mode = if private { 0o600 } else { 0o644 };
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(mode))?;
    }
    tmp.persist(dest).map_err(|e| Error::internal(e.error))?;
    Ok(())
}

// A vault is shared between request threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Vault>();
};

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let v = Vault::open(&dir.path().join("brain"), &dir.path().join("history.git")).unwrap();
        (dir, v)
    }

    fn p(s: &str) -> NotePath {
        NotePath::parse(s).unwrap()
    }

    fn author() -> Author {
        Author { name: "Ada".into(), email: "ada@example.test".into() }
    }

    #[test]
    fn write_read_delete_with_history() {
        let (_d, v) = vault();
        let a = v
            .apply(&[FileOp::Put { path: p("Clients/brief.md"), bytes: b"v1".to_vec() }], &author(), "create")
            .unwrap();
        assert_eq!(v.read(&p("Clients/brief.md")).unwrap(), b"v1");
        let b = v
            .apply(&[FileOp::Put { path: p("Clients/brief.md"), bytes: b"v2".to_vec() }], &author(), "edit")
            .unwrap();
        assert_ne!(a.commit, b.commit);
        assert_eq!(v.commit_count().unwrap(), 2);
        // Old content is still readable from history.
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"v1");
        v.apply(&[FileOp::Delete { path: p("Clients/brief.md") }], &author(), "delete").unwrap();
        assert!(v.read(&p("Clients/brief.md")).is_err());
        assert_eq!(v.commit_count().unwrap(), 3);
        // The folder survives; it can be removed once empty.
        assert!(v.is_dir(&p("Clients")));
        v.remove_empty_dir(&p("Clients")).unwrap();
        assert!(!v.is_dir(&p("Clients")));
    }

    #[test]
    fn recording_found_changes_leaves_the_folder_alone() {
        let (_d, v) = vault();
        v.apply(&[FileOp::Put { path: p("gone.md"), bytes: b"x".to_vec() }], &author(), "create").unwrap();
        // The file changed on disk after the caller read it.
        fs::write(v.root().join("a.md"), "newer on disk").unwrap();
        let recorded = v
            .record_found(
                &[
                    FileOp::Put { path: p("a.md"), bytes: b"as read earlier".to_vec() },
                    FileOp::Put { path: p("not/on/disk.md"), bytes: b"y".to_vec() },
                    FileOp::Delete { path: p("gone.md") },
                ],
                &author(),
                "found",
            )
            .unwrap();
        assert_eq!(v.read(&p("a.md")).unwrap(), b"newer on disk");
        assert!(!v.root().join("not").exists());
        assert_eq!(v.read(&p("gone.md")).unwrap(), b"x");
        // The history has what was given.
        assert_eq!(v.commit_count().unwrap(), 2);
        assert_eq!(v.read_blob(recorded.blobs[0].as_ref().unwrap()).unwrap(), b"as read earlier");
        assert_eq!(recorded.blobs[2], None);
        assert!(v.record_found(&[FileOp::Delete { path: NotePath::root() }], &author(), "m").is_err());
    }

    #[test]
    fn several_ops_make_one_commit() {
        let (_d, v) = vault();
        v.apply(
            &[
                FileOp::Put { path: p("a.md"), bytes: b"a".to_vec() },
                FileOp::Put { path: p("d/b.md"), bytes: b"b".to_vec() },
            ],
            &author(),
            "two",
        )
        .unwrap();
        // A move is a delete plus a put.
        v.apply(
            &[FileOp::Delete { path: p("a.md") }, FileOp::Put { path: p("d/a.md"), bytes: b"a".to_vec() }],
            &author(),
            "move",
        )
        .unwrap();
        assert_eq!(v.commit_count().unwrap(), 2);
        let files: Vec<_> = v.scan().unwrap().into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect();
        assert_eq!(files, vec!["d/a.md", "d/b.md"]);
    }

    #[test]
    fn history_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let (root, git) = (dir.path().join("brain"), dir.path().join("h.git"));
        let v = Vault::open(&root, &git).unwrap();
        let a = v.apply(&[FileOp::Put { path: p("a.md"), bytes: b"1".to_vec() }], &author(), "m").unwrap();
        drop(v);
        let v = Vault::open(&root, &git).unwrap();
        v.apply(&[FileOp::Put { path: p("b.md"), bytes: b"2".to_vec() }], &author(), "m").unwrap();
        assert_eq!(v.commit_count().unwrap(), 2);
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"1");
    }

    #[test]
    fn history_ignores_ambient_git_settings() {
        // A machine-wide default of SHA-256 (or any other git setting of the
        // account running the server) must not affect brain histories.
        std::env::set_var("GIT_DEFAULT_HASH", "sha256");
        let (_d, v) = vault();
        let a = v.apply(&[FileOp::Put { path: p("a.md"), bytes: b"1".to_vec() }], &author(), "m");
        std::env::remove_var("GIT_DEFAULT_HASH");
        let a = a.unwrap();
        assert_eq!(a.commit.len(), 40, "history uses SHA-1 object ids");
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"1");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused() {
        let (d, v) = vault();
        let outside = d.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, v.root().join("link")).unwrap();
        assert!(v.read(&p("link/secret.md")).is_err());
        assert!(v.apply(&[FileOp::Put { path: p("link/x.md"), bytes: vec![] }], &author(), "m").is_err());
        assert!(!outside.join("x.md").exists());
        assert!(v.scan().unwrap().is_empty());
    }

    #[test]
    fn file_and_folder_cannot_collide() {
        let (_d, v) = vault();
        v.apply(&[FileOp::Put { path: p("a"), bytes: vec![] }], &author(), "m").unwrap();
        assert!(v.apply(&[FileOp::Put { path: p("a/b.md"), bytes: vec![] }], &author(), "m").is_err());
        v.create_dir(&p("dir")).unwrap();
        assert!(v.apply(&[FileOp::Put { path: p("dir"), bytes: vec![] }], &author(), "m").is_err());
        assert!(v.create_dir(&p("a")).is_err());
        // Nothing was committed by the failed attempts.
        assert_eq!(v.commit_count().unwrap(), 1);
    }

    #[test]
    fn names_that_are_not_allowed_are_left_out_of_a_scan_and_untouched() {
        let (_d, v) = vault();
        v.apply(&[FileOp::Put { path: p("dir/ok.md"), bytes: b"ok".to_vec() }], &author(), "m").unwrap();
        // Made outside of Memex, or by a version that allowed these names.
        // (None of them can be created on Windows, where they mean something
        // else; the scan is the same code there.)
        #[cfg(unix)]
        {
            fs::write(v.root().join("Meeting: plan.md"), "kept").unwrap();
            fs::write(v.root().join("dir/what?.md"), "kept").unwrap();
            fs::write(v.root().join("NUL.md"), "kept").unwrap();
            fs::create_dir(v.root().join("a*b")).unwrap();
            fs::write(v.root().join("a*b/inside.md"), "kept").unwrap();
        }
        let seen: Vec<_> = v.scan().unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(seen, vec!["dir", "dir/ok.md"]);
        // Scanning twice reports each name once.
        v.scan().unwrap();
        #[cfg(unix)]
        {
            assert_eq!(v.reported.lock().unwrap().len(), 4);
            for kept in ["Meeting: plan.md", "dir/what?.md", "NUL.md", "a*b/inside.md"] {
                assert_eq!(fs::read(v.root().join(kept)).unwrap(), b"kept");
            }
        }
    }

    #[test]
    fn a_stored_name_cannot_leave_the_root() {
        let (d, v) = vault();
        for bad in ["../outside.md", "a/../../outside.md", "..", "a/./b"] {
            assert!(v.resolve_stored(bad).is_err(), "{bad}");
        }
        assert!(v.resolve_stored("a/b.md").unwrap().starts_with(v.root()));
        assert!(!d.path().join("outside.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_vault_is_closed_to_other_accounts() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let (root, git) = (dir.path().join("brain"), dir.path().join("history.git"));
        // A folder from before, open to everyone, with a file in it.
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let v = Vault::open_with(&root, &git, None, VaultOptions { private: true }).unwrap();
        v.apply(&[FileOp::Put { path: p("a/b/note.md"), bytes: b"x".to_vec() }], &author(), "m").unwrap();
        v.create_dir(&p("empty/sub")).unwrap();
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&git), 0o700);
        for folder in ["a", "a/b", "empty", "empty/sub"] {
            assert_eq!(mode(&root.join(folder)), 0o700, "{folder}");
        }
        assert_eq!(mode(&root.join("a/b/note.md")), 0o600);
        // Rewriting keeps it closed.
        v.apply(&[FileOp::Put { path: p("a/b/note.md"), bytes: b"y".to_vec() }], &author(), "m").unwrap();
        assert_eq!(mode(&root.join("a/b/note.md")), 0o600);

        // Without the option nothing is tightened: the folder is the
        // user's own, and other tools read it.
        let (root, git) = (dir.path().join("shared"), dir.path().join("shared.git"));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let v = Vault::open(&root, &git).unwrap();
        v.apply(&[FileOp::Put { path: p("note.md"), bytes: b"x".to_vec() }], &author(), "m").unwrap();
        assert_eq!(mode(&root), 0o755);
        assert_eq!(mode(&root.join("note.md")), 0o644);
    }

    fn sealed() -> (tempfile::TempDir, Vault, Arc<BrainCipher>) {
        let dir = tempfile::tempdir().unwrap();
        let cipher = Arc::new(BrainCipher::new("b1", &memex_crypt::BrainKey::generate()));
        let v =
            Vault::open_sealed(&dir.path().join("brain"), &dir.path().join("history.git"), cipher.clone())
                .unwrap();
        (dir, v, cipher)
    }

    /// Every file below `dir`, as `(path relative to dir, bytes)`.
    fn files_below(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_dir() {
                    todo.push(e.path());
                } else {
                    let rel = e.path().strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                    out.push((rel, fs::read(e.path()).unwrap()));
                }
            }
        }
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn a_sealed_vault_stores_nothing_readable() {
        let (d, v, cipher) = sealed();
        let a = v
            .apply(
                &[FileOp::Put {
                    path: p("Clients/Martin/brief.md"),
                    bytes: b"the zanzibar contract".to_vec(),
                }],
                &author(),
                "create",
            )
            .unwrap();
        v.create_dir(&p("Archive vide")).unwrap();
        v.apply(
            &[FileOp::Put { path: p("Clients/Martin/brief.md"), bytes: b"zanzibar, second draft".to_vec() }],
            &author(),
            "edit",
        )
        .unwrap();
        // Through the vault everything reads as it was written.
        assert_eq!(v.read(&p("Clients/Martin/brief.md")).unwrap(), b"zanzibar, second draft");
        assert_eq!(
            v.read_version(&p("Clients/Martin/brief.md"), a.blobs[0].as_ref().unwrap()).unwrap(),
            b"the zanzibar contract"
        );
        assert!(v.is_file(&p("Clients/Martin/brief.md")) && v.is_dir(&p("Clients/Martin")));
        let seen: Vec<_> = v.scan().unwrap().into_iter().map(|e| (e.path, e.is_dir)).collect();
        assert_eq!(
            seen,
            vec![
                ("Archive vide".to_string(), true),
                ("Clients".to_string(), true),
                ("Clients/Martin".to_string(), true),
                ("Clients/Martin/brief.md".to_string(), false),
            ]
        );
        // On disk: no name and no word, in the folder or in the history.
        let on_disk = files_below(d.path());
        assert!(on_disk.len() > 3);
        for (name, bytes) in &on_disk {
            for marker in ["Clients", "Martin", "brief", "Archive", "zanzibar"] {
                assert!(!name.contains(marker), "{name}");
                assert!(!contains(bytes, marker.as_bytes()), "{marker} in {name}");
            }
        }
        let stored = cipher.store_path("Clients/Martin/brief.md").unwrap();
        assert!(d.path().join("brain").join(&stored).is_file());

        v.apply(&[FileOp::Delete { path: p("Clients/Martin/brief.md") }], &author(), "delete").unwrap();
        assert!(v.read(&p("Clients/Martin/brief.md")).is_err());
        v.remove_empty_dir(&p("Clients")).unwrap();
        assert!(!v.is_dir(&p("Clients")));
    }

    #[test]
    fn a_sealed_file_opens_only_where_it_was_written_and_with_its_key() {
        let (d, v, cipher) = sealed();
        let put = |path: &str, text: &str| {
            v.apply(&[FileOp::Put { path: p(path), bytes: text.as_bytes().to_vec() }], &author(), "m")
                .unwrap()
        };
        let a = put("a.md", "content of a");
        put("b.md", "content of b");
        let at = |path: &str| d.path().join("brain").join(cipher.store_path(path).unwrap());
        // The stored file of `b` put in place of `a`.
        fs::copy(at("b.md"), at("a.md")).unwrap();
        assert_eq!(v.read(&p("a.md")).unwrap_err().code, "error-decrypt");
        assert_eq!(v.read(&p("b.md")).unwrap(), b"content of b");
        // A version does not open under another path either.
        assert!(v.read_version(&p("b.md"), a.blobs[0].as_ref().unwrap()).is_err());
        assert!(v.read_blob(a.blobs[0].as_ref().unwrap()).is_err());

        // Another key reads nothing, lists nothing, and destroys nothing.
        let other = Arc::new(BrainCipher::new("b1", &memex_crypt::BrainKey::generate()));
        let wrong =
            Vault::open_sealed(&d.path().join("brain"), &d.path().join("history.git"), other).unwrap();
        assert!(wrong.read(&p("b.md")).is_err());
        assert!(wrong.scan().unwrap().is_empty());
        assert_eq!(v.read(&p("b.md")).unwrap(), b"content of b");

        // A file that was not written by the vault is not part of the brain.
        fs::write(d.path().join("brain/notes.md"), "plain").unwrap();
        assert_eq!(v.scan().unwrap().len(), 2);

        let long = format!("{}.md", "n".repeat(173));
        assert_eq!(
            v.apply(&[FileOp::Put { path: p(&long), bytes: vec![] }], &author(), "m").unwrap_err().code,
            "error-name-too-long"
        );
        put(&long[1..], "fits");
    }
}
