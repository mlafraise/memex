//! A server's data directory is readable by the account running it only;
//! the desktop app's folders keep the user's own modes.

use super::*;
use crate::ServiceOptions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Every file and folder below `dir`, `dir` included.
fn everything_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    let mut at = 0;
    while at < out.len() {
        if out[at].is_dir() {
            out.extend(std::fs::read_dir(&out[at]).unwrap().map(|e| e.unwrap().path()));
        }
        at += 1;
    }
    out
}

#[test]
fn a_server_keeps_its_data_to_its_own_account() {
    // The umask of the tests is the usual 022: nothing below relies on it.
    let dir = scratch();
    let data = dir.path().join("data");
    let svc = Service::open(&data).unwrap();
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Agence").unwrap();
    let write = |path: &str| {
        svc.write(&admin, &brain.id, path, b"zanzibar".to_vec(), WriteMode::Overwrite).unwrap();
    };
    write("note.md");
    write("Clients/Martin/brief.md");
    svc.mkdir(&admin, &brain.id, "Empty/Sub").unwrap();
    assert_eq!(svc.search(&admin, &brain.id, "zanzibar", 10).unwrap().len(), 2);

    // The directory itself, which closes everything below it.
    assert_eq!(mode(&data), 0o700);
    for folder in ["brains", "history", "index", "trash"] {
        assert_eq!(mode(&data.join(folder)), 0o700, "{folder}");
    }
    for file in ["memex.db", "memex.db-wal", "memex.db-shm"] {
        if data.join(file).exists() {
            assert_eq!(mode(&data.join(file)), 0o600, "{file}");
        }
    }
    // Notes and their folders, the history and the index of the brain.
    let notes = data.join("brains").join(&brain.slug);
    for path in everything_in(&notes) {
        let expected = if path.is_dir() { 0o700 } else { 0o600 };
        assert_eq!(mode(&path), expected, "{}", path.display());
    }
    assert!(notes.join("Clients/Martin/brief.md").is_file() && notes.join("Empty/Sub").is_dir());
    assert_eq!(mode(&data.join("history").join(format!("{}.git", brain.id))), 0o700);
    assert_eq!(mode(&data.join("index").join(&brain.id)), 0o700);
}

#[test]
fn a_data_directory_left_open_by_an_earlier_version_is_closed_at_start() {
    let dir = scratch();
    let data = dir.path().join("data");
    let brain = {
        let svc = Service::open(&data).unwrap();
        let admin = user(&svc, "admin", Role::Admin);
        let brain = svc.create_brain(&admin, "Agence").unwrap();
        svc.write(&admin, &brain.id, "Clients/brief.md", b"x".to_vec(), WriteMode::Overwrite).unwrap();
        brain
    };
    // As an installation of an earlier version left it: 0750 or 0755
    // folders, 0640 or 0644 files.
    std::fs::create_dir_all(data.join("bin")).unwrap();
    std::fs::write(data.join("bin/memex"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(data.join("backups")).unwrap();
    std::fs::write(data.join("backups/old.tar.gz"), "backup").unwrap();
    for path in everything_in(&data) {
        if path.is_symlink() {
            continue;
        }
        // Git keeps its objects read-only; the rights of others are added
        // to whatever the owner has.
        let owner = mode(&path) & 0o700;
        set_mode(&path, owner | if path.is_dir() { 0o055 } else { 0o044 });
    }
    set_mode(&data.join("bin/memex"), 0o755);
    let outside = dir.path().join("elsewhere.txt");
    std::fs::write(&outside, "not ours to change").unwrap();
    set_mode(&outside, 0o644);
    std::os::unix::fs::symlink(&outside, data.join("link")).unwrap();

    let svc = Service::open(&data).unwrap();
    for path in everything_in(&data) {
        if path.is_symlink() || path.starts_with(data.join("bin")) {
            continue;
        }
        assert_eq!(mode(&path) & 0o077, 0, "{} is still open to others", path.display());
    }
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&data.join("brains").join(&brain.slug).join("Clients/brief.md")), 0o600);
    assert_eq!(mode(&data.join("backups/old.tar.gz")), 0o600);
    // The program is not data, and a link is not followed.
    assert_eq!(mode(&data.join("bin/memex")), 0o755);
    assert_eq!(mode(&outside), 0o644);
    // Everything still works.
    let admin = Principal { role: Role::Admin, ..user(&svc, "second", Role::Admin) };
    assert_eq!(svc.read(&admin, &brain.id, "Clients/brief.md").unwrap().bytes, b"x");
    drop(svc);

    // Done once: a file opened to others afterwards, deep in the
    // directory, is not looked for at every start (and cannot be reached
    // through the closed directory anyway).
    let deep = data.join("brains").join(&brain.slug).join("Clients/brief.md");
    set_mode(&deep, 0o644);
    drop(Service::open(&data).unwrap());
    assert_eq!(mode(&deep), 0o644);
    // An open door is noticed again.
    set_mode(&data, 0o755);
    drop(Service::open(&data).unwrap());
    assert_eq!((mode(&data), mode(&deep)), (0o700, 0o600));
}

#[test]
fn the_desktop_app_leaves_modes_to_the_user() {
    let dir = scratch();
    let (data, notes) = (dir.path().join("app-data"), dir.path().join("Notes"));
    std::fs::create_dir_all(&notes).unwrap();
    set_mode(&notes, 0o755);
    let svc = Service::open_with(ServiceOptions { data_dir: data.clone(), brains_dir: Some(notes.clone()) })
        .unwrap();
    let admin = user(&svc, "me", Role::Admin);
    let brain = svc.create_brain(&admin, "Perso").unwrap();
    svc.write(&admin, &brain.id, "Journal/today.md", b"x".to_vec(), WriteMode::Overwrite).unwrap();
    // The folder shared with other tools is as any program would make it
    // under the umask of the tests (022).
    assert_eq!(mode(&notes), 0o755);
    assert_eq!(mode(&notes.join(&brain.slug)), 0o755);
    assert_eq!(mode(&notes.join(&brain.slug).join("Journal")), 0o755);
    assert_eq!(mode(&notes.join(&brain.slug).join("Journal/today.md")), 0o644);
    assert_eq!(mode(&data), 0o755);
}
