use crate::files::{is_text_path, CommitOptions};
use crate::Service;
use memex_core::{content_hash, Brain, Error, NotePath, Principal, Result, Role, Via};
use memex_search::links::extract_links;
use memex_vault::FileOp;
use serde::Serialize;
use std::collections::HashMap;

/// What [`Service::reconcile`] found.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ReconcileReport {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub indexed: usize,
}

/// A change made elsewhere and already applied to the brain folder.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncedChange {
    pub path: String,
    /// Content hash after the change; `None` for a deletion.
    pub hash: Option<String>,
    /// Who made it. Without a name the change is not recorded here.
    pub author_name: Option<String>,
    /// Interface it was made through (`web`, `mcp`, `sync`…).
    pub via: Option<String>,
    /// AI client that made it, if any.
    pub client: Option<String>,
    /// UNIX time it was made.
    pub at: Option<i64>,
    pub moved_from: Option<String>,
    pub moved_to: Option<String>,
}

impl Service {
    /// The principal used for changes that no user made (files edited
    /// directly on the server's disk).
    pub(crate) fn external_principal() -> Principal {
        Principal {
            user_id: "external".into(),
            user_name: "external".into(),
            role: Role::Admin,
            via: Via::External,
            client: None,
            restrictions: None,
            authorization: None,
            can_write: true,
            keys: None,
        }
    }

    /// Brings the index in line with the brain folder: files added, changed
    /// or removed outside of Memex are recorded as changes made via
    /// `external`, so history, search and sync all see them.
    ///
    /// Runs on `memex reindex` and after a restore; an on-disk watcher would
    /// call the same function.
    pub fn reconcile(&self, brain_id: &str) -> Result<ReconcileReport> {
        let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
        let vault = self.vault(&brain)?;
        let mut known: HashMap<String, String> =
            self.store.list_files(&brain.id)?.into_iter().map(|f| (f.path, f.hash)).collect();
        let mut report = ReconcileReport::default();
        let mut ops = Vec::new();
        for entry in vault.scan()?.into_iter().filter(|e| !e.is_dir) {
            // Not content: if it was indexed before the rule existed, it
            // stays in `known` and leaves the index below.
            if self.is_ignored(&entry.path) {
                continue;
            }
            let path = NotePath::parse(&entry.path)?;
            if entry.size > memex_core::MAX_FILE_SIZE {
                tracing::warn!("skipping {}:{} (over 50 MB)", brain.slug, entry.path);
                known.remove(&entry.path);
                continue;
            }
            // Gone since the scan: the next reconciliation sees it missing.
            let Ok(bytes) = vault.read(&path) else { continue };
            match known.remove(&entry.path) {
                Some(hash) if hash == content_hash(&bytes) => {}
                Some(_) => {
                    report.modified += 1;
                    ops.push(FileOp::Put { path, bytes });
                }
                None => {
                    report.added += 1;
                    ops.push(FileOp::Put { path, bytes });
                }
            }
        }
        for path in known.into_keys() {
            // The scan leaves out names that are not valid paths, so a row
            // with such a path says nothing about the disk: it is kept.
            let Some(path) = self.usable_path(&brain, &path) else { continue };
            report.removed += 1;
            ops.push(FileOp::Delete { path });
        }
        // Commit in batches to keep memory and commit size reasonable.
        let lock = self.write_lock(&brain.id);
        for chunk in ops.chunks(200) {
            let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            // The folder was read without the lock. What is recorded must
            // still be true now that we hold it, or the index would step
            // back behind a write made in between.
            let still_true: Vec<FileOp> = chunk
                .iter()
                .filter(|op| match op {
                    FileOp::Put { path, bytes } => vault.read(path).is_ok_and(|now| now == *bytes),
                    FileOp::Delete { path } => !vault.is_file(path) || self.is_ignored(path.as_str()),
                })
                .cloned()
                .collect();
            // Recorded, never written: the files are on disk already, and
            // writing them back could undo an edit made since they were read.
            self.commit_with(
                &Self::external_principal(),
                &brain,
                still_true,
                "External changes",
                &CommitOptions { found: true, ..Default::default() },
            )?;
        }
        if self.index(&brain)?.is_empty() {
            report.indexed = self.reindex(&brain)?;
        }
        Ok(report)
    }

    /// Records changes that a sync engine applied to the brain folder, with
    /// the author, interface and time they had where they were made, so the
    /// local history reads like the server's. Used by the desktop app for
    /// its replicas; a file edited on disk by the user is not such a change
    /// and goes through [`Service::reconcile`].
    ///
    /// Each change is checked against the folder first: one that is not (or
    /// no longer) what the disk holds is skipped and left to reconciliation.
    /// Returns the number of changes recorded.
    pub fn record_synced(&self, brain_id: &str, changes: &[SyncedChange]) -> Result<usize> {
        let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
        let vault = self.vault(&brain)?;
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut recorded = 0;
        for change in changes {
            let Some(author) = change.author_name.clone().filter(|name| !name.is_empty()) else { continue };
            let Ok(path) = NotePath::parse(&change.path) else { continue };
            if path.is_root() || self.is_ignored(path.as_str()) {
                continue;
            }
            let indexed = self.store.get_file(&brain.id, path.as_str())?;
            let (op, moves) = match &change.hash {
                Some(hash) => {
                    let Ok(bytes) = vault.read(&path) else { continue };
                    if content_hash(&bytes) != *hash || indexed.is_some_and(|f| f.hash == *hash) {
                        continue;
                    }
                    let moves =
                        change.moved_from.iter().map(|from| (from.clone(), change.path.clone())).collect();
                    (FileOp::Put { path, bytes }, moves)
                }
                None => {
                    if indexed.is_none() || vault.is_file(&path) {
                        continue;
                    }
                    let moves = change.moved_to.iter().map(|to| (change.path.clone(), to.clone())).collect();
                    (FileOp::Delete { path }, moves)
                }
            };
            let who = Principal {
                // Known by name only: the account lives on the server.
                user_id: String::new(),
                user_name: author,
                role: Role::Member,
                via: change.via.as_deref().map(Via::parse).unwrap_or(Via::Sync),
                client: change.client.clone(),
                restrictions: None,
                authorization: None,
                can_write: true,
                keys: None,
            };
            let options = CommitOptions { found: true, moves, at: change.at, autosave: None };
            self.commit_with(&who, &brain, vec![op], "Synced change", &options)?;
            recorded += 1;
        }
        Ok(recorded)
    }

    /// Rebuilds the search index and the link table of a brain from disk.
    pub fn reindex(&self, brain: &Brain) -> Result<usize> {
        let vault = self.vault(brain)?;
        let _changed = self.links.changing();
        let index = self.index(brain)?;
        index.clear()?;
        let mut docs = Vec::new();
        for f in self.store.list_files(&brain.id)? {
            if !is_text_path(&f.path) {
                continue;
            }
            let Some(path) = self.usable_path(brain, &f.path) else { continue };
            let bytes = match vault.read(&path) {
                Ok(bytes) => bytes,
                // An index missing what does not decrypt would look whole.
                Err(e) if e.code == "error-decrypt" => return Err(e),
                Err(_) => continue,
            };
            let Ok(text) = String::from_utf8(bytes) else { continue };
            let links = if path.is_markdown() { extract_links(&text) } else { Vec::new() };
            self.store.set_links(&brain.id, &f.path, &links)?;
            docs.push((f.path, text));
        }
        index.upsert_many(&docs)?;
        memex_search::mark_rebuilt(&self.index_dir(brain))?;
        Ok(docs.len())
    }

    /// Reconciles every brain. Returns `(slug, report)` pairs.
    pub fn reconcile_all(&self) -> Result<Vec<(String, ReconcileReport)>> {
        let mut out = Vec::new();
        for brain in self.store.list_brains()? {
            // No key here: done when a member next opens the brain.
            if self.is_encrypted(&brain) && !self.is_open(&brain.id) {
                self.defer_maintenance(&brain)?;
                continue;
            }
            out.push((brain.slug.clone(), self.reconcile(&brain.id)?));
        }
        Ok(out)
    }
}
