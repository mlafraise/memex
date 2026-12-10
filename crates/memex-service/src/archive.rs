//! Soft forgetting: archiving notes and passages, and what follows from it.
//!
//! The state is in the Markdown of each note (see `memex_archive`), so an
//! archive action is an ordinary write: one entry in the history, a change
//! like any other for sync, nothing new on the disk of an encrypted brain.
//! What the server keeps beside it is derived and can be rebuilt: the
//! search index knows which documents are archived.
//!
//! Pinning is the opposite gesture, kept the same way (`pinned: true` in
//! the front matter): a pinned note is never proposed for sorting, and it
//! is neither archived, replaced nor deleted until someone unpins it
//! (see [`Service::delete`] for what sync does). Passages of
//! a pinned note can still be archived: the pin is about the note staying
//! in use, not about each of its lines staying current.

use crate::files::forbidden_or_missing;
use crate::Service;
use memex_archive::RangeError;
use memex_core::perm::Access;
use memex_core::{Action, Brain, Error, FileMeta, Level, NotePath, Principal, Result};
use memex_search::links::Resolver;
use memex_vault::FileOp;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// A note is proposed for sorting when it was neither modified nor read
/// for this many days, unless the caller says otherwise.
pub const TO_SORT_DAYS: i64 = 180;
/// Most notes listed for sorting in one answer.
pub const TO_SORT_MAX: usize = 1000;

/// Which lines of a note an action on a passage is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassageSelector {
    /// Lines `first..=last`, counted from 1.
    Lines { first: usize, last: usize },
    /// The section under a heading, sub-sections included (a title, or a
    /// path such as `Travel > Expenses`).
    Section(String),
    /// The lines holding this exact text, which must occur once.
    Text(String),
    /// Every archived passage of the note (to restore them).
    All,
}

/// A note proposed for sorting.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ToSortNote {
    pub path: String,
    pub size: i64,
    pub updated_at: i64,
    /// When the note was last read, if it was since reads are recorded.
    pub read_at: Option<i64>,
    /// How many times it was read since reads are recorded.
    pub reads: i64,
    /// Effective level of the caller: archiving needs `editor`.
    pub level: Level,
}

/// Answer of [`Service::to_sort`].
#[derive(Debug, Clone, Serialize)]
pub struct ToSort {
    /// Least recently used first.
    pub notes: Vec<ToSortNote>,
    /// How many notes qualify, of which `notes` may be a part.
    pub total: usize,
    pub older_than_days: i64,
    /// False for an encrypted brain, where reads are not recorded and only
    /// the last modification counts.
    pub reads_recorded: bool,
    pub now: i64,
}

/// Paths of the archived notes and of the pinned notes of each brain, kept
/// until the brain changes (the entry is trusted under the rule of the
/// link cache).
#[derive(Default)]
pub(crate) struct ArchivedCache {
    brains: Mutex<HashMap<String, ArchivedEntry>>,
}

/// Sequence number of the brain, generation of the link cache, the paths.
type ArchivedEntry = (i64, u64, Marked);

/// Archived paths, pinned paths.
type Marked = (Arc<HashSet<String>>, Arc<HashSet<String>>);

impl ArchivedCache {
    pub(crate) fn forget(&self, brain_id: &str) {
        self.brains.lock().unwrap_or_else(|p| p.into_inner()).remove(brain_id);
    }
}

fn not_a_note() -> Error {
    Error::invalid("error-not-a-note", "only Markdown notes can be archived")
}

fn pinned(path: &NotePath) -> Error {
    pinned_refusal(path.as_str(), "archived or replaced")
}

/// Refusal of what would forget the pinned note `path`.
pub(crate) fn pinned_refusal(path: &str, what: &str) -> Error {
    Error::conflict("error-pinned", format!("{path} is pinned: it cannot be {what} until it is unpinned"))
}

fn range_error(e: RangeError) -> Error {
    match e {
        RangeError::Empty => Error::invalid("error-archive-empty", "there is no text in these lines"),
        RangeError::FrontMatter => {
            Error::invalid("error-archive-front-matter", "the properties of a note cannot be archived")
        }
        RangeError::AlreadyArchived => {
            Error::conflict("error-already-archived", "these lines are archived already")
        }
        RangeError::Unbalanced => Error::invalid(
            "error-archive-markers",
            "these lines hold a stray archive marker: remove it, or select other lines",
        ),
    }
}

/// Byte range of the lines `sel` designates in `text`.
fn select(text: &str, sel: &PassageSelector) -> Result<std::ops::Range<usize>> {
    match sel {
        PassageSelector::Lines { first, last } => {
            if *first == 0 || last < first {
                return Err(Error::invalid("error-invalid", "lines are counted from 1, first to last"));
            }
            let starts: Vec<usize> =
                std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
            let start = *starts
                .get(first - 1)
                .filter(|s| **s < text.len())
                .ok_or_else(|| Error::invalid("error-archive-empty", "there is no text in these lines"))?;
            let end = starts.get(*last).copied().unwrap_or(text.len());
            Ok(start..end)
        }
        PassageSelector::Section(wanted) => {
            let outline = memex_embed::outline(text);
            let found = crate::retrieve::find_sections(&outline, wanted);
            match found.as_slice() {
                [one] => Ok(one.range.clone()),
                [] => Err(Error::invalid("error-no-section", "no heading of the note matches")),
                _ => Err(Error::invalid(
                    "error-ambiguous-match",
                    "several headings match: give the path of the heading (`Parent > Title`)",
                )),
            }
        }
        PassageSelector::Text(wanted) => {
            if wanted.trim().is_empty() {
                return Err(Error::invalid("error-invalid", "the text must not be empty"));
            }
            let mut found = text.match_indices(wanted.as_str());
            match (found.next(), found.next()) {
                (Some((at, _)), None) => Ok(at..at + wanted.len()),
                (None, _) => Err(Error::invalid("error-no-match", "the text was not found in the note")),
                _ => Err(Error::invalid(
                    "error-ambiguous-match",
                    "the text occurs several times: add context to make it unique",
                )),
            }
        }
        PassageSelector::All => Ok(0..text.len()),
    }
}

/// The text of a file that search works on by default: for a note, its
/// content without archived passages. Vectors are computed on it, so byte
/// ranges of passages found by meaning are counted in it.
pub(crate) fn searchable_text<'a>(path: &str, text: std::borrow::Cow<'a, str>) -> std::borrow::Cow<'a, str> {
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".md") || lower.ends_with(".markdown")) {
        return text;
    }
    match memex_archive::visible(&text) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(visible) => std::borrow::Cow::Owned(visible),
    }
}

/// The folder a search is asked to stay in, as paths are stored: slashes
/// around it are dropped, and a path that could not be one of a brain is
/// refused. Empty for the whole brain.
pub(crate) fn search_folder(folder: &str) -> Result<NotePath> {
    NotePath::parse(folder.trim())
}

/// True when the file at `path` is in `folder` or below it. Whole segments
/// are compared, case included, as everywhere paths are: `a/b` holds
/// `a/b/c.md` and neither `a/bc/x.md` nor `A/b/c.md`. The empty folder is
/// the whole brain.
pub(crate) fn in_folder(folder: &str, path: &str) -> bool {
    folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
}

impl Service {
    /// The filter of a search: notes of `folder` (see [`in_folder`]) the
    /// caller can read and, unless archived ones are asked for, that are
    /// not archived.
    pub(crate) fn searchable<'a>(
        &self,
        brain: &Brain,
        access: &'a Access,
        include_archived: bool,
        folder: &'a str,
    ) -> Result<impl Fn(&str) -> bool + 'a> {
        let archived = if include_archived { None } else { Some(self.archived_notes(brain)?) };
        Ok(move |path: &str| {
            in_folder(folder, path)
                && access.can_read(path)
                && archived.as_ref().is_none_or(|set| !set.contains(path))
        })
    }

    /// Paths of the notes of `brain` that are archived or replaced by
    /// another note, as the search index knows them.
    pub(crate) fn archived_notes(&self, brain: &Brain) -> Result<Arc<HashSet<String>>> {
        Ok(self.marked_notes(brain)?.0)
    }

    /// Paths of the pinned notes of `brain`, as the search index knows them.
    pub(crate) fn pinned_notes(&self, brain: &Brain) -> Result<Arc<HashSet<String>>> {
        Ok(self.marked_notes(brain)?.1)
    }

    fn marked_notes(&self, brain: &Brain) -> Result<Marked> {
        let generation = self.links.generation();
        if let Some((seq, built_at, sets)) =
            self.archived.brains.lock().unwrap_or_else(|p| p.into_inner()).get(&brain.id)
        {
            if *seq == brain.seq && *built_at == generation {
                return Ok(sets.clone());
            }
        }
        let index = self.index(brain)?;
        let sets: Marked = (
            Arc::new(index.archived_paths()?.into_iter().collect()),
            Arc::new(index.pinned_paths()?.into_iter().collect()),
        );
        self.archived
            .brains
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(brain.id.clone(), (brain.seq, generation, sets.clone()));
        Ok(sets)
    }

    /// Rewrites notes through `change`, as one entry of the history.
    ///
    /// Every path must be a Markdown note the caller may write, or nothing
    /// is done. `change` returns the new text of a note, or `None` to leave
    /// it as it is; when no note changes, nothing is recorded. Returns the
    /// metadata of each note after the call, in the order of `paths`.
    fn rewrite_notes(
        &self,
        p: &Principal,
        brain_id: &str,
        paths: &[String],
        message: &str,
        change: impl Fn(&Brain, &Access, &NotePath, &str) -> Result<Option<String>>,
    ) -> Result<Vec<FileMeta>> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        // Held from the first look at the notes to the end of the change.
        let lock = self.write_lock(&brain.id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut parsed = Vec::with_capacity(paths.len());
        for path in paths {
            let path = NotePath::parse(path)?;
            if !access.can(&path, Action::Write) {
                return Err(forbidden_or_missing(&access, &path));
            }
            if !parsed.contains(&path) {
                parsed.push(path);
            }
        }
        let vault = self.vault(&brain)?;
        let mut ops = Vec::new();
        for path in &parsed {
            if self.store.get_file(&brain.id, path.as_str())?.is_none() {
                return Err(Error::not_found("file"));
            }
            if !path.is_markdown() {
                return Err(not_a_note());
            }
            let text = String::from_utf8(vault.read(path)?).map_err(|_| not_a_note())?;
            if let Some(new) = change(&brain, &access, path, &text)?.filter(|new| *new != text) {
                ops.push(FileOp::Put { path: path.clone(), bytes: new.into_bytes() });
            }
        }
        let message = match parsed.as_slice() {
            [one] => format!("{message} {one}"),
            many => format!("{message} {} notes", many.len()),
        };
        self.commit(p, &brain, ops, &message)?;
        parsed
            .iter()
            .map(|path| {
                self.store
                    .get_file(&brain.id, path.as_str())?
                    .ok_or_else(|| Error::internal("file vanished after write"))
            })
            .collect()
    }

    /// Archives notes, or restores them: sets `archived: true` in their
    /// front matter, or removes it together with `superseded_by`. An archived note stays where it is, readable
    /// and editable; search and the graph leave it out unless asked.
    ///
    /// One call is one entry of the history, however many notes it names;
    /// a note already in the wanted state is left untouched. Needs the
    /// right to write each note. A pinned note is not archived: the call
    /// is refused as a whole.
    pub fn set_archived(
        &self,
        p: &Principal,
        brain_id: &str,
        paths: &[String],
        archived: bool,
    ) -> Result<Vec<FileMeta>> {
        let message = if archived { "Archive" } else { "Restore" };
        self.rewrite_notes(p, brain_id, paths, message, |_, _, path, text| {
            let state = memex_archive::note_state(text);
            if archived {
                if state.pinned {
                    return Err(pinned(path));
                }
                return Ok((!state.archived).then(|| memex_archive::set_archived(text, true)));
            }
            // Restoring is one action whatever shelved the note.
            let restored = memex_archive::set_archived(text, false);
            Ok(Some(memex_archive::set_superseded_by(&restored, None)))
        })
    }

    /// Pins notes, or unpins them: sets `pinned: true` in their front
    /// matter, or removes it. A pinned note is never proposed for sorting,
    /// and is neither archived nor replaced until it is unpinned; its
    /// passages can still be archived.
    ///
    /// Like [`Service::set_archived`], one call is one entry of the
    /// history and needs the right to write each note. An archived or
    /// replaced note is not pinned: it is restored first, by its own action.
    pub fn set_pinned(
        &self,
        p: &Principal,
        brain_id: &str,
        paths: &[String],
        pinned: bool,
    ) -> Result<Vec<FileMeta>> {
        let message = if pinned { "Pin" } else { "Unpin" };
        self.rewrite_notes(p, brain_id, paths, message, |_, _, path, text| {
            let state = memex_archive::note_state(text);
            if pinned && state.shelved() {
                return Err(Error::conflict(
                    "error-pin-archived",
                    format!("{path} is archived: restore it before pinning it"),
                ));
            }
            Ok((state.pinned != pinned).then(|| memex_archive::set_pinned(text, pinned)))
        })
    }

    /// Marks a note as replaced by another note of the same brain
    /// (`superseded_by` in its front matter), or with `None` removes the
    /// mark. A replaced note is treated as archived by search and the
    /// graph, and whoever reads it is told what replaces it.
    ///
    /// `by` must be a note the caller can read, other than the note itself.
    pub fn set_superseded_by(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        by: Option<&str>,
    ) -> Result<FileMeta> {
        let by = by.map(NotePath::parse).transpose()?;
        let message = if by.is_some() { "Supersede" } else { "Reinstate" };
        let metas =
            self.rewrite_notes(p, brain_id, &[path.to_string()], message, |brain, access, path, text| {
                let Some(by) = &by else {
                    return Ok(Some(memex_archive::set_superseded_by(text, None)));
                };
                if memex_archive::note_state(text).pinned {
                    return Err(pinned(path));
                }
                // A note the caller cannot read answers like one that is not there.
                let exists =
                    access.can(by, Action::Read) && self.store.get_file(&brain.id, by.as_str())?.is_some();
                if !exists {
                    return Err(Error::not_found("file"));
                }
                if by == path || !by.is_markdown() {
                    return Err(Error::invalid(
                        "error-supersede-target",
                        "a note is replaced by another Markdown note of the same brain",
                    ));
                }
                Ok(Some(memex_archive::set_superseded_by(text, Some(by.as_str()))))
            })?;
        metas.into_iter().next().ok_or_else(|| Error::internal("no note was rewritten"))
    }

    /// The note that replaces `path` according to its text, when the caller
    /// can read it. A target the caller cannot read, like one that does
    /// not exist, gives `None`.
    pub fn superseding_note(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        text: &str,
    ) -> Result<Option<String>> {
        let Some(target) = memex_archive::note_state(text).superseded_by else { return Ok(None) };
        let (brain, access) = self.open_brain(p, brain_id)?;
        // Resolved among what the caller can read, like any link (see
        // `Service::readable_links`).
        let mut files = self.store.list_files(&brain.id)?;
        files.retain(|f| access.can_read(&f.path));
        let resolver = Resolver::new(files.iter().map(|f| f.path.as_str()));
        Ok(resolver.resolve(path, &target).filter(|found| found != path))
    }

    /// Archives a passage of a note: the lines `sel` designates are put
    /// between two marker lines and from then on left out of search and of
    /// what an AI client reads, unless asked for. They stay in the note.
    ///
    /// The lines are widened to whole blocks (see
    /// [`memex_archive::archive_lines`]). With `if_match`, nothing is done
    /// unless the note still has that hash.
    pub fn archive_passage(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        sel: &PassageSelector,
        if_match: Option<&str>,
    ) -> Result<FileMeta> {
        if *sel == PassageSelector::All {
            return Err(Error::invalid("error-invalid", "say which lines to archive"));
        }
        self.rewrite_passages(p, brain_id, path, "Archive a passage of", if_match, |text| {
            let range = select(text, sel)?;
            let trimmed = text[range.clone()].trim_end().len();
            memex_archive::archive_bytes(text, range.start..range.start + trimmed).map_err(range_error)
        })
    }

    /// Restores the archived passage `sel` lies in, or all of them with
    /// [`PassageSelector::All`]: removes its two marker lines.
    pub fn restore_passage(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        sel: &PassageSelector,
        if_match: Option<&str>,
    ) -> Result<FileMeta> {
        self.rewrite_passages(p, brain_id, path, "Restore a passage of", if_match, |text| {
            if *sel == PassageSelector::All {
                return Ok(memex_archive::restore_all(text));
            }
            let range = select(text, sel)?;
            // The first line with text: a selection may start on the blank
            // line before the passage.
            let lead = text[range.clone()].len() - text[range.clone()].trim_start().len();
            memex_archive::restore_at(text, range.start + lead).ok_or_else(|| {
                Error::invalid("error-not-archived", "these lines are not in an archived passage")
            })
        })
    }

    fn rewrite_passages(
        &self,
        p: &Principal,
        brain_id: &str,
        path: &str,
        message: &str,
        if_match: Option<&str>,
        change: impl Fn(&str) -> Result<String>,
    ) -> Result<FileMeta> {
        let metas = self.rewrite_notes(p, brain_id, &[path.to_string()], message, |_, _, _, text| {
            if if_match.is_some_and(|expected| expected != memex_core::content_hash(text.as_bytes())) {
                return Err(Error::conflict(
                    "error-conflict",
                    "the file was changed by someone else in the meantime",
                ));
            }
            change(text).map(Some)
        })?;
        metas.into_iter().next().ok_or_else(|| Error::internal("no note was rewritten"))
    }

    /// Notes that were neither modified nor read for `older_than_days`
    /// (default [`TO_SORT_DAYS`]), least recently used first: candidates
    /// for archiving, which stays the caller's decision. Archived notes are
    /// not listed, and neither are pinned notes, whatever their age.
    pub fn to_sort(
        &self,
        p: &Principal,
        brain_id: &str,
        older_than_days: Option<i64>,
        limit: usize,
        now: i64,
    ) -> Result<ToSort> {
        let (brain, access) = self.open_brain(p, brain_id)?;
        let days = older_than_days.unwrap_or(TO_SORT_DAYS).clamp(1, 36_500);
        let before = now - days * 86_400;
        let (archived, pinned) = self.marked_notes(&brain)?;
        let reads = self.reads_of(&brain, None)?;
        let mut notes: Vec<(i64, ToSortNote)> = self
            .store
            .list_files(&brain.id)?
            .into_iter()
            .filter(|f| f.path.to_ascii_lowercase().ends_with(".md"))
            .filter(|f| access.can_read(&f.path) && !archived.contains(&f.path) && !pinned.contains(&f.path))
            .filter_map(|f| {
                let read = reads.get(&f.path).copied();
                let used = f.updated_at.max(read.map_or(0, |(at, _)| at));
                (used <= before).then(|| {
                    let note = ToSortNote {
                        level: access.level(&f.path),
                        path: f.path,
                        size: f.size,
                        updated_at: f.updated_at,
                        read_at: read.map(|(at, _)| at),
                        reads: read.map_or(0, |(_, count)| count),
                    };
                    (used, note)
                })
            })
            .collect();
        notes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path)));
        let total = notes.len();
        notes.truncate(limit.clamp(1, TO_SORT_MAX));
        Ok(ToSort {
            notes: notes.into_iter().map(|(_, note)| note).collect(),
            total,
            older_than_days: days,
            reads_recorded: !self.is_encrypted(&brain),
            now,
        })
    }
}
