//! File index, change log and link graph of a brain.

use crate::{db_err, users::like_prefix, Store};
use memex_core::{Change, ChangeOp, Error, FileMeta, Result};
use memex_crypt::BrainCipher;
use rusqlite::{params, OptionalExtension, Row};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

/// Translates the paths and hashes of one brain between what callers see
/// and what is stored. For a clear brain both are the same thing.
pub(crate) struct Codec(pub(crate) Option<Arc<BrainCipher>>);

impl Codec {
    pub(crate) fn path_in<'a>(&self, plain: &'a str) -> Result<Cow<'a, str>> {
        match &self.0 {
            None => Ok(Cow::Borrowed(plain)),
            Some(cipher) => {
                cipher.store_path(plain).map(Cow::Owned).map_err(|e| Error::from_crypt(e, "a path"))
            }
        }
    }

    pub(crate) fn path_out(&self, stored: String) -> Result<String> {
        match &self.0 {
            None => Ok(stored),
            Some(cipher) => cipher.plain_path(&stored).map_err(|e| Error::from_crypt(e, "a path")),
        }
    }

    pub(crate) fn hash_in<'a>(&self, plain: &'a str) -> Result<Cow<'a, str>> {
        match &self.0 {
            None => Ok(Cow::Borrowed(plain)),
            Some(cipher) => {
                cipher.store_hash(plain).map(Cow::Owned).map_err(|e| Error::from_crypt(e, "a hash"))
            }
        }
    }

    pub(crate) fn hash_out(&self, stored: String) -> Result<String> {
        match &self.0 {
            None => Ok(stored),
            Some(cipher) => cipher.plain_hash(&stored).map_err(|e| Error::from_crypt(e, "a hash")),
        }
    }

    fn opt_path_in(&self, plain: &Option<String>) -> Result<Option<String>> {
        plain.as_deref().map(|p| self.path_in(p).map(Cow::into_owned)).transpose()
    }

    fn opt_path_out(&self, stored: Option<String>) -> Result<Option<String>> {
        stored.map(|p| self.path_out(p)).transpose()
    }

    fn opt_hash_out(&self, stored: Option<String>) -> Result<Option<String>> {
        stored.map(|h| self.hash_out(h)).transpose()
    }

    fn file_out(&self, mut file: FileMeta) -> Result<FileMeta> {
        if self.0.is_some() {
            file.path = self.path_out(file.path)?;
            file.hash = self.hash_out(file.hash)?;
        }
        Ok(file)
    }

    fn files_out(&self, files: Vec<FileMeta>) -> Result<Vec<FileMeta>> {
        if self.0.is_none() {
            return Ok(files);
        }
        let mut files = files.into_iter().map(|f| self.file_out(f)).collect::<Result<Vec<_>>>()?;
        // Stored names sort differently from the names they stand for.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    fn change_out(&self, mut change: Change) -> Result<Change> {
        if self.0.is_some() {
            change.path = self.path_out(change.path)?;
            change.hash = self.opt_hash_out(change.hash)?;
            change.prev_hash = self.opt_hash_out(change.prev_hash)?;
            change.moved_from = self.opt_path_out(change.moved_from)?;
            change.moved_to = self.opt_path_out(change.moved_to)?;
        }
        Ok(change)
    }

    fn changes_out(&self, changes: Vec<Change>) -> Result<Vec<Change>> {
        if self.0.is_none() {
            return Ok(changes);
        }
        changes.into_iter().map(|c| self.change_out(c)).collect()
    }
}

/// A save of the editor that the next one by the same person may continue
/// (see [`Store::open_autosave_entry`]).
#[derive(Debug, Clone, PartialEq)]
pub struct AutosaveEntry {
    /// Sequence number of that save.
    pub seq: i64,
    /// When the entry of the history it belongs to began.
    pub started: i64,
    /// Its commit, if it has one of its own.
    pub commit_oid: Option<String>,
}

/// A change about to be appended to a brain's log.
#[derive(Debug, Clone)]
pub struct NewChange {
    pub path: String,
    pub op: ChangeOp,
    /// Content hash after the change (`None` for deletions).
    pub hash: Option<String>,
    pub size: i64,
    /// Git blob holding the content, so old versions can be read back.
    pub blob_oid: Option<String>,
    pub author_id: Option<String>,
    pub author_name: String,
    pub via: String,
    pub client: Option<String>,
    pub commit_oid: Option<String>,
    /// When the change happened, if not now (a change made elsewhere and
    /// recorded here afterwards).
    pub at: Option<i64>,
    /// On the put of a rename: where the file was moved from.
    pub moved_from: Option<String>,
    /// On the delete of a rename: where the file was moved to.
    pub moved_to: Option<String>,
}

fn file_from(r: &Row<'_>) -> rusqlite::Result<FileMeta> {
    Ok(FileMeta {
        path: r.get("path")?,
        hash: r.get("hash")?,
        size: r.get("size")?,
        seq: r.get("seq")?,
        deleted: r.get::<_, i64>("deleted")? != 0,
        updated_by: r.get("updated_by")?,
        updated_at: r.get("updated_at")?,
    })
}

fn change_from(r: &Row<'_>) -> rusqlite::Result<Change> {
    Ok(Change {
        seq: r.get("seq")?,
        path: r.get("path")?,
        op: ChangeOp::parse(&r.get::<_, String>("op")?),
        hash: r.get("hash")?,
        prev_hash: r.get("prev_hash")?,
        size: r.get("size")?,
        author_id: r.get("author_id")?,
        author_name: r.get("author_name")?,
        via: r.get("via")?,
        client: r.get("client")?,
        commit_oid: r.get("commit_oid")?,
        at: r.get("at")?,
        moved_from: r.get("moved_from")?,
        moved_to: r.get("moved_to")?,
    })
}

impl Store {
    pub(crate) fn codec(&self, brain_id: &str) -> Result<Codec> {
        Ok(Codec(self.cipher(brain_id)?))
    }

    /// Appends changes to the log and updates the file index, atomically.
    /// Returns the recorded entries with their sequence numbers.
    pub fn record_changes(&self, brain_id: &str, changes: &[NewChange]) -> Result<Vec<Change>> {
        self.record_with(brain_id, changes, |_, _| Ok(()))
    }

    /// Records a save of the editor: a change like any other in the log,
    /// which belongs to the entry of the history that began at `started`.
    ///
    /// With `continues`, the sequence number of the previous save of that
    /// entry, the new change takes its place in the history: the previous
    /// row is marked superseded and no longer listed by
    /// [`Store::path_history`]. It stays in the log, so a version someone
    /// was given can still be read by its hash. The saves before it in the
    /// same entry that nobody but their writer was given are removed; the
    /// one just superseded is not, because its writer may not have heard
    /// yet that the new save went through and still holds it as a base.
    pub fn record_autosave(
        &self,
        brain_id: &str,
        change: &NewChange,
        started: i64,
        continues: Option<i64>,
    ) -> Result<Change> {
        let recorded = self.record_with(brain_id, std::slice::from_ref(change), |c, out| {
            let new = &mut out[0];
            c.execute(
                "UPDATE changes SET autosave = ?3, unread = 1 WHERE brain_id = ?1 AND seq = ?2",
                params![brain_id, new.seq, started],
            )?;
            let Some(previous) = continues else { return Ok(()) };
            // The entry starts from the version its first save started from.
            let before: Option<String> = c.query_row(
                "SELECT prev_hash FROM changes WHERE brain_id = ?1 AND seq = ?2",
                params![brain_id, previous],
                |r| r.get(0),
            )?;
            c.execute(
                "UPDATE changes SET prev_hash = ?3 WHERE brain_id = ?1 AND seq = ?2",
                params![brain_id, new.seq, before],
            )?;
            new.prev_hash = before;
            // Its commit was replaced, or belongs to the entry no more.
            c.execute(
                "UPDATE changes SET superseded = 1, commit_oid = NULL WHERE brain_id = ?1 AND seq = ?2",
                params![brain_id, previous],
            )?;
            c.execute(
                "DELETE FROM changes
                 WHERE brain_id = ?1 AND path = ?2 AND seq < ?3
                   AND superseded = 1 AND unread = 1 AND autosave = ?4",
                params![brain_id, new.path, previous, started],
            )?;
            Ok(())
        })?;
        recorded.into_iter().next().ok_or_else(|| Error::internal("change was not recorded"))
    }

    /// [`Store::record_changes`], with `extra` run in the same transaction
    /// on the recorded changes as they are stored.
    fn record_with(
        &self,
        brain_id: &str,
        changes: &[NewChange],
        extra: impl FnOnce(&rusqlite::Connection, &mut Vec<Change>) -> rusqlite::Result<()>,
    ) -> Result<Vec<Change>> {
        let codec = self.codec(brain_id)?;
        if codec.0.is_none() {
            return self.record_stored_changes(brain_id, changes, false, extra);
        }
        let stored = changes
            .iter()
            .map(|ch| {
                Ok(NewChange {
                    path: codec.path_in(&ch.path)?.into_owned(),
                    hash: ch.hash.as_deref().map(|h| codec.hash_in(h).map(Cow::into_owned)).transpose()?,
                    moved_from: codec.opt_path_in(&ch.moved_from)?,
                    moved_to: codec.opt_path_in(&ch.moved_to)?,
                    ..ch.clone()
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let recorded = self.record_stored_changes(brain_id, &stored, true, extra)?;
        // What the caller gets back is what it gave, not what was stored.
        recorded
            .into_iter()
            .zip(changes)
            .map(|(done, given)| {
                Ok(Change {
                    path: given.path.clone(),
                    hash: given.hash.clone(),
                    prev_hash: codec.opt_hash_out(done.prev_hash)?,
                    moved_from: given.moved_from.clone(),
                    moved_to: given.moved_to.clone(),
                    ..done
                })
            })
            .collect()
    }

    /// [`Store::record_changes`] on values as they are stored.
    fn record_stored_changes(
        &self,
        brain_id: &str,
        changes: &[NewChange],
        sealed: bool,
        extra: impl FnOnce(&rusqlite::Connection, &mut Vec<Change>) -> rusqlite::Result<()>,
    ) -> Result<Vec<Change>> {
        let now = memex_core::now();
        self.tx(|c| {
            let mut seq: i64 =
                c.query_row("SELECT seq FROM brains WHERE id = ?1", params![brain_id], |r| r.get(0))?;
            let mut out = Vec::with_capacity(changes.len());
            // How much the brain grows or shrinks, for `brains.bytes`.
            let mut growth: i64 = 0;
            for ch in changes {
                seq += 1;
                let at = ch.at.unwrap_or(now);
                let prev: Option<(String, i64)> = c
                    .query_row(
                        "SELECT hash, size FROM files WHERE brain_id = ?1 AND path = ?2 AND deleted = 0",
                        params![brain_id, ch.path],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let prev_size = prev.as_ref().map_or(0, |(_, size)| *size);
                let prev_hash = prev.map(|(hash, _)| hash);
                growth += match ch.op {
                    ChangeOp::Put => ch.size - prev_size,
                    ChangeOp::Delete => -prev_size,
                };
                c.execute(
                    "INSERT INTO changes(brain_id, seq, path, op, hash, prev_hash, size, blob_oid,
                                         author_id, author_name, via, client, commit_oid, at,
                                         moved_from, moved_to)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    params![
                        brain_id,
                        seq,
                        ch.path,
                        ch.op.as_str(),
                        ch.hash,
                        prev_hash,
                        ch.size,
                        ch.blob_oid,
                        ch.author_id,
                        ch.author_name,
                        ch.via,
                        ch.client,
                        ch.commit_oid,
                        at,
                        ch.moved_from,
                        ch.moved_to
                    ],
                )?;
                match ch.op {
                    ChangeOp::Put => {
                        c.execute(
                            "INSERT INTO files(brain_id, path, hash, size, seq, deleted, updated_by, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)
                             ON CONFLICT(brain_id, path) DO UPDATE SET
                                hash = excluded.hash, size = excluded.size, seq = excluded.seq,
                                deleted = 0, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
                            params![brain_id, ch.path, ch.hash, ch.size, seq, ch.author_name, at],
                        )?;
                    }
                    ChangeOp::Delete => {
                        c.execute(
                            "UPDATE files SET deleted = 1, seq = ?3, size = 0, updated_by = ?4, updated_at = ?5
                             WHERE brain_id = ?1 AND path = ?2",
                            params![brain_id, ch.path, seq, ch.author_name, at],
                        )?;
                        let links = if sealed { "sealed_links" } else { "links" };
                        c.execute(
                            &format!("DELETE FROM {links} WHERE brain_id = ?1 AND src_path = ?2"),
                            params![brain_id, ch.path],
                        )?;
                    }
                }
                out.push(Change {
                    seq,
                    path: ch.path.clone(),
                    op: ch.op,
                    hash: ch.hash.clone(),
                    prev_hash,
                    size: ch.size,
                    author_id: ch.author_id.clone(),
                    author_name: ch.author_name.clone(),
                    via: ch.via.clone(),
                    client: ch.client.clone(),
                    commit_oid: ch.commit_oid.clone(),
                    at,
                    moved_from: ch.moved_from.clone(),
                    moved_to: ch.moved_to.clone(),
                });
            }
            c.execute(
                "UPDATE brains SET seq = ?2, bytes = MAX(bytes + ?3, 0) WHERE id = ?1",
                params![brain_id, seq, growth],
            )?;
            extra(c, &mut out)?;
            Ok(out)
        })
    }

    /// The entry of the history that a save of the editor by `author_id`
    /// through `via` would continue: the latest change of `path`, if it is
    /// itself such a save by the same person.
    pub fn open_autosave_entry(
        &self,
        brain_id: &str,
        path: &str,
        author_id: &str,
        via: &str,
    ) -> Result<Option<AutosaveEntry>> {
        let path = self.codec(brain_id)?.path_in(path)?;
        let latest = self
            .conn()
            .query_row(
                "SELECT seq, autosave, commit_oid, author_id, via, client, op FROM changes
                 WHERE brain_id = ?1 AND path = ?2 ORDER BY seq DESC LIMIT 1",
                params![brain_id, path],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        Ok(latest.and_then(|(seq, started, commit_oid, author, row_via, client, op)| {
            let same_writer = author.as_deref() == Some(author_id) && row_via == via && client.is_none();
            started.filter(|_| same_writer && op == "put").map(|started| AutosaveEntry {
                seq,
                started,
                commit_oid,
            })
        }))
    }

    /// Notes that the versions of `path` (of every file of the brain,
    /// without a path) were given to someone: from now on they are kept.
    pub fn mark_read(&self, brain_id: &str, path: Option<&str>) -> Result<()> {
        let codec = self.codec(brain_id)?;
        let path = path.map(|p| codec.path_in(p)).transpose()?;
        let conn = self.conn();
        // There is almost never anything to note: look before writing.
        let any: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM changes
                               WHERE brain_id = ?1 AND unread = 1 AND (?2 IS NULL OR path = ?2))",
                params![brain_id, path],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if any {
            conn.execute(
                "UPDATE changes SET unread = 0 WHERE brain_id = ?1 AND unread = 1 AND (?2 IS NULL OR path = ?2)",
                params![brain_id, path],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Ids of the git blobs the log of a brain points at: the versions
    /// that must stay readable, whatever the history repository can reach
    /// from its head.
    pub fn referenced_blobs(&self, brain_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT DISTINCT blob_oid FROM changes WHERE brain_id = ?1 AND blob_oid IS NOT NULL")
            .map_err(db_err)?;
        let rows = st.query_map(params![brain_id], |r| r.get(0)).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Live (non-deleted) file entry.
    pub fn get_file(&self, brain_id: &str, path: &str) -> Result<Option<FileMeta>> {
        let codec = self.codec(brain_id)?;
        let path = codec.path_in(path)?;
        let file = self
            .conn()
            .query_row(
                "SELECT * FROM files WHERE brain_id = ?1 AND path = ?2 AND deleted = 0",
                params![brain_id, path],
                file_from,
            )
            .optional()
            .map_err(db_err)?;
        file.map(|f| codec.file_out(f)).transpose()
    }

    /// Last modification time of the live files among `paths`. Paths that
    /// hold no file are absent from the answer.
    pub fn file_times(&self, brain_id: &str, paths: &[&str]) -> Result<HashMap<String, i64>> {
        let codec = self.codec(brain_id)?;
        let stored = paths.iter().map(|p| codec.path_in(p)).collect::<Result<Vec<_>>>()?;
        let conn = self.conn();
        let mut st = conn
            .prepare_cached("SELECT updated_at FROM files WHERE brain_id = ?1 AND path = ?2 AND deleted = 0")
            .map_err(db_err)?;
        let mut out = HashMap::with_capacity(paths.len());
        for (path, stored) in paths.iter().zip(&stored) {
            let at: Option<i64> =
                st.query_row(params![brain_id, stored], |r| r.get(0)).optional().map_err(db_err)?;
            if let Some(at) = at {
                out.insert(path.to_string(), at);
            }
        }
        Ok(out)
    }

    /// Adds reads of notes: for each `(brain, path)`, the time of the
    /// latest read and how many there were. One transaction for the whole
    /// batch. Only brains stored in clear keep such rows: what concerns a
    /// brain that is encrypted, being encrypted, or gone is dropped here,
    /// in the statement itself, so that a read noted just before a brain
    /// was encrypted cannot land after.
    pub fn record_reads(&self, reads: &[(String, String, i64, i64)]) -> Result<()> {
        if reads.is_empty() {
            return Ok(());
        }
        self.tx(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT INTO file_reads (brain_id, path, read_at, reads)
                 SELECT ?1, ?2, ?3, ?4 WHERE (SELECT enc_state FROM brains WHERE id = ?1) = ''
                 ON CONFLICT (brain_id, path) DO UPDATE SET
                    read_at = MAX(read_at, excluded.read_at), reads = reads + excluded.reads",
            )?;
            for (brain_id, path, at, count) in reads {
                st.execute(params![brain_id, path, at, count])?;
            }
            Ok(())
        })
    }

    /// `(time of the last read, number of reads)` of every note of a brain
    /// that was read since reads are recorded.
    pub fn reads(&self, brain_id: &str) -> Result<HashMap<String, (i64, i64)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare_cached("SELECT path, read_at, reads FROM file_reads WHERE brain_id = ?1")
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// How many notes have their reads recorded, all brains together.
    pub fn count_reads(&self) -> Result<i64> {
        self.conn().query_row("SELECT COUNT(*) FROM file_reads", [], |r| r.get(0)).map_err(db_err)
    }

    /// The same for some paths only.
    pub fn reads_of(&self, brain_id: &str, paths: &[&str]) -> Result<HashMap<String, (i64, i64)>> {
        let conn = self.conn();
        let mut st = conn
            .prepare_cached("SELECT read_at, reads FROM file_reads WHERE brain_id = ?1 AND path = ?2")
            .map_err(db_err)?;
        let mut out = HashMap::with_capacity(paths.len());
        for path in paths {
            let row: Option<(i64, i64)> = st
                .query_row(params![brain_id, path], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(db_err)?;
            if let Some(row) = row {
                out.insert(path.to_string(), row);
            }
        }
        Ok(out)
    }

    /// Carries what is known of the reads of `from` over to `to` (the note
    /// moved), or drops it without `to` (the note was deleted).
    pub fn move_reads(&self, brain_id: &str, from: &str, to: Option<&str>) -> Result<()> {
        let conn = self.conn();
        match to {
            Some(to) => conn.execute(
                "UPDATE OR REPLACE file_reads SET path = ?3 WHERE brain_id = ?1 AND path = ?2",
                params![brain_id, from, to],
            ),
            None => conn
                .execute("DELETE FROM file_reads WHERE brain_id = ?1 AND path = ?2", params![brain_id, from]),
        }
        .map_err(db_err)?;
        Ok(())
    }

    /// All live files of a brain, sorted by path.
    pub fn list_files(&self, brain_id: &str) -> Result<Vec<FileMeta>> {
        let codec = self.codec(brain_id)?;
        let files = {
            let conn = self.conn();
            let mut st = conn
                .prepare("SELECT * FROM files WHERE brain_id = ?1 AND deleted = 0 ORDER BY path")
                .map_err(db_err)?;
            let rows = st.query_map(params![brain_id], file_from).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        codec.files_out(files)
    }

    /// Number of live files of a brain, whether or not it can be opened.
    pub fn count_files(&self, brain_id: &str) -> Result<usize> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM files WHERE brain_id = ?1 AND deleted = 0",
                params![brain_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as usize)
            .map_err(db_err)
    }

    /// Live files at or below `prefix`.
    pub fn list_files_under(&self, brain_id: &str, prefix: &str) -> Result<Vec<FileMeta>> {
        let codec = self.codec(brain_id)?;
        let prefix = codec.path_in(prefix)?;
        let files = {
            let conn = self.conn();
            let mut st = conn
                .prepare(
                    "SELECT * FROM files WHERE brain_id = ?1 AND deleted = 0
                     AND (path = ?2 OR path LIKE ?3 ESCAPE '\\') ORDER BY path",
                )
                .map_err(db_err)?;
            let rows =
                st.query_map(params![brain_id, prefix, like_prefix(&prefix)], file_from).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        codec.files_out(files)
    }

    /// Changes with `seq > since`, oldest first.
    pub fn changes_since(&self, brain_id: &str, since: i64, limit: i64) -> Result<Vec<Change>> {
        let codec = self.codec(brain_id)?;
        let changes = {
            let conn = self.conn();
            let mut st = conn
                .prepare("SELECT * FROM changes WHERE brain_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3")
                .map_err(db_err)?;
            let rows = st.query_map(params![brain_id, since, limit], change_from).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        codec.changes_out(changes)
    }

    /// Most recent entries of the history first.
    pub fn recent_changes(&self, brain_id: &str, limit: i64) -> Result<Vec<Change>> {
        let codec = self.codec(brain_id)?;
        let changes = {
            let conn = self.conn();
            let mut st = conn
                .prepare(
                    "SELECT * FROM changes WHERE brain_id = ?1 AND superseded = 0 ORDER BY seq DESC LIMIT ?2",
                )
                .map_err(db_err)?;
            let rows = st.query_map(params![brain_id, limit], change_from).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        codec.changes_out(changes)
    }

    /// History of one path, most recent first. Successive saves of the
    /// editor that make one entry are listed once, as the latest of them.
    pub fn path_history(&self, brain_id: &str, path: &str, limit: i64) -> Result<Vec<Change>> {
        let codec = self.codec(brain_id)?;
        let stored = codec.path_in(path)?;
        let changes = {
            let conn = self.conn();
            let mut st = conn
                .prepare(
                    "SELECT * FROM changes WHERE brain_id = ?1 AND path = ?2 AND superseded = 0
                     ORDER BY seq DESC LIMIT ?3",
                )
                .map_err(db_err)?;
            let rows = st.query_map(params![brain_id, stored, limit], change_from).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        codec.changes_out(changes)
    }

    /// Git blob id of a past version of `path`, identified by content hash.
    pub fn blob_for_hash(&self, brain_id: &str, path: &str, hash: &str) -> Result<Option<String>> {
        let codec = self.codec(brain_id)?;
        // A hash that is not one cannot be stored, hence matches nothing.
        let (path, Ok(hash)) = (codec.path_in(path)?, codec.hash_in(hash)) else { return Ok(None) };
        self.conn()
            .query_row(
                "SELECT blob_oid FROM changes
                 WHERE brain_id = ?1 AND path = ?2 AND hash = ?3 AND blob_oid IS NOT NULL
                 ORDER BY seq DESC LIMIT 1",
                params![brain_id, path, hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// Git blob id of the version recorded at `seq`.
    pub fn blob_for_seq(&self, brain_id: &str, path: &str, seq: i64) -> Result<Option<String>> {
        let path = self.codec(brain_id)?.path_in(path)?;
        self.conn()
            .query_row(
                "SELECT blob_oid FROM changes WHERE brain_id = ?1 AND path = ?2 AND seq = ?3",
                params![brain_id, path, seq],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| o.flatten())
            .map_err(db_err)
    }

    /// Sequence number of the latest deletion recorded at `path` (a move
    /// away is one), or 0 when the path was never emptied. What was written
    /// there after it is the current life of the file.
    pub fn last_delete_seq(&self, brain_id: &str, path: &str) -> Result<i64> {
        let path = self.codec(brain_id)?.path_in(path)?;
        self.conn()
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM changes
                 WHERE brain_id = ?1 AND path = ?2 AND op = 'delete'",
                params![brain_id, path],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// For each path deleted at or after change `from`, the sequence number
    /// of its latest deletion. A path that is absent was not emptied since.
    pub fn last_deletes_from(&self, brain_id: &str, from: i64) -> Result<HashMap<String, i64>> {
        let codec = self.codec(brain_id)?;
        let rows: Vec<(String, i64)> = {
            let conn = self.conn();
            let mut st = conn
                .prepare(
                    "SELECT path, MAX(seq) FROM changes
                     WHERE brain_id = ?1 AND seq >= ?2 AND op = 'delete' GROUP BY path",
                )
                .map_err(db_err)?;
            let rows =
                st.query_map(params![brain_id, from], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        rows.into_iter().map(|(path, seq)| Ok((codec.path_out(path)?, seq))).collect()
    }

    /// Like [`Store::blob_for_hash`], among the versions recorded after
    /// change `after` only.
    pub fn blob_for_hash_after(
        &self,
        brain_id: &str,
        path: &str,
        hash: &str,
        after: i64,
    ) -> Result<Option<String>> {
        let codec = self.codec(brain_id)?;
        let (path, Ok(hash)) = (codec.path_in(path)?, codec.hash_in(hash)) else { return Ok(None) };
        self.conn()
            .query_row(
                "SELECT blob_oid FROM changes
                 WHERE brain_id = ?1 AND path = ?2 AND hash = ?3 AND seq > ?4 AND blob_oid IS NOT NULL
                 ORDER BY seq DESC LIMIT 1",
                params![brain_id, path, hash, after],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    // ----- links ------------------------------------------------------

    /// Replaces the outgoing links of a note.
    pub fn set_links(&self, brain_id: &str, src_path: &str, targets: &[String]) -> Result<()> {
        if let Some(cipher) = self.cipher(brain_id)? {
            return self.set_sealed_links(&cipher, src_path, targets);
        }
        self.tx(|c| {
            c.execute(
                "DELETE FROM links WHERE brain_id = ?1 AND src_path = ?2",
                params![brain_id, src_path],
            )?;
            for t in targets {
                c.execute(
                    "INSERT OR IGNORE INTO links(brain_id, src_path, target) VALUES (?1, ?2, ?3)",
                    params![brain_id, src_path, t],
                )?;
            }
            Ok(())
        })
    }

    /// Every `(source path, raw target)` pair of a brain.
    pub fn all_links(&self, brain_id: &str) -> Result<Vec<(String, String)>> {
        if let Some(cipher) = self.cipher(brain_id)? {
            return self.all_sealed_links(&cipher);
        }
        let conn = self.conn();
        let mut st = conn
            .prepare("SELECT src_path, target FROM links WHERE brain_id = ?1 ORDER BY src_path")
            .map_err(db_err)?;
        let rows = st.query_map(params![brain_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

/// Encrypted brains: the links of a note are one encrypted list, so that
/// loading the graph opens one value per note rather than one per link.
impl Store {
    fn set_sealed_links(&self, cipher: &BrainCipher, src_path: &str, targets: &[String]) -> Result<()> {
        let brain_id = cipher.brain_id();
        let stored = cipher.store_path(src_path).map_err(|e| Error::from_crypt(e, "a path"))?;
        if targets.is_empty() {
            self.conn()
                .execute(
                    "DELETE FROM sealed_links WHERE brain_id = ?1 AND src_path = ?2",
                    params![brain_id, stored],
                )
                .map_err(db_err)?;
            return Ok(());
        }
        // Sorted and without repeats, as the rows of `links` come out.
        let mut targets: Vec<&str> = targets.iter().map(String::as_str).collect();
        targets.sort_unstable();
        targets.dedup();
        let plain = serde_json::to_vec(&targets).map_err(Error::internal)?;
        let sealed = cipher.seal_value("links", &stored, &plain);
        self.conn()
            .execute(
                "INSERT INTO sealed_links(brain_id, src_path, targets) VALUES (?1, ?2, ?3)
                 ON CONFLICT(brain_id, src_path) DO UPDATE SET targets = excluded.targets",
                params![brain_id, stored, sealed],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn all_sealed_links(&self, cipher: &BrainCipher) -> Result<Vec<(String, String)>> {
        let rows: Vec<(String, Vec<u8>)> = {
            let conn = self.conn();
            let mut st = conn
                .prepare("SELECT src_path, targets FROM sealed_links WHERE brain_id = ?1")
                .map_err(db_err)?;
            let rows =
                st.query_map(params![cipher.brain_id()], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)?
        };
        let mut out = Vec::with_capacity(rows.len() * 2);
        for (stored, sealed) in rows {
            let plain =
                cipher.open_value("links", &stored, &sealed).map_err(|e| Error::from_crypt(e, "links"))?;
            let targets: Vec<String> = serde_json::from_slice(&plain).map_err(Error::internal)?;
            let src = cipher.plain_path(&stored).map_err(|e| Error::from_crypt(e, "a path"))?;
            out.extend(targets.into_iter().map(|target| (src.clone(), target)));
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::tests::{brain, user};
    use memex_core::Role;

    fn put(path: &str, hash: &str) -> NewChange {
        NewChange {
            path: path.into(),
            op: ChangeOp::Put,
            hash: Some(hash.into()),
            size: 3,
            blob_oid: Some(format!("oid-{hash}")),
            author_id: None,
            author_name: "t".into(),
            via: "web".into(),
            client: None,
            commit_oid: None,
            at: None,
            moved_from: None,
            moved_to: None,
        }
    }

    #[test]
    fn the_size_of_a_brain_follows_its_files() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Member);
        let (b, other) = (brain(&s, "b", &u), brain(&s, "other", &u));
        let sized = |path: &str, hash: &str, size| NewChange { size, ..put(path, hash) };
        let delete = |path: &str| NewChange {
            op: ChangeOp::Delete,
            hash: None,
            blob_oid: None,
            size: 0,
            ..put(path, "")
        };
        assert_eq!(s.usage_of(&u.id).unwrap(), (2, 0));

        s.record_changes(&b.id, &[sized("a.md", "h1", 100), sized("b.md", "h2", 50)]).unwrap();
        s.record_changes(&other.id, &[sized("c.md", "h3", 7)]).unwrap();
        assert_eq!(s.usage_of(&u.id).unwrap(), (2, 157));
        // Replacing counts the difference, deleting gives the space back,
        // and deleting what is already gone changes nothing.
        s.record_changes(&b.id, &[sized("a.md", "h4", 30)]).unwrap();
        s.record_changes(&b.id, &[delete("b.md")]).unwrap();
        s.record_changes(&b.id, &[delete("b.md")]).unwrap();
        assert_eq!(s.usage_of(&u.id).unwrap(), (2, 37));
        s.record_changes(&b.id, &[sized("b.md", "h5", 3)]).unwrap();
        let per_brain: Vec<(String, i64)> = s
            .brains_created_by(&u.id)
            .unwrap()
            .into_iter()
            .map(|(brain, bytes)| (brain.slug, bytes))
            .collect();
        assert_eq!(per_brain, vec![("b".to_string(), 33), ("other".to_string(), 7)]);

        s.delete_brain(&b.id).unwrap();
        assert_eq!(s.usage_of(&u.id).unwrap(), (1, 7));
        assert_eq!(s.usage_of("nobody").unwrap(), (0, 0));
    }

    #[test]
    fn change_log_and_index() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        let r = s.record_changes(&b.id, &[put("a.md", "h1"), put("d/b.md", "h2")]).unwrap();
        assert_eq!(r.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![1, 2]);
        let r = s.record_changes(&b.id, &[put("a.md", "h3")]).unwrap();
        assert_eq!(r[0].prev_hash.as_deref(), Some("h1"));
        assert_eq!(s.get_brain(&b.id).unwrap().unwrap().seq, 3);
        assert_eq!(s.get_file(&b.id, "a.md").unwrap().unwrap().hash, "h3");
        assert_eq!(s.blob_for_hash(&b.id, "a.md", "h1").unwrap().as_deref(), Some("oid-h1"));

        let del = NewChange { op: ChangeOp::Delete, hash: None, blob_oid: None, ..put("a.md", "") };
        s.record_changes(&b.id, &[del]).unwrap();
        assert!(s.get_file(&b.id, "a.md").unwrap().is_none());
        assert_eq!(s.list_files(&b.id).unwrap().len(), 1);
        assert_eq!(s.changes_since(&b.id, 2, 100).unwrap().len(), 2);
        assert_eq!(s.path_history(&b.id, "a.md", 10).unwrap().len(), 3);
        assert_eq!(s.list_files_under(&b.id, "d").unwrap().len(), 1);

        // A rename and a change made earlier elsewhere keep what they say.
        let moved = NewChange { moved_from: Some("old.md".into()), at: Some(42), ..put("moved.md", "h9") };
        let recorded = s.record_changes(&b.id, &[moved]).unwrap();
        assert_eq!((recorded[0].moved_from.as_deref(), recorded[0].at), (Some("old.md"), 42));
        let stored = &s.path_history(&b.id, "moved.md", 1).unwrap()[0];
        assert_eq!(
            (stored.moved_from.as_deref(), stored.moved_to.as_deref(), stored.at),
            (Some("old.md"), None, 42)
        );
        assert_eq!(s.get_file(&b.id, "moved.md").unwrap().unwrap().updated_at, 42);
        s.record_changes(
            &b.id,
            &[NewChange { op: ChangeOp::Delete, hash: None, blob_oid: None, ..put("moved.md", "") }],
        )
        .unwrap();

        // Re-creating a deleted file has no previous hash.
        let r = s.record_changes(&b.id, &[put("a.md", "h4")]).unwrap();
        assert_eq!(r[0].prev_hash, None);
    }

    #[test]
    fn links() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        s.set_links(&b.id, "a.md", &["b".into(), "c".into(), "b".into()]).unwrap();
        s.set_links(&b.id, "a.md", &["c".into()]).unwrap();
        assert_eq!(s.all_links(&b.id).unwrap(), vec![("a.md".to_string(), "c".to_string())]);
    }

    #[test]
    fn the_current_life_of_a_path_starts_after_its_latest_deletion() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        let gone =
            |path: &str| NewChange { op: ChangeOp::Delete, hash: None, blob_oid: None, ..put(path, "") };
        // seq 1..=6
        s.record_changes(&b.id, &[put("a.md", "h1"), put("b.md", "h2")]).unwrap();
        s.record_changes(&b.id, &[gone("a.md")]).unwrap();
        s.record_changes(&b.id, &[put("a.md", "h3"), gone("a.md"), put("a.md", "h1")]).unwrap();

        assert_eq!(s.last_delete_seq(&b.id, "a.md").unwrap(), 5);
        assert_eq!(s.last_delete_seq(&b.id, "b.md").unwrap(), 0);
        assert_eq!(s.last_delete_seq(&b.id, "missing.md").unwrap(), 0);
        assert_eq!(s.last_deletes_from(&b.id, 1).unwrap(), HashMap::from([("a.md".to_string(), 5)]));
        assert_eq!(s.last_deletes_from(&b.id, 5).unwrap().len(), 1);
        assert!(s.last_deletes_from(&b.id, 6).unwrap().is_empty());
        // The same content, written in two lives: only the current one counts.
        assert!(s.blob_for_hash(&b.id, "a.md", "h3").unwrap().is_some());
        assert!(s.blob_for_hash_after(&b.id, "a.md", "h3", 5).unwrap().is_none());
        assert!(s.blob_for_hash_after(&b.id, "a.md", "h1", 5).unwrap().is_some());
        assert!(s.blob_for_hash_after(&b.id, "a.md", "h1", 6).unwrap().is_none());
        assert!(s.blob_for_hash_after(&b.id, "a.md", "h3", 0).unwrap().is_some());
    }
}
