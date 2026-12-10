//! Small helpers shared by the command-line modules.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// UTC timestamp usable in file names: `20260131-235959`.
pub fn timestamp() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// Seconds since the UNIX epoch.
pub fn unix_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// True when the current process runs as root.
pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Makes everything this process creates from here on readable by its own
/// account only (files 0600, folders 0700), whatever umask it was started
/// with: by hand from a shell, or by a service unit written by an earlier
/// version. For the commands that write to the data directory, where the
/// database, the search index and the history are created by libraries
/// that take their modes from the umask.
pub fn private_umask() {
    // SAFETY: umask only sets a per-process value and cannot fail.
    unsafe {
        libc::umask(0o077);
    }
}

/// True when the current user may create files in `dir`.
pub fn dir_writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
    dir.is_dir() && unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Appends `suffix` to the file name of `path` (`/a/b` + `.previous`).
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Total size in bytes of the regular files under `path`.
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

/// Formats a byte count for humans (`12.3 MB`).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// When running as root, gives everything under `path` to the owner of
/// `like` (the data directory), so that files created by a maintenance
/// command stay writable by the service user. Does nothing otherwise.
pub fn chown_tree_like(path: &Path, like: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if !is_root() || !path.exists() {
        return Ok(());
    }
    let meta = std::fs::metadata(like).with_context(|| format!("cannot stat {}", like.display()))?;
    let (uid, gid) = (meta.uid(), meta.gid());
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        std::os::unix::fs::lchown(&p, Some(uid), Some(gid))
            .with_context(|| format!("cannot change the owner of {}", p.display()))?;
        if p.symlink_metadata().map(|m| m.is_dir()).unwrap_or(false) {
            for entry in std::fs::read_dir(&p)?.flatten() {
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Like [`chown_tree_like`] for the database files only (cheap; used after
/// read-mostly commands that may have created the WAL files as root).
pub fn chown_db_like(data_dir: &Path) {
    for name in ["memex.db", "memex.db-wal", "memex.db-shm"] {
        let _ = chown_tree_like(&data_dir.join(name), data_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(with_suffix(Path::new("/a/memex"), ".previous"), PathBuf::from("/a/memex.previous"));
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(timestamp().len(), 15);
        assert!(!dir_writable(Path::new("/nonexistent/dir")));
    }
}
