//! Soft forgetting, as it is written in a note.
//!
//! Archiving demotes, it never deletes: the state lives in the Markdown
//! itself, so it follows the note through sync, export, backups and other
//! editors.
//!
//! - A whole note is archived by the front matter key `archived: true`, and
//!   replaced by another note with `superseded_by: "[[Other note]]"` (see
//!   [`NoteState`]). The opposite gesture is the key `pinned: true`: a note
//!   that must never be forgotten.
//! - A passage of a note is archived by two marker lines around it, both
//!   HTML comments, which Markdown renderers do not show:
//!
//!   ```text
//!   <!-- memex:archived -->
//!   lines that no longer matter
//!   <!-- /memex:archived -->
//!   ```
//!
//! Everything here is pure text handling without dependencies: the server
//! and the web UI (WebAssembly) share it. Nothing ever drops a line of the
//! note: operations add or remove marker lines and front matter keys only,
//! and markers that do not pair up are ignored, so a damaged note reads in
//! full.

mod front;
mod passages;

pub use front::{note_state, set_archived, set_pinned, set_superseded_by, wiki_target, NoteState};
pub use passages::{
    archive_bytes, archive_lines, line_of, missing_passages, passages, restore_all, restore_at, visible,
    Passage, RangeError, END_MARKER, START_MARKER,
};

/// Byte offset at which the body of `text` starts, after its front matter
/// (0 when it has none).
pub fn body_start(text: &str) -> usize {
    front::block(text).map_or(0, |block| block.body)
}

#[cfg(test)]
mod tests;
