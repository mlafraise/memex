//! What an import does with each file, decided from the names alone.
//!
//! Nothing here reads a file or a brain: the plan is made from the list of
//! source paths, before a single byte is uploaded, so that the client only
//! sends what will be kept and links can be rewritten as files arrive.

use memex_core::{NotePath, MAX_FILE_SIZE};
use std::collections::{HashMap, HashSet};

/// Why a file was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Skip {
    /// A hidden file, or a file in a hidden folder (`.obsidian/`, `.git/`,
    /// `.trash/`, `.DS_Store`…).
    Hidden,
    /// Housekeeping files of an operating system or an editor.
    System,
    /// The path leaves the imported folder (`..`, an absolute path).
    UnsafePath,
    /// A symbolic link: what it points to is not part of the import.
    Symlink,
    /// An entry of the archive protected by a password.
    Encrypted,
    /// Over the size limit of a file.
    TooLarge,
    /// No valid name could be made of it.
    InvalidName,
    /// Something else already has this name in the brain.
    Exists,
    /// The brain already holds this very file.
    Identical,
    /// The importer may not write there.
    Forbidden,
    /// The file could not be read.
    Unreadable,
    /// The file was announced and never sent.
    NotReceived,
}

impl Skip {
    /// The code of the reason, as the report and the translations name it.
    pub fn code(self) -> &'static str {
        match self {
            Skip::Hidden => "hidden",
            Skip::System => "system",
            Skip::UnsafePath => "unsafe-path",
            Skip::Symlink => "symlink",
            Skip::Encrypted => "encrypted",
            Skip::TooLarge => "too-large",
            Skip::InvalidName => "invalid-name",
            Skip::Exists => "exists",
            Skip::Identical => "identical",
            Skip::Forbidden => "forbidden",
            Skip::Unreadable => "unreadable",
            Skip::NotReceived => "not-received",
        }
    }
}

/// What a source entry is, besides its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    File,
    Symlink,
    /// A password-protected entry of an archive.
    Encrypted,
}

/// One file of the source: its `/`-separated path below the imported
/// folder, and its announced size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub size: u64,
    pub kind: Kind,
}

impl SourceFile {
    pub fn new(path: impl Into<String>, size: u64) -> SourceFile {
        SourceFile { path: path.into(), size, kind: Kind::File }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// Imported at `to`, a path below the destination folder. `renamed`
    /// when a name Memex refuses was cleaned, or changed to stay unique.
    Import {
        to: String,
        renamed: bool,
    },
    Skip(Skip),
}

/// The outcome of [`plan`], in the order of the source files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub fates: Vec<Fate>,
    /// Names ending with the identifier Notion adds were found and shortened.
    pub notion: bool,
}

/// Splits a source path into its segments, or says why it is not one that
/// can be imported. A backslash separates folders, as in archives made by
/// some Windows tools: read as part of a name it could hide a `..`.
fn segments(path: &str) -> Result<Vec<&str>, Skip> {
    if path.is_empty() || path.contains('\0') || path.starts_with(['/', '\\']) {
        return Err(Skip::UnsafePath);
    }
    let segments: Vec<&str> = path.split(['/', '\\']).collect();
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return Err(Skip::UnsafePath);
    }
    // `C:` at the start is a Windows drive, not a folder.
    let first = segments[0].as_bytes();
    if first.len() == 2 && first[0].is_ascii_alphabetic() && first[1] == b':' {
        return Err(Skip::UnsafePath);
    }
    Ok(segments)
}

/// The folders and files that are never content: hidden ones, and what
/// operating systems and editors leave next to notes (the same names the
/// sync engine keeps local).
fn ignored(segments: &[&str]) -> Option<Skip> {
    if segments.iter().any(|s| s.starts_with('.')) {
        return Some(Skip::Hidden);
    }
    // Resource forks, in archives made on macOS.
    if segments[..segments.len() - 1].contains(&"__MACOSX") {
        return Some(Skip::System);
    }
    let name = segments[segments.len() - 1];
    let lower = name.to_ascii_lowercase();
    let system = lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower.ends_with(".swp")
        || lower.ends_with(".tmp")
        || name.starts_with("~$");
    system.then_some(Skip::System)
}

/// Splits a file name into stem and extension (dot included).
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// The name without the identifier Notion appends to it in an export: a
/// space and 32 hexadecimal digits at the end of a folder name or of the
/// stem of a file name (followed by `_all` for the full view of a table).
pub(crate) fn strip_notion_id(segment: &str, is_file: bool) -> Option<String> {
    let (stem, ext) = if is_file { split_name(segment) } else { (segment, "") };
    let (stem, tail) = match stem.strip_suffix("_all") {
        Some(rest) if is_file => (rest, "_all"),
        _ => (stem, ""),
    };
    let cut = stem.len().checked_sub(33)?;
    if !stem.is_char_boundary(cut) {
        return None;
    }
    let (name, id) = stem.split_at(cut);
    let is_id =
        id.starts_with(' ') && id[1..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (is_id && !name.trim().is_empty()).then(|| format!("{}{tail}{ext}", name.trim_end()))
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A name Memex accepts, made of `segment`: the characters it refuses
/// become `-`, those that cannot be shown are dropped, spaces and dots at
/// the ends go. `None` when nothing valid is left.
pub(crate) fn clean_segment(segment: &str, is_file: bool) -> Option<String> {
    if NotePath::parse(segment).is_ok_and(|p| p.as_str() == segment) {
        return Some(segment.to_string());
    }
    let replaced: String = segment
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .map(|c| if matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\\' | '/') { '-' } else { c })
        .collect();
    let mut name = replaced.trim().trim_end_matches(['.', ' ']).to_string();
    if name.is_empty() {
        return None;
    }
    // The limit of a segment, counted in bytes: the stem gives way, the
    // extension stays.
    if name.len() > 255 {
        let (stem, ext) = if is_file { split_name(&name) } else { (name.as_str(), "") };
        let mut keep = 255usize.saturating_sub(ext.len()).min(stem.len());
        while keep > 0 && !stem.is_char_boundary(keep) {
            keep -= 1;
        }
        name = format!("{}{ext}", stem[..keep].trim_end());
    }
    // What is still refused is a name Windows keeps for a device (`CON`,
    // `NUL.md`): it is told apart from the device by a leading underscore.
    [name.clone(), format!("_{name}")]
        .into_iter()
        .find(|candidate| NotePath::parse(candidate).is_ok_and(|p| p.as_str() == candidate))
}

/// `candidate`, or `candidate (2)`, `candidate (3)`… whichever is free
/// first. Names are compared without their case: a brain may be copied to
/// a file system that does not tell `Note.md` from `note.md`.
fn unique(parent: &str, candidate: &str, is_file: bool, used: &mut HashSet<String>) -> Option<String> {
    let full = |name: &str| if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") };
    let (stem, ext) = if is_file { split_name(candidate) } else { (candidate, "") };
    for n in 1..10_000 {
        let name = if n == 1 { candidate.to_string() } else { format!("{stem} ({n}){ext}") };
        if name.len() > 255 {
            return None;
        }
        let path = full(&name);
        if used.insert(path.to_lowercase()) {
            return Some(path);
        }
    }
    None
}

/// Decides what becomes of each file. Folders keep their structure; a name
/// that changes changes for everything below it, the same way.
pub fn plan(files: &[SourceFile]) -> Plan {
    let parsed: Vec<Result<Vec<&str>, Skip>> = files.iter().map(|f| segments(&f.path)).collect();
    let kept = |i: usize| parsed[i].as_ref().ok().filter(|s| ignored(s).is_none());
    let notion = (0..files.len()).any(|i| {
        kept(i).is_some_and(|s| {
            let name = s[s.len() - 1];
            name.to_ascii_lowercase().ends_with(".md") && strip_notion_id(name, true).is_some()
        })
    });

    let shorten = |segment: &str, is_file: bool| {
        if notion {
            strip_notion_id(segment, is_file).unwrap_or_else(|| segment.to_string())
        } else {
            segment.to_string()
        }
    };
    // Files whose names are fine as they are come first: a name that had
    // to be cleaned never takes the place of one that did not. Then in the
    // order of the paths, so that the same source always gives the same
    // names whatever the order it was listed in.
    let needs_cleaning = |i: usize| {
        parsed[i].as_ref().is_ok_and(|segments| {
            let last = segments.len() - 1;
            segments.iter().enumerate().any(|(n, segment)| {
                let expected = shorten(segment, n == last);
                clean_segment(&expected, n == last).as_deref() != Some(expected.as_str())
            })
        })
    };
    let mut order: Vec<(bool, usize)> = (0..files.len()).map(|i| (needs_cleaning(i), i)).collect();
    order.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| files[a.1].path.cmp(&files[b.1].path)).then(a.1.cmp(&b.1))
    });

    let mut fates = vec![Fate::Skip(Skip::InvalidName); files.len()];
    // Source folder → its folder in the import, or `None` when no valid
    // name could be made of it.
    let mut dirs: HashMap<String, Option<(String, bool)>> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();

    for (_, i) in order {
        let file = &files[i];
        let segments = match &parsed[i] {
            Ok(segments) => segments,
            Err(skip) => {
                fates[i] = Fate::Skip(*skip);
                continue;
            }
        };
        if let Some(skip) = ignored(segments) {
            fates[i] = Fate::Skip(skip);
            continue;
        }
        match file.kind {
            Kind::Symlink => {
                fates[i] = Fate::Skip(Skip::Symlink);
                continue;
            }
            Kind::Encrypted => {
                fates[i] = Fate::Skip(Skip::Encrypted);
                continue;
            }
            Kind::File => {}
        }
        if file.size > MAX_FILE_SIZE {
            fates[i] = Fate::Skip(Skip::TooLarge);
            continue;
        }
        let (folders, name) = segments.split_at(segments.len() - 1);
        let mut old_dir = String::new();
        let mut parent: Option<(String, bool)> = Some((String::new(), false));
        for folder in folders {
            let Some((new_parent, parent_renamed)) = parent.clone() else { break };
            if !old_dir.is_empty() {
                old_dir.push('/');
            }
            old_dir.push_str(folder);
            parent = match dirs.get(&old_dir) {
                Some(known) => known.clone(),
                None => {
                    let expected = shorten(folder, false);
                    let made = clean_segment(&expected, false)
                        .and_then(|clean| unique(&new_parent, &clean, false, &mut used))
                        .map(|path| {
                            let renamed = path.rsplit('/').next() != Some(expected.as_str());
                            (path, parent_renamed || renamed)
                        });
                    dirs.insert(old_dir.clone(), made.clone());
                    made
                }
            };
        }
        let Some((new_parent, parent_renamed)) = parent else { continue };
        let expected = shorten(name[0], true);
        let Some(to) =
            clean_segment(&expected, true).and_then(|clean| unique(&new_parent, &clean, true, &mut used))
        else {
            continue;
        };
        let renamed = parent_renamed || to.rsplit('/').next() != Some(expected.as_str());
        fates[i] = Fate::Import { to, renamed };
    }
    Plan { fates, notion }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fates(paths: &[&str]) -> Vec<Fate> {
        plan(&paths.iter().map(|p| SourceFile::new(*p, 1)).collect::<Vec<_>>()).fates
    }

    fn to(path: &str) -> Fate {
        Fate::Import { to: path.into(), renamed: false }
    }

    fn renamed(path: &str) -> Fate {
        Fate::Import { to: path.into(), renamed: true }
    }

    #[test]
    fn the_structure_is_kept_and_what_is_not_content_is_left_out() {
        assert_eq!(
            fates(&[
                "Notes/Idea.md",
                "img/logo.png",
                ".obsidian/app.json",
                "Notes/.trash/old.md",
                ".git/HEAD",
                "Notes/.DS_Store",
                "img/Thumbs.db",
                ".hidden.md",
                "__MACOSX/Notes/._Idea.md",
                "~$report.docx",
            ]),
            [
                to("Notes/Idea.md"),
                to("img/logo.png"),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::System),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::Hidden),
                Fate::Skip(Skip::System),
            ]
        );
    }

    #[test]
    fn a_path_that_leaves_the_folder_is_never_imported() {
        for path in [
            "../evil.md",
            "a/../../evil.md",
            "/etc/passwd",
            "a//b.md",
            "./a.md",
            "..\\..\\evil.md",
            "\\evil.md",
            "C:/Windows/evil.md",
            "c:\\evil.md",
            "",
            "a/\0.md",
        ] {
            assert_eq!(fates(&[path]), [Fate::Skip(Skip::UnsafePath)], "{path:?}");
        }
    }

    #[test]
    fn refused_names_are_cleaned_for_a_folder_and_all_it_holds() {
        assert_eq!(
            fates(&[
                "Q: what?/Why <now>?.md",
                "Q: what?/plain.md",
                "a|b.md",
                "CON.md",
                "x/NUL",
                "end. ",
                " lead.md"
            ]),
            [
                renamed("Q- what-/Why -now--.md"),
                renamed("Q- what-/plain.md"),
                renamed("a-b.md"),
                renamed("_CON.md"),
                renamed("x/_NUL"),
                renamed("end"),
                renamed("lead.md"),
            ]
        );
        assert_eq!(fates(&["\u{202E}"]), [Fate::Skip(Skip::InvalidName)]);
        // Every name the plan gives is one a brain accepts.
        let long = format!("{}?.md", "é".repeat(200));
        match &fates(&[long.as_str()])[0] {
            Fate::Import { to, renamed: true } => {
                assert!(to.len() <= 255 && to.ends_with(".md"));
                assert_eq!(NotePath::parse(to).unwrap().as_str(), to);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn names_that_would_collide_are_told_apart() {
        assert_eq!(
            fates(&["a?.md", "a*.md", "a-.md", "Note.md", "note.md", "xy:/1.md", "xy-/1.md"]),
            [
                renamed("a- (3).md"),
                renamed("a- (2).md"),
                to("a-.md"),
                to("Note.md"),
                renamed("note (2).md"),
                renamed("xy- (2)/1.md"),
                to("xy-/1.md"),
            ]
        );
    }

    #[test]
    fn too_large_files_and_links_of_the_file_system_are_left_out() {
        let files = [
            SourceFile::new("big.bin", MAX_FILE_SIZE + 1),
            SourceFile::new("fits.bin", MAX_FILE_SIZE),
            SourceFile { path: "link.md".into(), size: 0, kind: Kind::Symlink },
            SourceFile { path: "secret.md".into(), size: 3, kind: Kind::Encrypted },
        ];
        assert_eq!(
            plan(&files).fates,
            [
                Fate::Skip(Skip::TooLarge),
                to("fits.bin"),
                Fate::Skip(Skip::Symlink),
                Fate::Skip(Skip::Encrypted)
            ]
        );
    }

    #[test]
    fn the_identifiers_of_a_notion_export_are_dropped() {
        let id = "0123456789abcdef0123456789abcdef";
        let other = "fedcba9876543210fedcba9876543210";
        let paths = [
            format!("Projects {id}.md"),
            format!("Projects {id}/Plan {other}.md"),
            format!("Projects {id}/Plan {other}/image.png"),
            format!("Projects {id}/Tasks {id}.csv"),
            format!("Projects {id}/Tasks {id}_all.csv"),
            format!("Projects {id}/Plan {id}.md"),
        ];
        let plan = plan(&paths.iter().map(|p| SourceFile::new(p.as_str(), 1)).collect::<Vec<_>>());
        assert!(plan.notion);
        assert_eq!(
            plan.fates,
            [
                to("Projects.md"),
                renamed("Projects/Plan (2).md"),
                to("Projects/Plan/image.png"),
                to("Projects/Tasks.csv"),
                to("Projects/Tasks_all.csv"),
                to("Projects/Plan.md"),
            ]
        );
        // Without a Notion page, a name that merely looks like one is kept.
        let lone = super::plan(&[SourceFile::new(format!("dump {id}.bin"), 1)]);
        assert!(!lone.notion);
        assert_eq!(lone.fates, [to(&format!("dump {id}.bin"))]);
        assert_eq!(strip_notion_id("0123456789abcdef0123456789abcdef.md", true), None);
        assert_eq!(strip_notion_id(&format!("Été {id}"), false).as_deref(), Some("Été"));
    }
}
