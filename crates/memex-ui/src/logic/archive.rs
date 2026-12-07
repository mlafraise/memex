//! Soft forgetting in the UI: what the editor and the reading view do with
//! archived passages. The rules themselves are in `memex_archive`, shared
//! with the server.

use memex_archive::{note_state, passages, RangeError};

/// What [`toggle_lines`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toggled {
    Archived(String),
    Restored(String),
}

impl Toggled {
    pub fn into_text(self) -> String {
        match self {
            Toggled::Archived(text) | Toggled::Restored(text) => text,
        }
    }
}

/// Archives the lines `first..=last` (from 0) of a note, or restores the
/// archived passage the first of them is in. The error is the key of the
/// message to show.
pub fn toggle_lines(text: &str, first: usize, last: usize) -> Result<Toggled, &'static str> {
    let inside = passages(text).into_iter().find(|p| p.start_line <= first && first <= p.end_line);
    if let Some(passage) = inside {
        return memex_archive::restore_at(text, passage.outer.start)
            .map(Toggled::Restored)
            .ok_or("error-not-archived");
    }
    memex_archive::archive_lines(text, first, last.max(first)).map(Toggled::Archived).map_err(|e| match e {
        RangeError::Empty => "error-archive-empty",
        RangeError::FrontMatter => "error-archive-front-matter",
        RangeError::AlreadyArchived => "error-already-archived",
        RangeError::Unbalanced => "error-archive-markers",
    })
}

/// The lines (from 0) a selection of bytes `from..to` covers. A selection
/// that ends at the start of a line does not take that line.
pub fn lines_of_selection(text: &str, from: usize, to: usize) -> (usize, usize) {
    let (from, to) = (from.min(to), to.max(from));
    let first = memex_archive::line_of(text, from);
    let mut last = memex_archive::line_of(text, to);
    let at_line_start = to > from && (to == 0 || text.as_bytes().get(to - 1) == Some(&b'\n'));
    if at_line_start && last > first {
        last -= 1;
    }
    (first, last)
}

/// When `line` (from 0) is a heading, the last line of its section: the
/// lines up to the next heading of the same level or above. Headings in
/// code blocks do not count.
pub fn section_end(text: &str, line: usize) -> Option<usize> {
    fn level(line: &str) -> Option<usize> {
        let trimmed = line.trim_start();
        if line.len() - trimmed.len() > 3 {
            return None;
        }
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        let rest = &trimmed[hashes..];
        ((1..=6).contains(&hashes) && (rest.is_empty() || rest.starts_with([' ', '\t']))).then_some(hashes)
    }
    let mut fence: Option<(char, usize)> = None;
    let mut wanted = None;
    let mut last = 0;
    for (i, content) in text.lines().enumerate() {
        last = i;
        let trimmed = content.trim_start();
        let mark = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let run = mark.map_or(0, |m| trimmed.chars().take_while(|c| *c == m).count());
        match (fence, mark) {
            (Some((open, len)), Some(m)) if m == open && run >= len && trimmed[run..].trim().is_empty() => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            (None, Some(m)) if run >= 3 => {
                fence = Some((m, run));
                continue;
            }
            _ => {}
        }
        let Some(found) = level(content) else { continue };
        match wanted {
            None if i == line => wanted = Some(found),
            Some(of) if found <= of => return Some(i - 1),
            _ => {}
        }
        if i > line && wanted.is_none() {
            return None;
        }
    }
    wanted.map(|_| last)
}

/// [`toggle_lines`] for a selection in the editor: with the cursor on a
/// heading and nothing else selected, the whole section is meant.
pub fn toggle_selection(text: &str, first: usize, last: usize) -> Result<Toggled, &'static str> {
    let last = if first == last { section_end(text, first).unwrap_or(last) } else { last };
    toggle_lines(text, first, last)
}

/// Byte offset of the UTF-16 offset `units` in `text` (what a text field
/// counts its selection in).
pub fn byte_of_utf16(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        if seen >= units {
            return at;
        }
        seen += c.len_utf16();
    }
    text.len()
}

/// First and last line (from 0, markers included) of each archived
/// passage, flattened: what the editor shows muted.
pub fn archived_lines(text: &str) -> Vec<u32> {
    passages(text).iter().flat_map(|p| [p.start_line as u32, p.end_line as u32]).collect()
}

/// How a note says it is outdated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shelved {
    pub archived: bool,
    /// Target of `superseded_by`, as written (a wiki link target).
    pub superseded_by: Option<String>,
}

impl Shelved {
    pub fn of(text: &str) -> Shelved {
        let state = note_state(text);
        Shelved { archived: state.archived, superseded_by: state.superseded_by }
    }

    pub fn any(&self) -> bool {
        self.archived || self.superseded_by.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "# Plan\n\nNow.\n\nBefore.\nStill before.\n\nLater.\n";

    #[test]
    fn a_selection_is_archived_then_restored_to_the_same_text() {
        let Ok(Toggled::Archived(archived)) = toggle_lines(NOTE, 4, 5) else { panic!("not archived") };
        assert_eq!(
            archived,
            "# Plan\n\nNow.\n\n<!-- memex:archived -->\nBefore.\nStill before.\n<!-- /memex:archived -->\n\nLater.\n"
        );
        assert_eq!(archived_lines(&archived), [4, 7]);
        // Anywhere in the passage, markers included, the same action restores it.
        for line in 4..=7 {
            assert_eq!(
                toggle_lines(&archived, line, line),
                Ok(Toggled::Restored(NOTE.to_string())),
                "{line}"
            );
        }
        assert_eq!(archived_lines(NOTE), [] as [u32; 0]);
    }

    #[test]
    fn what_cannot_be_archived_says_why() {
        assert_eq!(toggle_lines(NOTE, 1, 1), Err("error-archive-empty"));
        let with_front = "---\ntags: [a]\n---\n# T\n";
        assert_eq!(toggle_lines(with_front, 0, 1), Err("error-archive-front-matter"));
        assert!(matches!(toggle_lines(with_front, 3, 3), Ok(Toggled::Archived(_))));
    }

    #[test]
    fn a_selection_covers_whole_lines() {
        // "Before.\n" starts at byte 14.
        let at = NOTE.find("Before.").unwrap();
        assert_eq!(lines_of_selection(NOTE, at, at), (4, 4));
        assert_eq!(lines_of_selection(NOTE, at + 2, at + 12), (4, 5));
        // Ending at the start of the next line does not take it.
        assert_eq!(lines_of_selection(NOTE, at, at + "Before.\n".len()), (4, 4));
        assert_eq!(lines_of_selection(NOTE, at + 12, at), (4, 5));
    }

    #[test]
    fn a_heading_stands_for_its_section() {
        let note = "# T\n\n## A\n\ntext\n\n### A1\n\n```\n## not a heading\n```\n\n## B\n\nend\n";
        assert_eq!(section_end(note, 2), Some(11));
        assert_eq!(section_end(note, 6), Some(11));
        assert_eq!(section_end(note, 12), Some(14));
        assert_eq!(section_end(note, 0), Some(14));
        assert_eq!(section_end(note, 4), None);
        assert_eq!(section_end(note, 9), None);
        let Ok(Toggled::Archived(archived)) = toggle_selection(note, 2, 2) else { panic!("not archived") };
        assert!(archived.contains("<!-- memex:archived -->\n## A\n"), "{archived}");
        assert!(archived.contains("```\n<!-- /memex:archived -->\n\n## B"), "{archived}");
        assert_eq!(toggle_selection(&archived, 3, 3), Ok(Toggled::Restored(note.to_string())));
    }

    #[test]
    fn selections_of_text_fields_are_counted_in_utf16() {
        let text = "é😀a\nb";
        assert_eq!(byte_of_utf16(text, 0), 0);
        assert_eq!(byte_of_utf16(text, 1), 2);
        assert_eq!(byte_of_utf16(text, 3), 6);
        assert_eq!(byte_of_utf16(text, 99), text.len());
    }

    #[test]
    fn the_front_matter_says_when_a_note_is_outdated() {
        assert!(!Shelved::of(NOTE).any());
        let archived = memex_archive::set_archived(NOTE, true);
        assert_eq!(Shelved::of(&archived), Shelved { archived: true, superseded_by: None });
        let replaced = memex_archive::set_superseded_by(NOTE, Some("Plans/New plan.md"));
        assert_eq!(Shelved::of(&replaced).superseded_by.as_deref(), Some("Plans/New plan"));
    }
}
