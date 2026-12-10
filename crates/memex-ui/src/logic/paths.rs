//! Brain paths: `/`-separated, relative to the brain root.

/// Percent-encodes one path segment (everything but unreserved characters).
pub fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Encodes a brain path for a URL, segment by segment (slashes are kept).
pub fn encode_path(path: &str) -> String {
    path.split('/').map(encode_segment).collect::<Vec<_>>().join("/")
}

/// Decodes percent-encoding; invalid sequences are kept as they are.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Folder of a path (`""` for the root).
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Last segment of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Display name: the file name without `.md`.
pub fn title_of(path: &str) -> &str {
    let name = file_name(path);
    name.strip_suffix(".md").unwrap_or(name)
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// Lowercased extension, without the dot.
pub fn extension(path: &str) -> String {
    let name = file_name(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// How a file is shown in the main area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Markdown,
    Text,
    Image,
    Pdf,
    Audio,
    Video,
    Other,
}

pub fn file_kind(path: &str) -> FileKind {
    match extension(path).as_str() {
        "md" | "markdown" => FileKind::Markdown,
        "txt" | "json" | "csv" | "yml" | "yaml" | "canvas" => FileKind::Text,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" => FileKind::Image,
        "pdf" => FileKind::Pdf,
        "mp3" | "ogg" | "wav" => FileKind::Audio,
        "mp4" | "webm" => FileKind::Video,
        _ => FileKind::Other,
    }
}

/// The profile note of a brain: who it is about and how its owner wants
/// assistants to work. Connected assistants are pointed to it (docs/mcp.md).
pub const PROFILE_NOTE: &str = "Profile.md";

pub fn is_markdown(path: &str) -> bool {
    file_kind(path) == FileKind::Markdown
}

/// True when `path` is `dir` or lies inside it. The root (`""`) contains everything.
pub fn is_within(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || (path.starts_with(dir) && path.as_bytes().get(dir.len()) == Some(&b'/'))
}

/// True when `name` can be the name of a note or of a folder: one segment
/// of a path the server accepts. The server decides (`NotePath::parse` in
/// `memex-core`); this is the same rule, checked before the request so
/// that the dialog can say so at once. Keep the two in step.
pub fn valid_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.ends_with('.') || name.len() > 255 {
        return false;
    }
    let refused = |c: char| {
        c.is_control()
            || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            // Characters that change the direction of the text around them.
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    if name.chars().any(refused) {
        return false;
    }
    if [".git", ".memex", ".trash"].contains(&name.to_ascii_lowercase().as_str()) {
        return false;
    }
    // Names Windows reads as a device, whatever follows the first dot.
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return false;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let port = (chars.next(), chars.next());
    let numbered = matches!(port, (Some(c), None) if c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'));
    !((prefix == "COM" || prefix == "LPT") && numbered)
}

/// A user-typed name for a new note: trimmed, `.md` added when there is no extension.
pub fn note_file_name(name: &str) -> String {
    let name = name.trim().trim_matches('/');
    if extension(name).is_empty() {
        format!("{name}.md")
    } else {
        name.to_string()
    }
}

/// Human-readable size.
pub fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes.max(0), UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Host part of a URL (`https://brain.example.org/x` -> `brain.example.org`).
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_server_refuses_are_refused_here() {
        for bad in [
            "",
            " ",
            ".",
            "..",
            "a/b",
            "a\\b",
            "Meeting: plan",
            "what?",
            "a*b",
            "a<b",
            "a>b",
            "a|b",
            "say \"hi\"",
            "CON",
            "con.md",
            "NUL.tar.gz",
            "Aux",
            "prn.txt",
            "COM1",
            "lpt9.md",
            "COM0",
            "NUL .md",
            "ends.",
            ".git",
            ".Memex",
            "a\u{202E}b",
            "a\u{2066}b",
            "tab\there",
        ] {
            assert!(!valid_name(bad), "{bad:?} should be refused");
        }
        for good in [
            "brief",
            "brief.md",
            " padded ",
            "Console",
            "con artist",
            "COM10",
            "COM",
            "nullable.md",
            "a.con",
            ".obsidian",
            "Réunion - plan (v2) [final] #1 & co, 50% + 1 = ok!",
        ] {
            assert!(valid_name(good), "{good:?} should be accepted");
        }
    }

    #[test]
    fn encodes_per_segment() {
        assert_eq!(
            encode_path("Clients/Boulangerie Martin/brief.md"),
            "Clients/Boulangerie%20Martin/brief.md"
        );
        assert_eq!(encode_path("a/é?#.md"), "a/%C3%A9%3F%23.md");
        assert_eq!(encode_path(""), "");
        assert_eq!(encode_segment("a/b"), "a%2Fb");
    }

    #[test]
    fn decode_round_trips() {
        for p in ["Clients/Boulangerie Martin/brief.md", "a/é?#%.md", "100%", "%zz", "%"] {
            assert_eq!(decode(&encode_path(p)), p);
        }
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz%20"), "%zz ");
        assert_eq!(decode("a%2"), "a%2");
    }

    #[test]
    fn parts() {
        assert_eq!(parent("a/b/c.md"), "a/b");
        assert_eq!(parent("c.md"), "");
        assert_eq!(file_name("a/b/c.md"), "c.md");
        assert_eq!(title_of("a/b/c.md"), "c");
        assert_eq!(title_of("a/b/img.png"), "img.png");
        assert_eq!(join("", "x.md"), "x.md");
        assert_eq!(join("a", "x.md"), "a/x.md");
        assert_eq!(extension("a/b.PNG"), "png");
        assert_eq!(extension(".hidden"), "");
        assert_eq!(extension("a.b/c"), "");
    }

    #[test]
    fn kinds_and_names() {
        assert_eq!(file_kind("a.md"), FileKind::Markdown);
        assert_eq!(file_kind("a.JPG"), FileKind::Image);
        assert_eq!(file_kind("a.pdf"), FileKind::Pdf);
        assert_eq!(file_kind("a.zip"), FileKind::Other);
        assert_eq!(note_file_name(" brief "), "brief.md");
        assert_eq!(note_file_name("data.csv"), "data.csv");
        assert!(is_within("a/b", "a"));
        assert!(is_within("a", "a"));
        assert!(!is_within("ab", "a"));
        assert!(is_within("x", ""));
    }

    #[test]
    fn sizes_and_hosts() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(50 * 1024 * 1024), "50.0 MB");
        assert_eq!(host_of("https://brain.example.org/x?y"), "brain.example.org");
        assert_eq!(host_of("http://127.0.0.1:8799"), "127.0.0.1:8799");
    }
}
