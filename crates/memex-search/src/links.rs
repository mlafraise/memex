//! Pure Markdown helpers: titles, links, tags, front matter and Obsidian-style
//! link resolution. Nothing in this module touches the search index.

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Document structure helpers
// ---------------------------------------------------------------------------

/// Splits a note into its YAML front matter (without the `---` fences) and
/// the remaining body. A front matter block only exists when the very first
/// line is `---` and a closing `---` (or `...`) line follows.
pub(crate) fn split_front_matter(markdown: &str) -> (Option<&str>, &str) {
    let text = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let Some(first_end) = text.find('\n') else {
        return (None, text);
    };
    if text[..first_end].trim_end() != "---" {
        return (None, text);
    }
    let start = first_end + 1;
    let mut pos = start;
    while pos <= text.len() {
        let line_end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        let line = text[pos..line_end].trim_end();
        if line == "---" || line == "..." {
            let body_start = (line_end + 1).min(text.len());
            return (Some(&text[start..pos]), &text[body_start..]);
        }
        if line_end >= text.len() {
            break;
        }
        pos = line_end + 1;
    }
    (None, text)
}

/// Returns the lines of `body` that are outside fenced code blocks
/// (``` or ~~~). The fence lines themselves are dropped as well.
fn prose_lines(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in body.lines() {
        let trimmed = line.trim_start();
        match fence {
            Some((ch, len)) => {
                let run = trimmed.chars().take_while(|&c| c == ch).count();
                if run >= len && trimmed[run..].trim().is_empty() {
                    fence = None;
                }
            }
            None => {
                let opener = ['`', '~'].into_iter().find_map(|ch| {
                    let run = trimmed.chars().take_while(|&c| c == ch).count();
                    // A backtick fence cannot have backticks in its info string.
                    (run >= 3 && !(ch == '`' && trimmed[run..].contains('`'))).then_some((ch, run))
                });
                match opener {
                    Some(f) => fence = Some(f),
                    None => out.push(line),
                }
            }
        }
    }
    out
}

/// Replaces inline code spans (backtick runs of matching length) with spaces.
///
/// One pass finds the runs of backticks, a second one pairs each run with
/// the next run of the same length: the time taken grows with the length
/// of the line, not with the number of runs that never close.
fn blank_inline_code(line: &str) -> String {
    if !line.contains('`') {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    // Every run of backticks: `(start, length)`.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
        runs.push((i, run));
        i += run;
    }
    // For each run, the next run of exactly the same length, if any.
    const NONE: usize = usize::MAX;
    let mut closing = vec![NONE; runs.len()];
    let mut next_of_length: HashMap<usize, usize> = HashMap::new();
    for (index, &(_, run)) in runs.iter().enumerate().rev() {
        if let Some(later) = next_of_length.insert(run, index) {
            closing[index] = later;
        }
    }
    let mut out = String::with_capacity(line.len());
    let mut copied = 0;
    let mut index = 0;
    while index < runs.len() {
        match closing[index] {
            NONE => index += 1,
            close => {
                let (start, (close_start, close_len)) = (runs[index].0, runs[close]);
                out.push_str(&line[copied..start]);
                out.push(' ');
                copied = close_start + close_len;
                index = close + 1;
            }
        }
    }
    out.push_str(&line[copied..]);
    out
}

// ---------------------------------------------------------------------------
// Title
// ---------------------------------------------------------------------------

/// Human title: the first level-1 heading (`# Title`) outside front matter/code,
/// else the file name without extension.
pub fn title_of(path: &str, markdown: &str) -> String {
    let (_, body) = split_front_matter(markdown);
    for line in prose_lines(body) {
        let t = line.trim();
        let Some(rest) = t.strip_prefix('#') else {
            continue;
        };
        if !rest.starts_with([' ', '\t']) {
            continue;
        }
        let title = rest.trim().trim_end_matches('#').trim_end();
        if !title.is_empty() {
            return title.to_string();
        }
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Links
// ---------------------------------------------------------------------------

/// A link occurrence in a line: byte span and cleaned target (None = ignored).
struct LinkSpan {
    start: usize,
    end: usize,
    target: Option<String>,
}

fn wiki_target(inner: &str) -> Option<String> {
    let mut t = inner;
    if let Some(i) = t.find('|') {
        t = t[..i].strip_suffix('\\').unwrap_or(&t[..i]);
    }
    if let Some(i) = t.find('#') {
        t = &t[..i];
    }
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn has_scheme(dest: &str) -> bool {
    let Some(colon) = dest.find(':') else {
        return false;
    };
    let scheme = &dest[..colon];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    // `Re: notes.md` is a file name, not a URL.
    valid && !dest[colon + 1..].starts_with(char::is_whitespace)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn markdown_target(dest: &str) -> Option<String> {
    let dest = dest.trim();
    if dest.is_empty() || dest.starts_with('#') || dest.starts_with("//") || has_scheme(dest) {
        return None;
    }
    let dest = dest.find('#').map_or(dest, |i| &dest[..i]);
    let decoded = percent_decode(dest);
    let decoded = decoded.trim();
    (!decoded.is_empty()).then(|| decoded.to_string())
}

/// Remembers where a pattern next occurs in a line.
///
/// Link parsing asks "where is the next `]]` (or `)`, or `>`) from here?"
/// at many positions of the same line. Searching the rest of the line each
/// time makes a line of openers that never close cost the square of its
/// length. Here each stretch of the line is searched once: the stretch
/// known to hold no occurrence is kept, and extended rather than read again.
struct Next<'a> {
    line: &'a [u8],
    pattern: &'static [u8],
    /// No occurrence starts in `clear_from..clear_to`.
    clear_from: usize,
    clear_to: usize,
    /// True when an occurrence starts at `clear_to`; otherwise `clear_to`
    /// is the end of the line.
    found: bool,
    searched: bool,
}

fn find_bytes(haystack: &[u8], pattern: &[u8]) -> Option<usize> {
    haystack.windows(pattern.len()).position(|window| window == pattern)
}

impl<'a> Next<'a> {
    fn new(line: &'a str, pattern: &'static str) -> Self {
        Next {
            line: line.as_bytes(),
            pattern: pattern.as_bytes(),
            clear_from: 0,
            clear_to: 0,
            found: false,
            searched: false,
        }
    }

    /// Byte offset of the first occurrence starting at or after `from`.
    fn at_or_after(&mut self, from: usize) -> Option<usize> {
        if from > self.line.len() {
            return None;
        }
        if self.searched && from <= self.clear_to {
            if from < self.clear_from {
                // Only the stretch before what is known needs a look. An
                // occurrence may begin there and end past it.
                let end = (self.clear_from + self.pattern.len() - 1).min(self.line.len());
                if let Some(at) = find_bytes(&self.line[from..end], self.pattern) {
                    return Some(from + at);
                }
                self.clear_from = from;
            }
            return self.found.then_some(self.clear_to);
        }
        let at = find_bytes(&self.line[from..], self.pattern).map(|at| from + at);
        self.searched = true;
        self.clear_from = from;
        self.clear_to = at.unwrap_or(self.line.len());
        self.found = at.is_some();
        at
    }
}

/// Deepest nesting of parentheses read in a link destination. Beyond it the
/// text is not a link (CommonMark parsers set the same kind of bound), and
/// the bound is what keeps a line of `](` from being read once per `](`.
const MAX_PAREN_DEPTH: usize = 32;

/// Where the characters that end a destination next occur.
struct Closers<'a> {
    paren: Next<'a>,
    angle: Next<'a>,
}

/// Parses a Markdown link destination starting right after `](`.
/// Returns the raw destination and the byte offset just past the closing `)`.
fn parse_destination<'a>(line: &'a str, start: usize, closers: &mut Closers) -> Option<(&'a str, usize)> {
    let rest = &line[start..];
    let lead = rest.len() - rest.trim_start().len();
    let s = &rest[lead..];
    let base = start + lead;
    if s.starts_with('<') {
        let close = closers.angle.at_or_after(base + 1)?;
        let paren = closers.paren.at_or_after(close + 1)?;
        return Some((&line[base + 1..close], paren + 1));
    }
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' if depth == MAX_PAREN_DEPTH => return None,
            '(' => depth += 1,
            ')' if depth == 0 => return Some((&s[..i], base + i + 1)),
            ')' => depth -= 1,
            c if c.is_whitespace() => {
                // Optional link title follows: `(dest "title")`.
                let paren = closers.paren.at_or_after(base + i)?;
                return Some((&s[..i], paren + 1));
            }
            _ => {}
        }
    }
    None
}

/// Finds wiki links and Markdown links in one line (inline code already blanked).
///
/// One pass: the time taken grows with the length of the line, whatever it
/// holds (see [`Next`] and [`MAX_PAREN_DEPTH`]).
fn find_links(line: &str) -> Vec<LinkSpan> {
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let mut seen_open = false;
    let mut wiki_close = Next::new(line, "]]");
    let mut closers = Closers { paren: Next::new(line, ")"), angle: Next::new(line, ">") };
    // For the `]]` at `.0`: the last `[[` before it that starts at or after
    // `.1`, where the search for it began.
    let mut last_open: Option<(usize, usize, Option<usize>)> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                seen_open = true;
                if bytes.get(i + 1) == Some(&b'[') {
                    if let Some(close) = wiki_close.at_or_after(i + 2) {
                        // A link holds no other opener: `[[a [[b]]` links to b.
                        let nested = match last_open {
                            Some((at, from, nested)) if at == close && from <= i + 2 => nested,
                            _ => {
                                let nested =
                                    find_last_bytes(&bytes[i + 2..close], b"[[").map(|at| i + 2 + at);
                                last_open = Some((close, i + 2, nested));
                                nested
                            }
                        };
                        if nested.is_none_or(|at| at < i + 2) {
                            let end = close + 2;
                            spans.push(LinkSpan { start: i, end, target: wiki_target(&line[i + 2..close]) });
                            i = end;
                            continue;
                        }
                    }
                }
            }
            b']' if seen_open && bytes.get(i + 1) == Some(&b'(') => {
                if let Some((dest, end)) = parse_destination(line, i + 2, &mut closers) {
                    spans.push(LinkSpan { start: i + 1, end, target: markdown_target(dest) });
                    i = end;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    spans
}

fn find_last_bytes(haystack: &[u8], pattern: &[u8]) -> Option<usize> {
    haystack.windows(pattern.len()).rposition(|window| window == pattern)
}

/// Raw link targets of a note, deduplicated, in order of appearance.
///
/// - Wiki links `[[Target]]`, `[[Target|alias]]`, `[[Target#heading]]`,
///   `[[folder/Target]]` and embeds `![[Target]]` yield `Target` /
///   `folder/Target` (alias and `#heading` / `#^block` removed, trimmed).
/// - Markdown links to local files `[text](path/to/note.md)`,
///   `[t](<path with spaces.md>)` yield the URL-decoded path without its
///   `#fragment`.
///
/// Ignored: external URLs (anything with a scheme such as `http:`, `mailto:`,
/// `obsidian:`), pure-anchor links (`#x`), anything inside fenced code blocks
/// or inline code spans, and empty targets.
///
/// Bounded, because callers run this while they hold the lock of a brain
/// and store one row per target: only the first [`LINKS_MAX_BYTES`] of the
/// note are read (the same part of a note that full-text search indexes),
/// and at most [`LINKS_MAX_TARGETS`] targets are returned. A note beyond
/// either bound is stored, versioned and synced whole like any other; its
/// links past the bound are simply not in the graph.
pub fn extract_links(markdown: &str) -> Vec<String> {
    let (_, body) = split_front_matter(first_lines(markdown, LINKS_MAX_BYTES));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in prose_lines(body) {
        if !line.contains('[') {
            continue;
        }
        let line = blank_inline_code(line);
        for span in find_links(&line) {
            if let Some(target) = span.target {
                if seen.insert(target.clone()) {
                    out.push(target);
                    if out.len() == LINKS_MAX_TARGETS {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// How much of a note [`extract_links`] reads, in bytes.
pub const LINKS_MAX_BYTES: usize = crate::MAX_BODY_BYTES;

/// How many link targets [`extract_links`] returns for one note.
pub const LINKS_MAX_TARGETS: usize = 10_000;

/// The start of `text`, at most `max_bytes` long, cut after a whole line
/// when there is one (so that no link is cut in two).
fn first_lines(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    match text[..end].rfind('\n') {
        Some(line_end) => &text[..=line_end],
        None => &text[..end],
    }
}

// ---------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

/// Obsidian tags (`#web`, `#projet/site-v2`) as written, without the `#`,
/// deduplicated (case-insensitively, the first spelling wins) in order of
/// appearance. Tags from YAML front matter (`tags: [a, b]` and the
/// `tags:\n  - a` list form) come first.
///
/// Not tags: headings (`# Title`), tokens without any letter (`#123`), anything in
/// code, URL fragments and link anchors.
pub fn extract_tags(markdown: &str) -> Vec<String> {
    let (fm, body) = split_front_matter(markdown);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |tag: &str| {
        let tag = tag.trim().trim_start_matches('#').trim_end_matches('/');
        if !tag.is_empty() && seen.insert(tag.to_lowercase()) {
            out.push(tag.to_string());
        }
    };

    if let Some(fm) = fm {
        for (key, value) in parse_front_matter(fm) {
            if !key.eq_ignore_ascii_case("tags") && !key.eq_ignore_ascii_case("tag") {
                continue;
            }
            match value {
                FmValue::List(items) => items.iter().for_each(|t| push(t)),
                FmValue::Scalar(s) => s.split(|c: char| c == ',' || c.is_whitespace()).for_each(&mut push),
            }
        }
    }

    for line in prose_lines(body) {
        if !line.contains('#') {
            continue;
        }
        let blanked = blank_inline_code(line);
        // Mask links so `[[Note#heading]]` and `(page.md#frag)` never count.
        // Built in one go: replacing in place moves the rest of the line
        // once per link.
        let mut line = String::with_capacity(blanked.len());
        let mut copied = 0;
        for span in find_links(&blanked) {
            line.push_str(&blanked[copied..span.start]);
            line.push(' ');
            copied = span.end;
        }
        line.push_str(&blanked[copied..]);
        let mut prev: Option<char> = None;
        let mut iter = line.char_indices().peekable();
        while let Some((i, c)) = iter.next() {
            if c == '#' && prev.is_none_or(char::is_whitespace) {
                let start = i + 1;
                let mut end = start;
                while let Some(&(j, n)) = iter.peek() {
                    if !is_tag_char(n) {
                        break;
                    }
                    end = j + n.len_utf8();
                    prev = Some(n);
                    iter.next();
                }
                let tag = &line[start..end];
                if tag.chars().any(char::is_alphabetic) {
                    push(tag);
                }
                if end > start {
                    continue;
                }
            }
            prev = Some(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Front matter
// ---------------------------------------------------------------------------

enum FmValue {
    Scalar(String),
    List(Vec<String>),
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Splits the inside of a flow sequence (`a, "b, c", d`) on top-level commas.
fn split_flow(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in inner.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                current.push(c);
            }
            None if c == ',' => items.push(std::mem::take(&mut current)),
            None => current.push(c),
        }
    }
    items.push(current);
    items.iter().map(|s| unquote(s).to_string()).filter(|s| !s.is_empty()).collect()
}

fn parse_front_matter(fm: &str) -> Vec<(String, FmValue)> {
    let lines: Vec<&str> = fm.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let is_continuation =
        |l: &str| l.trim().is_empty() || l.starts_with([' ', '\t']) || l == "-" || l.starts_with("- ");
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if line.trim().is_empty() || line.starts_with(['#', ' ', '\t', '-']) {
            continue;
        }
        // A mapping key ends at the first ':' followed by whitespace or EOL.
        let split = line.char_indices().find_map(|(idx, c)| {
            let rest = &line[idx + c.len_utf8()..];
            (c == ':' && (rest.is_empty() || rest.starts_with([' ', '\t']))).then_some(idx)
        });
        let Some(idx) = split else {
            continue;
        };
        let key = unquote(&line[..idx]).to_string();
        let value = line[idx + 1..].trim();
        if key.is_empty() {
            continue;
        }
        let is_block_scalar = matches!(value, "|" | ">" | "|-" | ">-" | "|+" | ">+");
        if value.is_empty() || is_block_scalar {
            let mut items = Vec::new();
            while i < lines.len() && is_continuation(lines[i]) {
                let t = lines[i].trim();
                i += 1;
                if t.is_empty() {
                    continue;
                }
                let item = if is_block_scalar {
                    t
                } else if t == "-" {
                    ""
                } else {
                    unquote(t.strip_prefix("- ").unwrap_or(t))
                };
                if !item.is_empty() {
                    items.push(item.to_string());
                }
            }
            let parsed = if is_block_scalar {
                FmValue::Scalar(items.join(" "))
            } else if items.is_empty() {
                FmValue::Scalar(String::new())
            } else {
                FmValue::List(items)
            };
            out.push((key, parsed));
        } else if value.len() >= 2 && value.starts_with('[') && value.ends_with(']') {
            out.push((key, FmValue::List(split_flow(&value[1..value.len() - 1]))));
        } else {
            out.push((key, FmValue::Scalar(unquote(value).to_string())));
        }
    }
    out
}

/// Parses simple YAML front matter into ordered (key, value) pairs for display
/// (scalars as-is with surrounding quotes stripped; lists joined with `", "`).
/// Returns an empty vec when the note has no front matter.
///
/// Handles `key: value`, `key: [a, b]`, and `key:` followed by `  - item`
/// lines; this is intentionally not a full YAML parser.
pub fn front_matter(markdown: &str) -> Vec<(String, String)> {
    let (Some(fm), _) = split_front_matter(markdown) else {
        return Vec::new();
    };
    parse_front_matter(fm)
        .into_iter()
        .map(|(key, value)| match value {
            FmValue::Scalar(s) => (key, s),
            FmValue::List(items) => (key, items.join(", ")),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Resolver
// ---------------------------------------------------------------------------

/// Resolves raw link targets to actual file paths, Obsidian-style.
#[derive(Debug, Clone, Default)]
pub struct Resolver {
    /// Lowercased path -> original path.
    by_path: HashMap<String, String>,
    /// Lowercased file name -> (lowercased path, original path).
    by_name: HashMap<String, Vec<(String, String)>>,
}

/// Joins `rel` onto `base`, resolving `.` and `..`. None when the result
/// escapes the brain root or is empty.
fn normalize(base: &str, rel: &str) -> Option<String> {
    let mut segments: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            s => segments.push(s),
        }
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

impl Resolver {
    /// Builds a resolver. `paths` = every file path of the brain
    /// (e.g. `"Clients/Boulangerie Martin/brief.md"`, `"img/logo.png"`).
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a str>) -> Resolver {
        let mut by_path: HashMap<String, String> = HashMap::new();
        for path in paths {
            let path = path.trim_matches('/');
            if path.is_empty() {
                continue;
            }
            by_path
                .entry(path.to_lowercase())
                .and_modify(|existing| {
                    if path < existing.as_str() {
                        *existing = path.to_string();
                    }
                })
                .or_insert_with(|| path.to_string());
        }
        let mut by_name: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (lower, original) in &by_path {
            let name = lower.rsplit('/').next().unwrap_or(lower);
            by_name.entry(name.to_string()).or_default().push((lower.clone(), original.clone()));
        }
        Resolver { by_path, by_name }
    }

    /// Resolves `target` (as returned by [`extract_links`]) found in the note
    /// at path `from`.
    ///
    /// Resolution order (case-insensitive, `.md` optional for notes):
    /// 1. target relative to the source note's folder (also handles `./` and `../`),
    /// 2. target as a path from the brain root,
    /// 3. target as a path suffix / bare file name anywhere in the brain — if
    ///    several match, the shortest path wins, ties broken alphabetically.
    ///
    /// A target starting with `/` is only looked up from the brain root.
    /// Returns `None` when nothing matches (an unresolved link).
    pub fn resolve(&self, from: &str, target: &str) -> Option<String> {
        let target = target.trim();
        let absolute = target.starts_with('/');
        if !absolute {
            let dir = from.rsplit_once('/').map_or("", |(dir, _)| dir);
            if let Some(hit) = normalize(dir, target).and_then(|p| self.exact(&p)) {
                return Some(hit);
            }
        }
        let rooted = normalize("", target)?;
        if let Some(hit) = self.exact(&rooted) {
            return Some(hit);
        }
        if absolute {
            return None;
        }
        self.suffix(&rooted)
    }

    fn exact(&self, path: &str) -> Option<String> {
        let lower = path.to_lowercase();
        self.by_path.get(&lower).or_else(|| self.by_path.get(&format!("{lower}.md"))).cloned()
    }

    fn suffix(&self, path: &str) -> Option<String> {
        let lower = path.to_lowercase();
        for candidate in [lower.clone(), format!("{lower}.md")] {
            let name = candidate.rsplit('/').next().unwrap_or(&candidate);
            let Some(entries) = self.by_name.get(name) else {
                continue;
            };
            let tail = format!("/{candidate}");
            let best = entries
                .iter()
                .filter(|(l, _)| *l == candidate || l.ends_with(&tail))
                .map(|(_, original)| original)
                .min_by_key(|original| (original.chars().count(), original.as_str()));
            if let Some(best) = best {
                return Some(best.clone());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(md: &str) -> Vec<String> {
        extract_links(md)
    }

    // --- title_of ---------------------------------------------------------

    #[test]
    fn title_from_first_h1() {
        assert_eq!(title_of("a/b.md", "intro\n\n# Mon Titre\n\n# Autre"), "Mon Titre");
        assert_eq!(title_of("a/b.md", "# Closed heading ##\n"), "Closed heading");
        assert_eq!(title_of("a/b.md", "  # Indented\r\ntext"), "Indented");
    }

    #[test]
    fn title_falls_back_to_file_name() {
        assert_eq!(title_of("Clients/Boulangerie Martin/brief.md", "no heading"), "brief");
        assert_eq!(title_of("notes/v1.2 plan.md", ""), "v1.2 plan");
        assert_eq!(title_of("README", "## only h2\n#tag"), "README");
        assert_eq!(title_of(".hidden", ""), ".hidden");
        assert_eq!(title_of("é/Résumé.md", "#\n"), "Résumé");
    }

    #[test]
    fn title_ignores_front_matter_and_code() {
        let md =
            "---\ntitle: x\n# comment: yes\n---\n```sh\n# not a title\n```\n~~~\n# neither\n~~~\n# Real\n";
        assert_eq!(title_of("n.md", md), "Real");
        assert_eq!(title_of("n.md", "```\n# only in code\n```\n"), "n");
    }

    #[test]
    fn title_keeps_inline_markup() {
        assert_eq!(title_of("n.md", "# Using `foo` & bar"), "Using `foo` & bar");
    }

    // --- extract_links ----------------------------------------------------

    #[test]
    fn wiki_links_basic_forms() {
        let md = "See [[Target]], [[Other|alias]], [[Deep#heading]], [[folder/Note]] and ![[Embed.png]].";
        assert_eq!(links(md), ["Target", "Other", "Deep", "folder/Note", "Embed.png"]);
    }

    #[test]
    fn wiki_links_trim_blocks_and_combined() {
        let md = "[[ Spaced ]] [[Note#^block-id]] [[Note2#h|alias]] [[T\\|in table]] [[Élève à l'école]]";
        assert_eq!(links(md), ["Spaced", "Note", "Note2", "T", "Élève à l'école"]);
    }

    #[test]
    fn wiki_links_empty_and_same_note_anchors_ignored() {
        assert!(links("[[]] [[ ]] [[#heading]] [[|alias]] [[unclosed").is_empty());
    }

    #[test]
    fn links_are_deduplicated_in_order() {
        let md = "[[B]] [[A]] [[B|again]]\n[x](A.md) [[A]] [y](A.md)";
        assert_eq!(links(md), ["B", "A", "A.md"]);
    }

    #[test]
    fn markdown_links_local_files() {
        let md = "[text](path/to/note.md) and [t](<path with spaces.md>) and \
                  [e](Mon%20Dossier/%C3%A9l%C3%A8ve.md#section) ![img](img/logo.png \"Logo\")";
        assert_eq!(
            links(md),
            ["path/to/note.md", "path with spaces.md", "Mon Dossier/élève.md", "img/logo.png"]
        );
    }

    #[test]
    fn markdown_links_with_parentheses_and_relative() {
        let md = "[a](notes/plan (v2).md) [b](../up.md) [c](./here.md)";
        assert_eq!(links(md), ["notes/plan", "../up.md", "./here.md"]);
        assert_eq!(links("[a](notes/plan_(v2).md)"), ["notes/plan_(v2).md"]);
        assert_eq!(links("[a](<notes/plan (v2).md>)"), ["notes/plan (v2).md"]);
    }

    #[test]
    fn external_and_anchor_links_ignored() {
        let md = "[a](https://example.com/x.md) [b](http://x) [c](mailto:a@b.c) \
                  [d](obsidian://open?vault=x) [e](#anchor) [f]() [g](//cdn.example.com/x) \
                  <https://auto.link> [h](<>) [i](ftp://x/y)";
        assert!(links(md).is_empty(), "{:?}", links(md));
    }

    #[test]
    fn colon_followed_by_space_is_not_a_scheme() {
        assert_eq!(links("[x](<Re: meeting.md>)"), ["Re: meeting.md"]);
    }

    #[test]
    fn links_in_code_are_ignored() {
        let md = "\
[[Before]]
```md
[[InFence]] [x](fenced.md)
```
~~~
[[InTilde]]
~~~
````
```
[[Nested]]
```
````
Inline `[[InCode]]` and ``[y](code.md) ` still`` but [[After]].
    ```
    [[IndentedFence]]
    ```
";
        assert_eq!(links(md), ["Before", "After"]);
    }

    #[test]
    fn unclosed_backtick_does_not_hide_links() {
        assert_eq!(links("a ` b [[Visible]]"), ["Visible"]);
    }

    #[test]
    fn links_in_front_matter_are_ignored() {
        assert_eq!(links("---\nrelated: \"[[FM]]\"\n---\n[[Body]]"), ["Body"]);
    }

    #[test]
    fn wiki_link_inside_markdown_link_text_and_brackets() {
        assert_eq!(links("- [ ] task [[Todo]] (not a link)"), ["Todo"]);
        assert_eq!(links("[label [[Inner]]](outer.md)"), ["Inner", "outer.md"]);
        assert!(links("just ](nolink.md) text").is_empty());
    }

    #[test]
    fn percent_decoding_is_robust() {
        assert_eq!(links("[a](100%.md) [b](a%2.md) [c](%zz.md)"), ["100%.md", "a%2.md", "%zz.md"]);
        assert_eq!(links("[a](a%20b%2Fc.md)"), ["a b/c.md"]);
    }

    // --- extract_tags -----------------------------------------------------

    #[test]
    fn inline_tags() {
        let md = "Texte #web et #projet/site-v2, puis #Élève_1 #web encore.\n#debut de ligne";
        assert_eq!(extract_tags(md), ["web", "projet/site-v2", "Élève_1", "debut"]);
    }

    #[test]
    fn tags_exclusions() {
        let md = "\
# Heading
## Sub #real
#123 #2024/01 issue#42 a#b
https://example.com/page#fragment [x](note.md#frag) [[Note#heading]] [[Other #nope]]
`#code` ``#code2``
```
#fenced
```
#1a #/ # #-
";
        assert_eq!(extract_tags(md), ["real", "1a"]);
    }

    #[test]
    fn tags_case_preserved_and_deduplicated() {
        assert_eq!(extract_tags("#Web #web #WEB #other"), ["Web", "other"]);
    }

    #[test]
    fn tags_from_front_matter_flow_list() {
        let md = "---\ntags: [client, \"projet/site\", '#web']\n---\nBody #inline #client";
        assert_eq!(extract_tags(md), ["client", "projet/site", "web", "inline"]);
    }

    #[test]
    fn tags_from_front_matter_block_list_and_scalar() {
        let md = "---\ntitle: x\ntags:\n  - a\n  - \"b c\"\n- d\nother: y\n---\n";
        assert_eq!(extract_tags(md), ["a", "b c", "d"]);
        assert_eq!(extract_tags("---\ntags: one, two three\n---\n"), ["one", "two", "three"]);
        assert_eq!(extract_tags("---\nTag: solo\n---\n"), ["solo"]);
        assert!(extract_tags("---\ntags:\n---\n").is_empty());
    }

    #[test]
    fn front_matter_comment_is_not_a_tag() {
        assert!(extract_tags("---\n#comment\nkey: v #x\n---\ntext").is_empty());
    }

    // --- front_matter -----------------------------------------------------

    fn fm(md: &str) -> Vec<(String, String)> {
        front_matter(md)
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn front_matter_absent() {
        assert!(fm("# Title\n---\nnot: fm\n---\n").is_empty());
        assert!(fm("").is_empty());
        assert!(fm("---").is_empty());
        assert!(fm("---\nunclosed: yes\n").is_empty());
        assert!(fm("--- \n---\n").is_empty());
    }

    #[test]
    fn front_matter_scalars_and_quotes() {
        let md = "---\ntitle: \"Mon brief\"\nclient: 'Boulangerie Martin'\nurl: https://example.com/a:b\ncount: 3\nempty:\n# comment\n\ndate: 2026-01-02\n---\nbody";
        assert_eq!(
            fm(md),
            pairs(&[
                ("title", "Mon brief"),
                ("client", "Boulangerie Martin"),
                ("url", "https://example.com/a:b"),
                ("count", "3"),
                ("empty", ""),
                ("date", "2026-01-02"),
            ])
        );
    }

    #[test]
    fn front_matter_lists() {
        let md =
            "---\ntags: [a, \"b, c\", d]\naliases:\n  - Un\n  - 'Deux'\nflat:\n- x\n- y\nnone: []\n---\n";
        assert_eq!(
            fm(md),
            pairs(&[("tags", "a, b, c, d"), ("aliases", "Un, Deux"), ("flat", "x, y"), ("none", "")])
        );
    }

    #[test]
    fn front_matter_block_scalar_crlf_bom_and_dots() {
        let md = "\u{feff}---\r\ndesc: >\r\n  line one\r\n  line two\r\nk: v\r\n...\r\nbody";
        assert_eq!(fm(md), pairs(&[("desc", "line one line two"), ("k", "v")]));
    }

    #[test]
    fn front_matter_is_stripped_from_body() {
        assert_eq!(split_front_matter("---\na: b\n---\nbody\n").1, "body\n");
        assert_eq!(split_front_matter("---\na: b\n---").1, "");
        assert_eq!(split_front_matter("no fm\n---\n").1, "no fm\n---\n");
    }

    // --- Resolver ---------------------------------------------------------

    fn resolver() -> Resolver {
        Resolver::new([
            "index.md",
            "Clients/Boulangerie Martin/brief.md",
            "Clients/Boulangerie Martin/notes.md",
            "Clients/Garage Dupont/brief.md",
            "Clients/notes.md",
            "Projets/Site v2/Élève.md",
            "Projets/notes.md",
            "img/logo.png",
            "Clients/Boulangerie Martin/img/logo.png",
            "Zeta/todo.md",
            "Alfa/todo.md",
        ])
    }

    #[test]
    fn resolve_relative_to_source_folder_first() {
        let r = resolver();
        let from = "Clients/Boulangerie Martin/brief.md";
        assert_eq!(r.resolve(from, "notes").as_deref(), Some("Clients/Boulangerie Martin/notes.md"));
        assert_eq!(r.resolve(from, "notes.md").as_deref(), Some("Clients/Boulangerie Martin/notes.md"));
        assert_eq!(r.resolve(from, "./notes").as_deref(), Some("Clients/Boulangerie Martin/notes.md"));
        assert_eq!(
            r.resolve(from, "img/logo.png").as_deref(),
            Some("Clients/Boulangerie Martin/img/logo.png")
        );
    }

    #[test]
    fn resolve_parent_segments() {
        let r = resolver();
        let from = "Clients/Boulangerie Martin/brief.md";
        assert_eq!(r.resolve(from, "../notes").as_deref(), Some("Clients/notes.md"));
        assert_eq!(
            r.resolve(from, "../Garage Dupont/brief.md").as_deref(),
            Some("Clients/Garage Dupont/brief.md")
        );
        assert_eq!(r.resolve(from, "../../index").as_deref(), Some("index.md"));
        assert_eq!(r.resolve(from, "../../../index"), None);
        assert_eq!(r.resolve("index.md", "../index"), None);
    }

    #[test]
    fn resolve_from_root_second() {
        let r = resolver();
        assert_eq!(r.resolve("Projets/notes.md", "img/logo.png").as_deref(), Some("img/logo.png"));
        assert_eq!(r.resolve("Projets/notes.md", "Clients/notes").as_deref(), Some("Clients/notes.md"));
        assert_eq!(r.resolve("Projets/notes.md", "/index.md").as_deref(), Some("index.md"));
        // Leading slash: only from the root, never relative or by suffix.
        assert_eq!(r.resolve("Clients/Boulangerie Martin/brief.md", "/notes"), None);
    }

    #[test]
    fn resolve_by_name_and_suffix_anywhere() {
        let r = resolver();
        assert_eq!(r.resolve("index.md", "Élève").as_deref(), Some("Projets/Site v2/Élève.md"));
        assert_eq!(r.resolve("index.md", "Site v2/Élève").as_deref(), Some("Projets/Site v2/Élève.md"));
        assert_eq!(
            r.resolve("index.md", "Garage Dupont/brief").as_deref(),
            Some("Clients/Garage Dupont/brief.md")
        );
        // Suffix must match on a segment boundary.
        assert_eq!(r.resolve("index.md", "v2/Élève"), None);
        assert_eq!(r.resolve("index.md", "rief"), None);
    }

    #[test]
    fn resolve_ambiguity_prefers_shortest_then_alphabetical() {
        let r = resolver();
        assert_eq!(r.resolve("index.md", "brief").as_deref(), Some("Clients/Garage Dupont/brief.md"));
        assert_eq!(r.resolve("index.md", "notes").as_deref(), Some("Clients/notes.md"));
        assert_eq!(r.resolve("index.md", "todo").as_deref(), Some("Alfa/todo.md"));
        assert_eq!(r.resolve("index.md", "logo.png").as_deref(), Some("img/logo.png"));
    }

    #[test]
    fn resolve_is_case_insensitive_and_accent_aware() {
        let r = resolver();
        assert_eq!(r.resolve("index.md", "ÉLÈVE").as_deref(), Some("Projets/Site v2/Élève.md"));
        assert_eq!(r.resolve("index.md", "clients/NOTES.MD").as_deref(), Some("Clients/notes.md"));
        assert_eq!(r.resolve("index.md", "INDEX").as_deref(), Some("index.md"));
    }

    #[test]
    fn resolve_unresolved_and_non_notes() {
        let r = resolver();
        assert_eq!(r.resolve("index.md", "missing"), None);
        assert_eq!(r.resolve("index.md", ""), None);
        assert_eq!(r.resolve("index.md", "  "), None);
        assert_eq!(r.resolve("index.md", "/"), None);
        // `.md` is only appended, never replaced: `logo` is not `logo.png`.
        assert_eq!(r.resolve("index.md", "logo"), None);
        assert_eq!(Resolver::new([]).resolve("a.md", "a"), None);
    }

    #[test]
    fn resolve_exact_name_wins_over_md_suffix() {
        let r = Resolver::new(["x/data", "y/z/data.md", "a.b.md"]);
        assert_eq!(r.resolve("root.md", "data").as_deref(), Some("x/data"));
        assert_eq!(r.resolve("root.md", "a.b").as_deref(), Some("a.b.md"));
    }

    #[test]
    fn extract_then_resolve_end_to_end() {
        let r = resolver();
        let md = "Voir [[brief]], [le logo](img/logo.png) et [[Inconnu]].";
        let resolved: Vec<Option<String>> =
            extract_links(md).iter().map(|t| r.resolve("Clients/Garage Dupont/x.md", t)).collect();
        assert_eq!(
            resolved,
            [Some("Clients/Garage Dupont/brief.md".to_string()), Some("img/logo.png".to_string()), None]
        );
    }

    /// The link parser as it was written first: it searches the rest of the
    /// line again from every opener. Slow on hostile lines, and the
    /// reference for what the one-pass parser must find.
    fn reference_find_links(line: &str) -> Vec<(usize, usize, Option<String>)> {
        fn destination(line: &str, start: usize) -> Option<(&str, usize)> {
            let rest = &line[start..];
            let lead = rest.len() - rest.trim_start().len();
            let s = &rest[lead..];
            let base = start + lead;
            if let Some(angled) = s.strip_prefix('<') {
                let close = angled.find('>')?;
                let after = 1 + close + 1;
                let paren = s[after..].find(')')?;
                return Some((&angled[..close], base + after + paren + 1));
            }
            let mut depth = 0usize;
            for (i, c) in s.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => return Some((&s[..i], base + i + 1)),
                    ')' => depth -= 1,
                    c if c.is_whitespace() => {
                        let paren = s[i..].find(')')?;
                        return Some((&s[..i], base + i + paren + 1));
                    }
                    _ => {}
                }
            }
            None
        }
        let bytes = line.as_bytes();
        let mut spans = Vec::new();
        let mut seen_open = false;
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'[' => {
                    seen_open = true;
                    if bytes.get(i + 1) == Some(&b'[') {
                        if let Some(rel) = line[i + 2..].find("]]") {
                            let inner = &line[i + 2..i + 2 + rel];
                            if !inner.contains("[[") {
                                let end = i + 2 + rel + 2;
                                spans.push((i, end, wiki_target(inner)));
                                i = end;
                                continue;
                            }
                        }
                    }
                }
                b']' if seen_open && bytes.get(i + 1) == Some(&b'(') => {
                    if let Some((dest, end)) = destination(line, i + 2) {
                        spans.push((i + 1, end, markdown_target(dest)));
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        spans
    }

    #[test]
    fn the_one_pass_parser_finds_what_the_first_one_found() {
        let spans = |line: &str| -> Vec<(usize, usize, Option<String>)> {
            find_links(line).into_iter().map(|s| (s.start, s.end, s.target)).collect()
        };
        for line in [
            "[[a]] [[b|c]] [x](y.md) [z](<w v.md> \"t\")",
            "[[a [[b]] c]]",
            "[[[x]]]",
            "[[[[x]] [[y]]",
            "[a](b (c) d) [e](f(g)h.md)",
            "[a](<b) [c](d>) e)",
            "](x) [a](( b) [c]( d",
            "[a]](b)[[c]](d)",
            "é[[à|ü]]—[ñ](ö.md)…",
        ] {
            assert_eq!(spans(line), reference_find_links(line), "{line}");
        }
        // Every short line over the characters the parser gives a meaning
        // to, drawn in a fixed order.
        let alphabet: Vec<char> = "[[]]()<> |#aé".chars().collect();
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..40_000 {
            let len = (next() % 24) as usize;
            let line: String =
                (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            assert_eq!(spans(&line), reference_find_links(&line), "{line:?}");
        }
    }

    /// Runs `work` on a hostile note of about 2 MB and checks it comes back
    /// in a time that only a pass (or a few) over the text can explain. The
    /// first parser needed minutes to hours for each of these.
    fn stays_linear(what: &str, note: &str, work: impl Fn(&str)) {
        assert!(note.len() >= 1_900_000, "{what}: {} bytes", note.len());
        let started = std::time::Instant::now();
        work(note);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{what}: took {took:?}");
    }

    #[test]
    fn hostile_lines_are_read_in_one_pass() {
        let n = 2_000_000;
        // `extract_links` only reads the start of a note this large; the
        // parsers themselves are given all of it.
        let both = |note: &str| {
            extract_links(note);
            extract_tags(note);
            for line in note.lines() {
                find_links(&blank_inline_code(line));
            }
        };
        let cases: Vec<(&str, String)> = vec![
            ("openers that never close", "[".repeat(n)),
            ("openers before one close", format!("{}x]]", "[".repeat(n))),
            ("wiki openers apart", "[[ ".repeat(n / 3)),
            ("wiki openers apart, one close", format!("{}]]", "[[a".repeat(n / 3))),
            ("destinations that never close", format!("[{}", "](".repeat(n / 2))),
            ("destinations with a title that never closes", format!("[{}", "]( x".repeat(n / 4))),
            ("angled destinations that never close", format!("[{}", "](<".repeat(n / 3))),
            ("angled destinations closed without a paren", format!("[{}>", "](<a".repeat(n / 4))),
            ("angled and titled, mixed", format!("[{}>", "](<a]( b".repeat(n / 8))),
            ("balanced parens that never end the link", format!("[]({}", "()".repeat(n / 2))),
            ("nested destinations", format!("[{}", "](()".repeat(n / 4))),
            ("nested destinations, closed late", format!("[{}{}", "](a(".repeat(n / 4), ")".repeat(8))),
            ("many links and tags", "[[a#b]] #t [c](d.md#e) ".repeat(n / 23 + 1)),
            (
                "backtick runs that never close",
                (1..2_000).map(|len| format!("{} [[a]] ", "`".repeat(len))).collect(),
            ),
            ("backtick pairs apart", "` `` ".repeat(n / 5)),
        ];
        for (what, note) in &cases {
            stays_linear(what, note, both);
        }
        // The same on many lines rather than one.
        let lines = "[[never closed\n".repeat(n / 15 + 1);
        stays_linear("many lines", &lines, both);
    }

    #[test]
    fn links_are_read_from_the_start_of_a_very_large_note() {
        // A note of several megabytes: the links of its first megabyte
        // are found, the rest of it is not read.
        let filler = "plain text without any link\n".repeat(LINKS_MAX_BYTES / 28 - 10);
        let note =
            format!("[[first]]\n{filler}[[near the bound]]\n{}[[beyond]]\n", "x\n".repeat(LINKS_MAX_BYTES));
        assert!(note.len() > 2 * LINKS_MAX_BYTES);
        assert_eq!(links(&note), ["first", "near the bound"]);
        // One line longer than the bound is cut where the bound falls.
        let line = format!("[[a]] {} [[b]]", "é".repeat(LINKS_MAX_BYTES));
        assert_eq!(links(&line), ["a"]);
        // No note fills the link table without end.
        let many: String = (0..LINKS_MAX_TARGETS + 500).map(|i| format!("[[n{i}]]\n")).collect();
        assert!(many.len() < LINKS_MAX_BYTES);
        let found = links(&many);
        assert_eq!(found.len(), LINKS_MAX_TARGETS);
        assert_eq!(found[LINKS_MAX_TARGETS - 1], format!("n{}", LINKS_MAX_TARGETS - 1));
    }

    #[test]
    fn deep_parentheses_are_not_a_link() {
        let nested = |depth: usize| format!("[a]({}x.md{})", "(".repeat(depth), ")".repeat(depth));
        assert_eq!(links(&nested(3)), ["(((x.md)))"]);
        assert_eq!(links(&nested(MAX_PAREN_DEPTH)).len(), 1);
        assert!(links(&nested(MAX_PAREN_DEPTH + 1)).is_empty());
    }
}
