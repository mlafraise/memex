//! The front matter keys of a note: `archived`, `superseded_by` and `pinned`.
//!
//! This is not a YAML parser. It reads and rewrites top-level `key: value`
//! lines of the block between the leading `---` and the next `---` (or
//! `...`), and leaves every other line of the note byte for byte as it was.

const ARCHIVED: &str = "archived";
const SUPERSEDED_BY: &str = "superseded_by";
const PINNED: &str = "pinned";

/// What the front matter of a note says about its place in the brain.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoteState {
    /// `archived: true`.
    pub archived: bool,
    /// Link target of `superseded_by`, as written (`Folder/Note`, without
    /// brackets, alias or heading): the note that replaces this one.
    pub superseded_by: Option<String>,
    /// `pinned: true`: the note must never be forgotten. It is not proposed
    /// for sorting and cannot be archived or replaced until unpinned.
    pub pinned: bool,
}

impl NoteState {
    /// True when the note is left out of search and of the graph unless
    /// they are asked for archived notes: archived, or replaced.
    pub fn shelved(&self) -> bool {
        self.archived || self.superseded_by.is_some()
    }
}

/// Where the front matter of a note is.
pub(crate) struct Block {
    /// Bytes of the lines between the two delimiters.
    pub yaml: std::ops::Range<usize>,
    /// First byte after the closing delimiter line.
    pub body: usize,
}

/// `(line without its terminator, start of the next line)`.
fn line_at(text: &str, pos: usize) -> (&str, usize) {
    match text[pos..].find('\n') {
        Some(i) => (text[pos..pos + i].trim_end_matches('\r'), pos + i + 1),
        None => (&text[pos..], text.len()),
    }
}

pub(crate) fn block(text: &str) -> Option<Block> {
    let (first, start) = line_at(text, 0);
    if first != "---" || start == 0 || !text[..start].ends_with('\n') {
        return None;
    }
    let mut pos = start;
    while pos < text.len() {
        let (line, next) = line_at(text, pos);
        if line == "---" || line == "..." {
            return Some(Block { yaml: start..pos, body: next });
        }
        pos = next;
    }
    None
}

/// Byte range of the top-level line defining `key` in the front matter
/// (terminator included) and its raw value.
fn find<'a>(text: &'a str, block: &Block, key: &str) -> Option<(std::ops::Range<usize>, &'a str)> {
    let mut pos = block.yaml.start;
    while pos < block.yaml.end {
        let (line, next) = line_at(text, pos);
        if let Some(value) = line.strip_prefix(key).and_then(|rest| rest.trim_start().strip_prefix(':')) {
            return Some((pos..next.min(block.yaml.end), value.trim()));
        }
        pos = next;
    }
    None
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::with_capacity(v.len());
        let mut chars = v[1..v.len() - 1].chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                c => out.push(c),
            }
        }
        out
    } else if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        v[1..v.len() - 1].replace("''", "'")
    } else {
        v.to_string()
    }
}

/// The note a link value designates: `[[Folder/Note|label]]`,
/// `[[Note#Heading]]` or a bare path give `Folder/Note`, `Note`, the path.
/// `None` when nothing is left.
pub fn wiki_target(value: &str) -> Option<String> {
    let v = unquote(value);
    let v = v.trim();
    let inner = v.strip_prefix("[[").and_then(|rest| rest.strip_suffix("]]")).unwrap_or(v);
    let target = inner.split('|').next().unwrap_or_default().split('#').next().unwrap_or_default().trim();
    (!target.is_empty()).then(|| target.to_string())
}

/// Reads the state of a note from its front matter.
pub fn note_state(text: &str) -> NoteState {
    let Some(block) = block(text) else { return NoteState::default() };
    let flag = |key| {
        find(text, &block, key).is_some_and(|(_, value)| {
            matches!(unquote(value).to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1")
        })
    };
    let superseded_by = find(text, &block, SUPERSEDED_BY).and_then(|(_, value)| wiki_target(value));
    NoteState { archived: flag(ARCHIVED), superseded_by, pinned: flag(PINNED) }
}

fn newline(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// Sets (`Some`) or removes (`None`) a top-level key. A front matter block
/// is created when the note has none, and removed when the key was its
/// last line, so that setting then removing a key gives the note back
/// byte for byte.
fn set_key(text: &str, key: &str, value: Option<&str>) -> String {
    let nl = newline(text);
    let Some(block) = block(text) else {
        return match value {
            Some(value) => format!("---{nl}{key}: {value}{nl}---{nl}{text}"),
            None => text.to_string(),
        };
    };
    let existing = find(text, &block, key).map(|(range, _)| range);
    match (existing, value) {
        (Some(range), Some(value)) => {
            format!("{}{key}: {value}{nl}{}", &text[..range.start], &text[range.end..])
        }
        (None, Some(value)) => {
            format!("{}{key}: {value}{nl}{}", &text[..block.yaml.end], &text[block.yaml.end..])
        }
        (Some(range), None) => {
            let rest_is_blank = text[block.yaml.start..range.start].trim().is_empty()
                && text[range.end..block.yaml.end].trim().is_empty();
            if rest_is_blank {
                text[block.body..].to_string()
            } else {
                format!("{}{}", &text[..range.start], &text[range.end..])
            }
        }
        (None, None) => text.to_string(),
    }
}

/// `text` with `archived: true` set or removed.
pub fn set_archived(text: &str, archived: bool) -> String {
    set_key(text, ARCHIVED, archived.then_some("true"))
}

/// `text` with `pinned: true` set or removed.
pub fn set_pinned(text: &str, pinned: bool) -> String {
    set_key(text, PINNED, pinned.then_some("true"))
}

/// `text` with `superseded_by` pointing at `target` (a path of the brain,
/// written as a wiki link so that other editors show a link too), or
/// without the key.
pub fn set_superseded_by(text: &str, target: Option<&str>) -> String {
    let value = target.map(|target| {
        let target = target.strip_suffix(".md").unwrap_or(target);
        format!("\"[[{}]]\"", target.replace('\\', "\\\\").replace('"', "\\\""))
    });
    set_key(text, SUPERSEDED_BY, value.as_deref())
}
