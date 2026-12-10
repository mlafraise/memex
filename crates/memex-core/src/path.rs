use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

/// A normalized, brain-relative path.
///
/// Invariants (enforced by [`NotePath::parse`]):
/// - uses `/` as separator, never starts or ends with one;
/// - no empty, `.` or `..` segment;
/// - no segment starting with `.git` or equal to a reserved name;
/// - no control character, backslash or NUL;
/// - none of `: < > " | ? *`, no name Windows reserves for a device (`CON`,
///   `NUL`, `COM1`…, with or without an extension) and no character that
///   changes the direction of text: a name valid on one platform is valid,
///   and means the same file, on all of them;
/// - at most 1024 bytes, each segment at most 255 bytes.
///
/// The empty path designates the root of the brain.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NotePath(String);

const RESERVED: &[&str] = &[".git", ".memex", ".trash"];

/// Characters Windows gives a meaning to in a path. `:` is the dangerous
/// one: `D:x` joined to a folder leaves that folder.
const FORBIDDEN_CHARS: &[char] = &[':', '<', '>', '"', '|', '?', '*'];

/// True for the characters that reorder the text around them (embeddings,
/// overrides and isolates): they make a name display as another one.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// True when Windows would open a device instead of a file named `segment`.
/// What counts is the part before the first dot, whatever its case and
/// whatever spaces follow it: `nul`, `NUL.md` and `Com1 .tar.gz` are devices.
fn is_windows_device(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let (Some(port), None) = (chars.next(), chars.next()) else { return false };
    // Windows also accepts the superscript digits here.
    (prefix == "COM" || prefix == "LPT") && (port.is_ascii_digit() || matches!(port, '¹' | '²' | '³'))
}

impl NotePath {
    pub fn root() -> Self {
        NotePath(String::new())
    }

    pub fn parse(input: &str) -> Result<Self> {
        let bad = |why: &str| Error::invalid("error-path-invalid", format!("invalid path: {why}"));
        if input.len() > 1024 {
            return Err(bad("too long"));
        }
        if input.contains('\\') {
            return Err(bad("backslash is not allowed"));
        }
        let trimmed = input.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(NotePath::root());
        }
        let mut out = String::with_capacity(trimmed.len());
        for seg in trimmed.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(bad("empty or relative segment"));
            }
            if seg.len() > 255 {
                return Err(bad("segment too long"));
            }
            if seg.chars().any(|c| c.is_control()) {
                return Err(bad("control character"));
            }
            if seg.contains(FORBIDDEN_CHARS) {
                return Err(bad("the characters : < > \" | ? * are not allowed"));
            }
            if seg.chars().any(is_bidi_control) {
                return Err(bad("text direction control character"));
            }
            if is_windows_device(seg) {
                return Err(bad("name reserved by Windows"));
            }
            if seg != seg.trim() || seg.ends_with('.') {
                return Err(bad("segment has leading/trailing space or trailing dot"));
            }
            let lower = seg.to_ascii_lowercase();
            if RESERVED.contains(&lower.as_str()) {
                return Err(bad("reserved name"));
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(seg);
        }
        Ok(NotePath(out))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    /// Last segment, or the empty string for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    pub fn parent(&self) -> Option<NotePath> {
        if self.is_root() {
            return None;
        }
        Some(match self.0.rfind('/') {
            Some(i) => NotePath(self.0[..i].to_string()),
            None => NotePath::root(),
        })
    }

    pub fn join(&self, child: &str) -> Result<NotePath> {
        if self.is_root() {
            NotePath::parse(child)
        } else {
            NotePath::parse(&format!("{}/{}", self.0, child))
        }
    }

    /// True when `self` equals `ancestor` or is located below it.
    pub fn starts_with(&self, ancestor: &NotePath) -> bool {
        is_prefix(&ancestor.0, &self.0)
    }

    pub fn is_markdown(&self) -> bool {
        self.0.to_ascii_lowercase().ends_with(".md")
    }

    /// Replaces the `from` prefix with `to`. Returns `Ok(None)` if `self` is
    /// not under `from`, and an error when the result is not a valid path
    /// (too long, for instance): joining two valid paths does not always
    /// give one.
    pub fn rebase(&self, from: &NotePath, to: &NotePath) -> Result<Option<NotePath>> {
        if !self.starts_with(from) {
            return Ok(None);
        }
        let rest = self.0[from.0.len()..].trim_start_matches('/');
        let joined = match (to.is_root(), rest.is_empty()) {
            (_, true) => return Ok(Some(to.clone())),
            (true, false) => rest.to_string(),
            (false, false) => format!("{}/{}", to.0, rest),
        };
        NotePath::parse(&joined).map(Some)
    }
}

/// Joins a `/`-separated relative path to `root` and checks, component by
/// component, that the result is still below `root`.
///
/// [`NotePath::parse`] already refuses what could leave a folder. This is
/// the second lock on the same door, for the code that touches the disk: it
/// asks the platform's own path rules, so a name that slipped through (or a
/// stored name that was never a [`NotePath`]) cannot make a write land
/// elsewhere. Nothing is read from the disk; the files need not exist.
pub fn join_under(root: &std::path::Path, relative: &str) -> Result<std::path::PathBuf> {
    use std::path::{Component, Path};
    let escapes = || Error::invalid("error-path-invalid", "invalid path: it leaves its folder");
    let mut full = root.to_path_buf();
    let mut depth = 0;
    for segment in relative.split('/').filter(|s| !s.is_empty()) {
        // One segment is one ordinary name: not a drive, a root, `.` or `..`.
        let mut parts = Path::new(segment).components();
        match (parts.next(), parts.next()) {
            (Some(Component::Normal(name)), None) if name == std::ffi::OsStr::new(segment) => {}
            _ => return Err(escapes()),
        }
        full.push(segment);
        depth += 1;
    }
    match full.strip_prefix(root) {
        Ok(rest)
            if rest.components().count() == depth
                && rest.components().all(|c| matches!(c, Component::Normal(_))) =>
        {
            Ok(full)
        }
        _ => Err(escapes()),
    }
}

/// Segment-aware prefix test on normalized path strings.
pub fn is_prefix(ancestor: &str, path: &str) -> bool {
    ancestor.is_empty()
        || path == ancestor
        || (path.len() > ancestor.len()
            && path.starts_with(ancestor)
            && path.as_bytes()[ancestor.len()] == b'/')
}

impl fmt::Display for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for NotePath {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        NotePath::parse(&s)
    }
}

impl From<NotePath> for String {
    fn from(p: NotePath) -> String {
        p.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(NotePath::parse("/a/b/").unwrap().as_str(), "a/b");
        assert!(NotePath::parse("").unwrap().is_root());
        assert!(NotePath::parse("/").unwrap().is_root());
    }

    #[test]
    fn rejects_traversal_and_reserved() {
        for bad in [
            "../x",
            "a/../b",
            "a//b",
            "a/./b",
            ".git/config",
            "a/.GIT/x",
            "a\\b",
            "a/\u{0}b",
            ".memex/x",
            "a/ b",
            "a/b.",
            "a/b /c",
        ] {
            assert!(NotePath::parse(bad).is_err(), "{bad} should be rejected");
        }
        // Dotfiles other than the reserved ones are fine (.obsidian for instance).
        assert!(NotePath::parse(".obsidian/app.json").is_ok());
    }

    #[test]
    fn rejects_what_windows_gives_a_meaning_to() {
        for bad in [
            // A drive prefix: joined to a folder on Windows, it leaves it.
            "D:evil/x.dll",
            "C:name",
            "a/b:c.md",
            "Meeting: plan.md",
            "a<b",
            "a>b",
            "say \"hi\".md",
            "a|b",
            "what?.md",
            "*.md",
            "a/x*y/b",
            "CON",
            "con",
            "a/NUL.md",
            "nul.tar.gz",
            "Aux/x.md",
            "PRN.txt",
            "COM1",
            "com9.md",
            "LPT1",
            "lpt9.txt",
            "COM0",
            "COM\u{b9}.md",
            "CONIN$",
            "conout$.md",
            "NUL .md",
        ] {
            assert!(NotePath::parse(bad).is_err(), "{bad} should be rejected");
        }
        for good in [
            "Console.md",
            "con artist.md",
            "nullable.md",
            "COM10.md",
            "COM.md",
            "LPT.md",
            "auxiliary/x.md",
            "a.con",
            "notes.nul.md",
            "prn-2026.md",
            "Réunion - plan (v2) [final] #1 & co, 50% + 1 = ok!.md",
            "it's ~here~ @home $5 ^^ {x};.md",
        ] {
            assert!(NotePath::parse(good).is_ok(), "{good} should be accepted");
        }
    }

    #[test]
    fn rejects_text_direction_controls() {
        // Displays as "invoice-fdp.exe" spelled backwards after the override.
        assert!(NotePath::parse("invoice-\u{202E}fdp.exe").is_err());
        for c in ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}'] {
            assert!(NotePath::parse(&format!("a{c}b.md")).is_err(), "{c:?}");
        }
        for c in ['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'] {
            assert!(NotePath::parse(&format!("dir/a{c}b.md")).is_err(), "{c:?}");
        }
        // Right-to-left text itself is fine.
        assert!(NotePath::parse("\u{645}\u{644}\u{627}\u{62d}\u{638}\u{627}\u{62a}.md").is_ok());
        assert!(NotePath::parse("\u{5e4}\u{5ea}\u{5e7}.md").is_ok());
    }

    #[test]
    fn joining_never_leaves_the_root() {
        use std::path::Path;
        let root = Path::new("/srv/brains/acme");
        assert_eq!(join_under(root, "a/b.md").unwrap(), root.join("a").join("b.md"));
        assert_eq!(join_under(root, "").unwrap(), root);
        for bad in ["..", "a/../../x", "a/./b", "../acme-other/x"] {
            assert!(join_under(root, bad).is_err(), "{bad} should be refused");
        }
        // Each case below is one name on Unix and something else on Windows.
        #[cfg(windows)]
        {
            let root = Path::new(r"C:\Users\ada\Notes");
            for bad in ["D:evil/x.dll", "C:name", r"a\..\..\x", r"\\server\share\x"] {
                assert!(join_under(root, bad).is_err(), "{bad} should be refused");
            }
        }
    }

    #[test]
    fn prefix_is_segment_aware() {
        let a = NotePath::parse("Clients").unwrap();
        assert!(NotePath::parse("Clients/x.md").unwrap().starts_with(&a));
        assert!(NotePath::parse("Clients").unwrap().starts_with(&a));
        assert!(!NotePath::parse("ClientsOld/x.md").unwrap().starts_with(&a));
        assert!(a.starts_with(&NotePath::root()));
    }

    #[test]
    fn rebase_and_parent() {
        let p = NotePath::parse("a/b/c.md").unwrap();
        let from = NotePath::parse("a/b").unwrap();
        let to = NotePath::parse("z").unwrap();
        assert_eq!(p.rebase(&from, &to).unwrap().unwrap().as_str(), "z/c.md");
        assert_eq!(from.rebase(&from, &to).unwrap().unwrap().as_str(), "z");
        assert_eq!(p.rebase(&from, &NotePath::root()).unwrap().unwrap().as_str(), "c.md");
        assert_eq!(p.rebase(&to, &from).unwrap(), None);
        assert_eq!(p.parent().unwrap().as_str(), "a/b");
        assert_eq!(p.name(), "c.md");
        assert!(NotePath::root().parent().is_none());
    }

    #[test]
    fn rebase_refuses_a_path_that_would_not_parse() {
        // Two valid paths whose combination exceeds the 1024-byte limit.
        let deep = |c: char| (0..4).map(|_| c.to_string().repeat(200)).collect::<Vec<_>>().join("/");
        let from = NotePath::parse("src").unwrap();
        let file = NotePath::parse(&format!("src/{}/n.md", deep('a'))).unwrap();
        let to = NotePath::parse(&deep('b')).unwrap();
        assert!(file.as_str().len() <= 1024 && to.as_str().len() <= 1024);
        let err = file.rebase(&from, &to).unwrap_err();
        assert_eq!(err.code, "error-path-invalid");
        // The same move to a short destination is fine.
        assert!(file.rebase(&from, &NotePath::parse("dst").unwrap()).unwrap().is_some());
    }
}
