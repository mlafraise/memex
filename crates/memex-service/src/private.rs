//! Keeping the data directory of a server to the account that runs it.
//!
//! A server's data directory holds everyone's notes, their history, the
//! search indexes and the database. It is created with mode 0700, and so is
//! every folder made in it; files are created with mode 0600. Whatever is
//! created inside by code that does not set a mode (the database, the
//! index, the history) is covered by the directory itself: nothing below a
//! 0700 directory can be reached by another account.
//!
//! A directory made by an earlier version (0750 or 0755, with files at
//! 0640 or 0644) is closed the first time it is opened: see
//! [`close_data_dir`].
//!
//! None of this applies to the desktop app, whose brain folders are the
//! user's own and are read by other programs: it opens its service with
//! `Service::open_with`, which leaves modes to the user's umask.

use std::path::Path;

/// Creates `dir` and its missing parents, closed to other accounts.
pub(crate) fn create_dir_all(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Removes the rights of the group and of others on `path`, when it has
/// any and belongs to `owner`. Returns whether it is closed now.
#[cfg(unix)]
fn close(path: &Path, meta: &std::fs::Metadata, owner: u32) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = meta.permissions().mode();
    if mode & 0o077 == 0 {
        return true;
    }
    // What belongs to someone else (a program file an administrator gave
    // to root, say) was put there on purpose and is not data.
    if meta.uid() != owner {
        return false;
    }
    // The owner's own rights are kept as they are, the execute bit of a
    // program included.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o700)).is_ok()
}

/// Closes a data directory that an earlier version left readable by the
/// group or by everyone: the directory first, then everything in it.
///
/// Cheap when there is nothing to do, which is every start but one: three
/// entries are looked at (the directory, the brains folder, the database),
/// and the directory is only walked when one of them is open. They are
/// closed in an order that makes an interrupted walk start again.
///
/// Symbolic links are neither followed nor changed. The folder holding the
/// program (`bin`) is left alone: it is not data, and an administrator may
/// have set its owner and mode on purpose.
#[cfg(unix)]
pub(crate) fn close_data_dir(data_dir: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(top) = std::fs::symlink_metadata(data_dir) else { return };
    let owner = top.uid();
    let last = [data_dir.join("brains"), data_dir.join(crate::DATABASE)];
    let is_open = |path: &Path| {
        std::fs::symlink_metadata(path)
            .map(|meta| !meta.file_type().is_symlink() && meta.mode() & 0o077 != 0 && meta.uid() == owner)
            .unwrap_or(false)
    };
    if !is_open(data_dir) && !last.iter().any(|path| is_open(path)) {
        return;
    }
    tracing::info!("closing {} to other accounts (modes 0700 and 0600)", data_dir.display());
    // The door first: from here on nothing below can be reached.
    let mut missed = usize::from(!close(data_dir, &top, owner));
    let mut pending = vec![data_dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() || (dir == data_dir && entry.file_name() == "bin") {
                continue;
            }
            if meta.is_dir() {
                pending.push(path.clone());
            }
            // Closed once everything else is: they are what the next
            // start looks at.
            if last.contains(&path) {
                continue;
            }
            missed += usize::from(!close(&path, &meta, owner));
        }
    }
    for path in &last {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            missed += usize::from(!close(path, &meta, owner));
        }
    }
    if missed > 0 {
        tracing::warn!(
            "{missed} entries of {} could not be closed to other accounts (they belong to another one)",
            data_dir.display()
        );
    }
}

#[cfg(not(unix))]
pub(crate) fn close_data_dir(_data_dir: &Path) {}

/// Removes the rights of the group and of others on one file or folder
/// this process just created.
pub(crate) fn close_one(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_symlink() {
                close(path, &meta, meta.uid());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}
