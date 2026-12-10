//! Archived passages: lines of a note between two marker lines.
//!
//! Rules, chosen so that nothing a person or a merge can do to the markers
//! ever hides text by accident:
//!
//! - a marker is a whole line (indentation aside); the same text inside a
//!   fenced code block or in the front matter is not a marker;
//! - a start marker pairs with the next unpaired end marker, like brackets,
//!   so passages nest; the outermost pair is the archived passage;
//! - a marker without its pair is ignored: the lines around it are
//!   ordinary, visible lines.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

/// Line that opens an archived passage.
pub const START_MARKER: &str = "<!-- memex:archived -->";
/// Line that closes an archived passage.
pub const END_MARKER: &str = "<!-- /memex:archived -->";

/// One archived passage of a note: an outermost pair of markers and the
/// lines between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Index of the line holding the start marker, from 0.
    pub start_line: usize,
    /// Index of the line holding the end marker.
    pub end_line: usize,
    /// Bytes of the passage with its two marker lines and their line ends.
    pub outer: Range<usize>,
    /// Bytes of the lines between the markers.
    pub inner: Range<usize>,
}

/// Why lines cannot be archived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    /// No line with text in the range.
    Empty,
    /// The range lies in the front matter.
    FrontMatter,
    /// The lines are inside an archived passage already.
    AlreadyArchived,
    /// Markers already in the range would pair with the new ones.
    Unbalanced,
}

#[derive(Clone, Copy)]
struct Line {
    start: usize,
    /// End of the text of the line, before its terminator.
    end: usize,
    /// Start of the next line (`end` plus the terminator).
    next: usize,
}

fn lines(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < text.len() {
        let (end, next) = match text[pos..].find('\n') {
            Some(i) => (pos + i, pos + i + 1),
            None => (text.len(), text.len()),
        };
        let end = if text[pos..end].ends_with('\r') { end - 1 } else { end };
        out.push(Line { start: pos, end, next });
        pos = next;
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Start,
    End,
}

fn marker(line: &str) -> Option<Marker> {
    let inner = line.trim().strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    match inner {
        "memex:archived" => Some(Marker::Start),
        "/memex:archived" => Some(Marker::End),
        // Room for attributes after the name, should a later version
        // write some.
        _ if inner.starts_with("memex:archived ") => Some(Marker::Start),
        _ => None,
    }
}

/// The fence a line opens: its character and length.
fn fence_open(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let c = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.chars().take_while(|x| *x == c).count();
    // A backtick fence cannot have backticks in its info string.
    (len >= 3 && !(c == '`' && trimmed[len..].contains('`'))).then_some((c, len))
}

fn fence_closes(line: &str, (c, len): (char, usize)) -> bool {
    let trimmed = line.trim();
    trimmed.chars().all(|x| x == c) && trimmed.chars().count() >= len
}

/// What the lines of a note are, as far as archiving is concerned.
struct Scan {
    lines: Vec<Line>,
    /// Index of the first line after the front matter.
    body_line: usize,
    /// Every pair of markers, `(start line, end line)`.
    pairs: Vec<(usize, usize)>,
    /// Fenced code blocks, `(first line, last line)`; one left open runs
    /// to the end.
    fences: Vec<(usize, usize)>,
}

fn scan(text: &str) -> Scan {
    let lines = lines(text);
    let body = crate::body_start(text);
    let body_line = lines.iter().position(|l| l.start >= body).unwrap_or(lines.len());
    let mut pairs = Vec::new();
    let mut fences = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut fence: Option<((char, usize), usize)> = None;
    for (i, line) in lines.iter().enumerate().skip(body_line) {
        let content = &text[line.start..line.end];
        if let Some((kind, from)) = fence {
            if fence_closes(content, kind) {
                fences.push((from, i));
                fence = None;
            }
            continue;
        }
        if let Some(kind) = fence_open(content) {
            fence = Some((kind, i));
            continue;
        }
        match marker(content) {
            Some(Marker::Start) => open.push(i),
            Some(Marker::End) => {
                if let Some(start) = open.pop() {
                    pairs.push((start, i));
                }
            }
            None => {}
        }
    }
    if let Some((_, from)) = fence {
        fences.push((from, lines.len().saturating_sub(1)));
    }
    pairs.sort_unstable();
    Scan { lines, body_line, pairs, fences }
}

impl Scan {
    /// The pairs that are not inside another pair.
    fn outermost(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for &(start, end) in &self.pairs {
            if out.last().is_none_or(|&(_, last_end)| start > last_end) {
                out.push((start, end));
            }
        }
        out
    }

    fn passage(&self, (start, end): (usize, usize)) -> Passage {
        Passage {
            start_line: start,
            end_line: end,
            outer: self.lines[start].start..self.lines[end].next,
            inner: self.lines[start].next..self.lines[end].start,
        }
    }
}

/// The archived passages of `text`, in order.
pub fn passages(text: &str) -> Vec<Passage> {
    // Cheap way out for nearly every note.
    if !text.contains("memex:archived") {
        return Vec::new();
    }
    let scan = scan(text);
    scan.outermost().into_iter().map(|pair| scan.passage(pair)).collect()
}

/// `text` without its archived passages (markers included). A note
/// without any is returned as it is.
pub fn visible(text: &str) -> Cow<'_, str> {
    let found = passages(text);
    if found.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for passage in &found {
        out.push_str(&text[pos..passage.outer.start]);
        pos = passage.outer.end;
    }
    out.push_str(&text[pos..]);
    Cow::Owned(out)
}

/// Index of the line holding byte `offset`, from 0.
pub fn line_of(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    text.as_bytes()[..offset].iter().filter(|b| **b == b'\n').count()
}

fn newline(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// Archives the lines `first..=last` (indexes from 0) of `text`: returns
/// the note with a marker line before and after them.
///
/// The range is adjusted so that what it produces is well formed: blank
/// lines at its ends are left out, a code block or an archived passage it
/// cuts through is taken whole, and lines of the front matter are left
/// out. Every line of the note is kept.
pub fn archive_lines(text: &str, first: usize, last: usize) -> Result<String, RangeError> {
    let scan = scan(text);
    let count = scan.lines.len();
    if count == 0 || first > last {
        return Err(RangeError::Empty);
    }
    let mut last = last.min(count - 1);
    if last < scan.body_line {
        return Err(RangeError::FrontMatter);
    }
    let mut first = first.max(scan.body_line);
    let blank = |i: usize| text[scan.lines[i].start..scan.lines[i].end].trim().is_empty();
    while first <= last && blank(first) {
        first += 1;
    }
    while last > first && blank(last) {
        last -= 1;
    }
    if first > last {
        return Err(RangeError::Empty);
    }
    let outermost = scan.outermost();
    loop {
        let before = (first, last);
        for &(a, b) in &outermost {
            if a <= first && last <= b {
                return Err(RangeError::AlreadyArchived);
            }
            if first <= b && a <= last {
                (first, last) = (first.min(a), last.max(b));
            }
        }
        for &(a, b) in &scan.fences {
            if first <= b && a <= last {
                (first, last) = (first.min(a), last.max(b));
            }
        }
        if (first, last) == before {
            break;
        }
    }
    let nl = newline(text);
    let (from, to) = (scan.lines[first], scan.lines[last]);
    let indent: String = text[from.start..from.end].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let mut out = String::with_capacity(text.len() + 2 * (START_MARKER.len() + indent.len() + 4));
    out.push_str(&text[..from.start]);
    out.push_str(&indent);
    out.push_str(START_MARKER);
    out.push_str(nl);
    out.push_str(&text[from.start..to.end]);
    out.push_str(nl);
    out.push_str(&indent);
    out.push_str(END_MARKER);
    out.push_str(&text[to.end..]);
    // Stray markers among the lines could pair with the new ones and leave
    // something else than these lines archived.
    let made = passages(&out).into_iter().any(|p| p.start_line == first && p.end_line == last + 2);
    if made {
        Ok(out)
    } else {
        Err(RangeError::Unbalanced)
    }
}

/// [`archive_lines`] for the lines that hold the bytes of `range`.
pub fn archive_bytes(text: &str, range: Range<usize>) -> Result<String, RangeError> {
    let first = line_of(text, range.start);
    let last = line_of(text, range.end.max(range.start + 1) - 1).max(first);
    archive_lines(text, first, last)
}

/// `text` without the marker lines at `start` and `end`.
fn without_markers(text: &str, lines: &[Line], start: usize, end: usize) -> String {
    let (open, close) = (lines[start], lines[end]);
    // An end marker on the last line, without a line end of its own, was
    // given the one before it when it was written.
    let close_from =
        if close.next == close.end && close.start > open.next { lines[end - 1].end } else { close.start };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..open.start]);
    out.push_str(&text[open.next..close_from]);
    out.push_str(&text[close.next..]);
    out
}

/// Restores the archived passage holding byte `offset`: returns the note
/// without the two markers of that passage, or `None` when `offset` is in
/// no archived passage. A passage archived inside it stays archived.
pub fn restore_at(text: &str, offset: usize) -> Option<String> {
    let scan = scan(text);
    let line = line_of(text, offset);
    let (start, end) = scan.outermost().into_iter().find(|&(a, b)| a <= line && line <= b)?;
    Some(without_markers(text, &scan.lines, start, end))
}

/// Restores every archived passage, nested ones included.
///
/// One pass over the note, whatever the number of passages: every marker
/// line that has its pair is left out, and nothing else changes.
pub fn restore_all(text: &str) -> String {
    let scan = scan(text);
    if scan.pairs.is_empty() {
        return text.to_string();
    }
    let mut is_marker = vec![false; scan.lines.len()];
    for &(start, end) in &scan.pairs {
        is_marker[start] = true;
        is_marker[end] = true;
    }
    let mut out = String::with_capacity(text.len());
    // Line end of the last line kept, when the text ends with it.
    let mut last_line_end = 0;
    for (line, _) in scan.lines.iter().zip(&is_marker).filter(|(_, marker)| !**marker) {
        out.push_str(&text[line.start..line.next]);
        last_line_end = line.next - line.end;
    }
    // An end marker on the last line, without a line end of its own, was
    // given the one before it when it was written (see `without_markers`).
    let last = scan.lines.len() - 1;
    let closes_the_text = scan.lines[last].next == scan.lines[last].end;
    if let Some(&(start, _)) = scan.pairs.iter().find(|&&(_, end)| end == last && closes_the_text) {
        if is_marker[start + 1..last].iter().any(|marker| !marker) {
            out.truncate(out.len() - last_line_end);
        }
    }
    out
}

/// How many archived passages of `old` are not in `new`: their lines,
/// whole and in order. A rewrite of a note made from its visible text
/// alone would drop them.
///
/// The time taken is bounded by the size of the two notes. Looking for
/// every passage at every line that starts like it can cost far more in a
/// note written for that purpose (thousands of passages opening with the
/// same line); the search then stops, and the passages it did not get to
/// count as missing, which is the answer that loses nothing.
pub fn missing_passages(old: &str, new: &str) -> usize {
    let found = passages(old);
    if found.is_empty() {
        return 0;
    }
    let new_lines: Vec<&str> = new.lines().map(str::trim_end).collect();
    // Where each line of `new` is, by its text without indentation: a
    // passage is only looked for where its first line stands.
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, line) in new_lines.iter().enumerate() {
        places.entry(line.trim_start()).or_default().push(at);
    }
    // Lines compared before giving up: a few times the two notes.
    let mut budget = 1_000_000 + 16 * (new_lines.len() + old.len() / 8);
    found
        .iter()
        .filter(|p| {
            let wanted: Vec<&str> = old[p.inner.clone()].trim().lines().map(str::trim_end).collect();
            let first = wanted.first().copied().unwrap_or("");
            let rest = wanted.get(1..).unwrap_or_default();
            let Some(candidates) = places.get(first) else { return true };
            for &at in candidates {
                if budget == 0 {
                    return true;
                }
                budget -= 1;
                let Some(there) = new_lines.get(at + 1..at + 1 + rest.len()) else { continue };
                let same = there.iter().zip(rest).take_while(|(a, b)| a == b).count();
                budget = budget.saturating_sub(same);
                if same == rest.len() {
                    return false;
                }
            }
            true
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const S: &str = START_MARKER;
    const E: &str = END_MARKER;

    /// Restoring as it was written first: one pair of markers removed per
    /// pass over the note. The reference for what the one-pass version
    /// must return.
    fn restore_all_pair_by_pair(text: &str) -> String {
        let mut text = text.to_string();
        loop {
            let scan = scan(&text);
            let Some(&(start, end)) = scan.pairs.last() else { return text };
            text = without_markers(&text, &scan.lines, start, end);
        }
    }

    #[test]
    fn restoring_in_one_pass_gives_what_pair_by_pair_gave() {
        let words = ["a", "", S, E, "```", "  <!-- memex:archived -->"];
        // Every sequence of six lines drawn from the above, with each way
        // of ending lines and the text.
        for n in 0..words.len().pow(6) {
            let mut k = n;
            let mut lines = Vec::new();
            for _ in 0..6 {
                lines.push(words[k % words.len()]);
                k /= words.len();
            }
            for (nl, closed) in [("\n", true), ("\n", false), ("\r\n", true), ("\r\n", false)] {
                let mut note = lines.join(nl);
                if closed {
                    note.push_str(nl);
                }
                assert_eq!(restore_all(&note), restore_all_pair_by_pair(&note), "{note:?}");
                let fronted = format!("---{nl}archived: true{nl}---{nl}{note}");
                assert_eq!(restore_all(&fronted), restore_all_pair_by_pair(&fronted), "{fronted:?}");
            }
        }
    }

    fn within(limit: Duration, what: &str, work: impl FnOnce()) {
        let started = Instant::now();
        work();
        assert!(started.elapsed() < limit, "{what}: took {:?}", started.elapsed());
    }

    #[test]
    fn many_passages_are_handled_in_one_pass() {
        // 40 000 passages, about 2 MB. Pair by pair, restoring them reads
        // the note 40 000 times.
        let flat = format!("{S}\nx\n{E}\n").repeat(40_000);
        assert!(flat.len() > 1_900_000);
        within(Duration::from_secs(5), "restoring flat passages", || {
            assert_eq!(restore_all(&flat), "x\n".repeat(40_000));
        });
        let nested = format!("{}x\n{}", format!("{S}\n").repeat(40_000), format!("{E}\n").repeat(40_000));
        within(Duration::from_secs(5), "restoring nested passages", || {
            assert_eq!(restore_all(&nested), "x\n");
        });
        within(Duration::from_secs(5), "the other readings", || {
            assert_eq!(passages(&flat).len(), 40_000);
            assert_eq!(passages(&nested).len(), 1);
            assert_eq!(visible(&flat), "");
            assert!(restore_at(&nested, 0).is_some());
            assert!(archive_lines(&flat, 1, 1).is_err());
            assert_eq!(archive_lines(&nested, 0, 3), Err(RangeError::AlreadyArchived));
        });
    }

    #[test]
    fn looking_for_dropped_passages_is_bounded() {
        // Every passage is found where it was.
        let flat: String = (0..40_000).map(|i| format!("{S}\nline {i}\n{E}\n")).collect();
        within(Duration::from_secs(5), "passages that are all there", || {
            assert_eq!(missing_passages(&flat, &flat), 0);
            assert_eq!(missing_passages(&flat, ""), 40_000);
        });
        // 20 000 passages that open with the same line, against a note
        // made of that line: every passage has a million places to be
        // looked for. The search gives up; what it did not get to counts
        // as missing, and none of these is there anyway.
        let same_start: String = (0..20_000).map(|i| format!("{S}\na\na\nend {i}\n{E}\n")).collect();
        let only_a = "a\n".repeat(1_000_000);
        within(Duration::from_secs(10), "passages with a million candidates each", || {
            assert_eq!(missing_passages(&same_start, &only_a), 20_000);
        });
        // A passage that is there is found whatever the rest costs.
        let kept = format!("{S}\nkept\nlines\n{E}\n{same_start}");
        within(Duration::from_secs(10), "a kept passage among costly ones", || {
            assert_eq!(missing_passages(&kept, &format!("kept\nlines\n{only_a}")), 20_000);
        });
    }
}
