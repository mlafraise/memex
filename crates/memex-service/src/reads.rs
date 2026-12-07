//! When notes were last read.
//!
//! Search ranks a note nobody opened for a long time a little lower, and
//! the "to sort" view lists such notes; both need to know when a note was
//! last read. A read must stay a read: nothing is written to the database
//! while serving one. Reads are noted in memory and written in one
//! transaction every [`READ_FLUSH_SECS`] at most, so a busy server makes
//! one small write where it served thousands of reads. What a crash loses
//! is the reads of that interval, which only matter to a ranking nuance.
//!
//! Nothing is noted for encrypted brains. Their disk holds no trace of
//! which notes are read, or when, and this is not worth adding one: for
//! them a note's last use is its last modification.

use crate::Service;
use memex_core::{Brain, Principal, Result, Via};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Reads noted in memory are written to the database this often at most,
/// in seconds.
pub const READ_FLUSH_SECS: u64 = 30;

/// Reads not written yet: `(brain, path)` to `(time of the last one, how
/// many)`.
type Pending = HashMap<(String, String), (i64, i64)>;

pub(crate) struct ReadLog {
    pending: Mutex<Pending>,
    flushed: Mutex<Instant>,
}

impl Default for ReadLog {
    fn default() -> Self {
        ReadLog { pending: Mutex::default(), flushed: Mutex::new(Instant::now()) }
    }
}

impl Service {
    /// Notes that `p` read the note at `path`, a person in the web
    /// interface or an AI client alike. Downloads by sync clients and
    /// maintenance are not consultations.
    pub(crate) fn note_read(&self, p: &Principal, brain: &Brain, path: &str) {
        if !matches!(p.via, Via::Web | Via::Mcp)
            || !crate::files::is_text_path(path)
            || self.is_encrypted(brain)
        {
            return;
        }
        {
            let mut pending = self.reads.pending.lock().unwrap_or_else(|p| p.into_inner());
            let entry = pending.entry((brain.id.clone(), path.to_string())).or_insert((0, 0));
            entry.0 = entry.0.max(memex_core::now());
            entry.1 += 1;
        }
        // Whoever finds the batch old enough writes it; the others go on.
        let due = match self.reads.flushed.try_lock() {
            Ok(mut flushed) if flushed.elapsed() >= Duration::from_secs(READ_FLUSH_SECS) => {
                *flushed = Instant::now();
                true
            }
            _ => false,
        };
        if due {
            if let Err(e) = self.flush_reads() {
                tracing::warn!("cannot record when notes were read: {e}");
            }
        }
    }

    /// Writes the reads noted since the last call to the database. Returns
    /// how many notes they concern. Called by the periodic upkeep of the
    /// server, by a read once the batch is old enough, and when the
    /// service is dropped.
    pub fn flush_reads(&self) -> Result<usize> {
        let batch: Vec<(String, String, i64, i64)> = {
            let mut pending = self.reads.pending.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *pending)
                .into_iter()
                .map(|((brain, path), (at, count))| (brain, path, at, count))
                .collect()
        };
        if let Err(e) = self.store.record_reads(&batch) {
            // Kept for the next attempt.
            let mut pending = self.reads.pending.lock().unwrap_or_else(|p| p.into_inner());
            for (brain, path, at, count) in batch {
                let entry = pending.entry((brain, path)).or_insert((0, 0));
                entry.0 = entry.0.max(at);
                entry.1 += count;
            }
            return Err(e);
        }
        Ok(batch.len())
    }

    /// `(time of the last read, number of reads)` of the notes of `brain`
    /// that were read, among `paths` or, without them, all of them. Reads
    /// not written yet are counted. Empty for an encrypted brain.
    pub(crate) fn reads_of(
        &self,
        brain: &Brain,
        paths: Option<&[&str]>,
    ) -> Result<HashMap<String, (i64, i64)>> {
        if self.is_encrypted(brain) {
            return Ok(HashMap::new());
        }
        let mut reads = match paths {
            Some(paths) => self.store.reads_of(&brain.id, paths)?,
            None => self.store.reads(&brain.id)?,
        };
        let pending = self.reads.pending.lock().unwrap_or_else(|p| p.into_inner());
        let mut add = |path: &str, (at, count): (i64, i64)| {
            let entry = reads.entry(path.to_string()).or_insert((0, 0));
            entry.0 = entry.0.max(at);
            entry.1 += count;
        };
        match paths {
            Some(paths) => {
                for path in paths {
                    if let Some(noted) = pending.get(&(brain.id.clone(), path.to_string())) {
                        add(path, *noted);
                    }
                }
            }
            None => {
                for ((brain_id, path), noted) in pending.iter().filter(|((id, _), _)| *id == brain.id) {
                    let _ = brain_id;
                    add(path, *noted);
                }
            }
        }
        drop(pending);
        Ok(reads)
    }

    /// Follows a note that moved, or forgets one that was deleted.
    pub(crate) fn reads_moved(&self, brain: &Brain, from: &str, to: Option<&str>) {
        if self.is_encrypted(brain) {
            return;
        }
        {
            let mut pending = self.reads.pending.lock().unwrap_or_else(|p| p.into_inner());
            let noted = pending.remove(&(brain.id.clone(), from.to_string()));
            if let (Some(noted), Some(to)) = (noted, to) {
                pending.insert((brain.id.clone(), to.to_string()), noted);
            }
        }
        if let Err(e) = self.store.move_reads(&brain.id, from, to) {
            tracing::warn!("cannot follow the reads of a note of {}: {e}", brain.slug);
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.flush_reads();
    }
}
