//! Keeping links between imported notes working when names change.
//!
//! A file that is imported under another name (a refused character, a
//! Notion identifier, a name made unique) would break every link written
//! with its old name. Links are rewritten only when that is certain: the
//! link is resolved among the source files with the rules Memex itself
//! uses ([`Resolver`]), and the new text is kept only if those same rules
//! lead from the imported note to the imported target. Anything else is
//! left as written and counted, for the report.

use memex_search::links::Resolver;
use std::collections::HashMap;

/// Where every imported file was, and where it goes.
pub struct LinkMap {
    /// Over the source paths, relative to the imported folder.
    old: Resolver,
    /// Over the paths in the brain.
    new: Resolver,
    to_new: HashMap<String, String>,
}

/// What [`LinkMap::rewrite`] did to one note.
#[derive(Debug, Default, PartialEq)]
pub struct Rewritten {
    /// The new text; `None` when nothing changed.
    pub text: Option<String>,
    pub rewritten: usize,
    /// Links to a renamed file that could not be rewritten with certainty.
    pub left: usize,
}

fn has_scheme(dest: &str) -> bool {
    let Some(colon) = dest.find(':') else { return false };
    let mut chars = dest[..colon].chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        && !dest[colon + 1..].starts_with(char::is_whitespace)
}

fn percent_decode(s: &str) -> Option<String> {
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
    String::from_utf8(out).ok()
}

/// Encodes what would end or confuse a link destination; the rest,
/// accented letters included, stays readable.
fn percent_encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_control()
            || matches!(c, ' ' | '%' | '(' | ')' | '<' | '>' | '#' | '?' | '"' | '\\' | '[' | ']')
        {
            let mut buffer = [0u8; 4];
            for byte in c.encode_utf8(&mut buffer).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The path that leads from the folder `from_dir` to the file `to`.
fn relative(from_dir: &str, to: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let target: Vec<&str> = to.split('/').collect();
    let common = from.iter().zip(&target[..target.len() - 1]).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = vec![".."; from.len() - common];
    out.extend(&target[common..]);
    out.join("/")
}

fn is_markdown(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

fn without_md(path: &str) -> &str {
    if is_markdown(path) {
        &path[..path.len() - 3]
    } else {
        path
    }
}

impl LinkMap {
    /// `pairs`: for each imported file, its source path and its path in
    /// the brain.
    pub fn new<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> LinkMap {
        let to_new: HashMap<String, String> =
            pairs.into_iter().map(|(old, new)| (old.to_string(), new.to_string())).collect();
        LinkMap {
            old: Resolver::new(to_new.keys().map(String::as_str)),
            new: Resolver::new(to_new.values().map(String::as_str)),
            to_new,
        }
    }

    /// The imported file a link of the note `note_old` points to, when the
    /// link as written no longer leads to it from `note_new`.
    fn broken(&self, note_old: &str, note_new: &str, target: &str) -> Option<&str> {
        let hit = self.old.resolve(note_old, target)?;
        let want = self.to_new.get(&hit)?;
        (self.new.resolve(note_new, target).as_deref() != Some(want.as_str())).then_some(want.as_str())
    }

    fn leads_to(&self, note_new: &str, target: &str, want: &str) -> bool {
        self.new.resolve(note_new, target).as_deref() == Some(want)
    }

    /// The new inside of `[[…]]`, or `Err` when the link must change and
    /// no certain replacement exists. `Ok(None)`: nothing to do.
    fn wiki(&self, note_old: &str, note_new: &str, inner: &str) -> Result<Option<String>, ()> {
        let (left, alias) = match inner.find('|') {
            // In a table the bar is written `\|`.
            Some(bar) if inner[..bar].ends_with('\\') => inner.split_at(bar - 1),
            Some(bar) => inner.split_at(bar),
            None => (inner, ""),
        };
        let (target, fragment) = left.find('#').map_or((left, ""), |hash| left.split_at(hash));
        let target = target.trim();
        if target.is_empty() {
            return Ok(None);
        }
        let Some(want) = self.broken(note_old, note_new, target) else { return Ok(None) };
        // Written like the original: as many folders, the extension only
        // if it was there. Then the whole path, which never is ambiguous.
        let depth = target.split('/').filter(|s| !s.is_empty() && *s != "." && *s != "..").count().max(1);
        let segments: Vec<&str> = want.split('/').collect();
        let tail = segments[segments.len().saturating_sub(depth)..].join("/");
        let short = !is_markdown(target) && is_markdown(want);
        for candidate in [tail.as_str(), want] {
            let candidate = if short { without_md(candidate) } else { candidate };
            let safe = !candidate.contains(['|', '#', '[', ']']);
            if safe && self.leads_to(note_new, candidate, want) {
                return Ok(Some(format!("{candidate}{fragment}{alias}")));
            }
        }
        Err(())
    }

    /// The new destination of a Markdown link, like [`LinkMap::wiki`].
    fn inline(&self, note_old: &str, note_new: &str, dest: &str, angle: bool) -> Result<Option<String>, ()> {
        if dest.is_empty() || dest.starts_with(['#', '/']) || has_scheme(dest) {
            return Ok(None);
        }
        let (path, tail) = dest.find('#').map_or((dest, ""), |at| dest.split_at(at));
        let decoded = if angle { Some(path.to_string()) } else { percent_decode(path) };
        let Some(decoded) = decoded.filter(|d| !d.trim().is_empty()) else { return Ok(None) };
        let Some(want) = self.broken(note_old, note_new, &decoded) else { return Ok(None) };
        let mut replacement = relative(dir_of(note_new), want);
        if !is_markdown(&decoded) && is_markdown(want) {
            replacement.truncate(replacement.len() - 3);
        }
        if !self.leads_to(note_new, &replacement, want) {
            return Err(());
        }
        if angle {
            return if replacement.contains(['<', '>']) {
                Err(())
            } else {
                Ok(Some(format!("{replacement}{tail}")))
            };
        }
        Ok(Some(format!("{}{tail}", percent_encode(&replacement))))
    }

    fn line(&self, note_old: &str, note_new: &str, line: &str, out: &mut String, done: &mut Rewritten) {
        let bytes = line.as_bytes();
        let mut copied = 0;
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'`' => {
                    // Code is not prose: skip to the end of the span.
                    let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                    let mut j = i + run;
                    let mut close = None;
                    while j < bytes.len() {
                        if bytes[j] == b'`' {
                            let n = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                            if n == run {
                                close = Some(j + n);
                                break;
                            }
                            j += n;
                        } else {
                            j += 1;
                        }
                    }
                    i = close.unwrap_or(i + run);
                }
                b'[' if bytes[i..].starts_with(b"[[") => {
                    let start = i + 2;
                    let Some(len) = line[start..].find("]]") else {
                        i += 2;
                        continue;
                    };
                    let inner = &line[start..start + len];
                    if inner.contains('[') {
                        i += 1;
                        continue;
                    }
                    match self.wiki(note_old, note_new, inner) {
                        Ok(Some(new_inner)) => {
                            out.push_str(&line[copied..start]);
                            out.push_str(&new_inner);
                            copied = start + len;
                            done.rewritten += 1;
                        }
                        Ok(None) => {}
                        Err(()) => done.left += 1,
                    }
                    i = start + len + 2;
                }
                b']' if bytes[i..].starts_with(b"](") => {
                    let start = i + 2;
                    let (dest_start, dest_end, angle) = if bytes.get(start) == Some(&b'<') {
                        match line[start + 1..].find('>') {
                            Some(len) => (start + 1, start + 1 + len, true),
                            None => {
                                i = start;
                                continue;
                            }
                        }
                    } else {
                        let mut depth = 0usize;
                        let mut j = start;
                        while j < bytes.len() {
                            match bytes[j] {
                                // An escaped character is part of the destination.
                                b'\\' if bytes.get(j + 1).is_some_and(u8::is_ascii) => j += 1,
                                b'(' => depth += 1,
                                b')' if depth == 0 => break,
                                b')' => depth -= 1,
                                b' ' | b'\t' => break,
                                _ => {}
                            }
                            j += 1;
                        }
                        (start, j.min(bytes.len()), false)
                    };
                    match self.inline(note_old, note_new, &line[dest_start..dest_end], angle) {
                        Ok(Some(new_dest)) => {
                            out.push_str(&line[copied..dest_start]);
                            out.push_str(&new_dest);
                            copied = dest_end;
                            done.rewritten += 1;
                        }
                        Ok(None) => {}
                        Err(()) => done.left += 1,
                    }
                    i = dest_end.max(start);
                }
                _ => i += 1,
            }
        }
        out.push_str(&line[copied..]);
    }

    /// Rewrites the links of the note imported from `note_old` to
    /// `note_new` that its new surroundings would break. Code blocks and
    /// code spans are left alone.
    pub fn rewrite(&self, note_old: &str, note_new: &str, text: &str) -> Rewritten {
        let mut done = Rewritten::default();
        let mut out = String::with_capacity(text.len() + 64);
        let mut fence: Option<(char, usize)> = None;
        for line in text.split_inclusive('\n') {
            let body = line.trim_end_matches(['\n', '\r']);
            let trimmed = body.trim_start();
            let prose = match fence {
                Some((mark, len)) => {
                    let run = trimmed.chars().take_while(|&c| c == mark).count();
                    if run >= len && trimmed[run..].trim().is_empty() {
                        fence = None;
                    }
                    false
                }
                None => {
                    fence = ['`', '~'].into_iter().find_map(|mark| {
                        let run = trimmed.chars().take_while(|&c| c == mark).count();
                        (run >= 3 && !(mark == '`' && trimmed[run..].contains('`'))).then_some((mark, run))
                    });
                    fence.is_none()
                }
            };
            if prose {
                self.line(note_old, note_new, body, &mut out, &mut done);
                out.push_str(&line[body.len()..]);
            } else {
                out.push_str(line);
            }
        }
        if done.rewritten > 0 {
            done.text = Some(out);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> LinkMap {
        LinkMap::new(pairs.iter().copied())
    }

    #[test]
    fn links_to_a_renamed_note_follow_it() {
        let m = map(&[
            ("Home.md", "Home.md"),
            ("What is this?.md", "What is this-.md"),
            ("Q: a/Why?.md", "Q- a/Why-.md"),
            ("Q: a/pic?.png", "Q- a/pic-.png"),
            ("Other.md", "Other.md"),
        ]);
        let text = "See [[What is this?]] and [[What is this?#Intro|the intro]].\n\
                    ![[pic?.png]] [[Q: a/Why?|why]] [[Other]] [[Missing?]]\n\
                    [md](What%20is%20this%3F.md#top) ![img](<Q: a/pic?.png>) [web](https://example.org/a?b)\n";
        let done = m.rewrite("Home.md", "Home.md", text);
        assert_eq!(
            done.text.as_deref().unwrap(),
            "See [[What is this-]] and [[What is this-#Intro|the intro]].\n\
             ![[pic-.png]] [[Q- a/Why-|why]] [[Other]] [[Missing?]]\n\
             [md](What%20is%20this-.md#top) ![img](<Q- a/pic-.png>) [web](https://example.org/a?b)\n"
        );
        assert_eq!((done.rewritten, done.left), (6, 0));
        // From inside the renamed folder, relative links are written anew.
        let inner = m.rewrite("Q: a/Why?.md", "Q- a/Why-.md", "[up](../What%20is%20this%3F.md) [[pic?.png]]");
        assert_eq!(inner.text.as_deref().unwrap(), "[up](../What%20is%20this-.md) [[pic-.png]]");
    }

    #[test]
    fn code_and_links_that_still_work_are_left_alone() {
        let m = map(&[("a?.md", "a-.md"), ("b.md", "b.md"), ("dir/c.md", "dir/c.md")]);
        let text = "`[[a?]]` and ``x ` [[a?]] ``\n```\n[[a?]]\n```\n~~~md\n[x](a%3F.md)\n~~~\n[[b]] [c](dir/c.md) [[#heading]]\n";
        let done = m.rewrite("b.md", "b.md", text);
        assert_eq!(done, Rewritten::default());
        let crlf = m.rewrite("b.md", "b.md", "[[a?]]\r\n[[b]]\r\n");
        assert_eq!(crlf.text.as_deref().unwrap(), "[[a-]]\r\n[[b]]\r\n");
    }

    #[test]
    fn a_link_that_cannot_be_made_certain_is_left_and_counted() {
        // Two notes end up with the same short name: the short link is
        // written with the whole path instead.
        let m = map(&[("b/x?.md", "b/x-.md"), ("a/x-.md", "a/x-.md"), ("n.md", "n.md")]);
        let done = m.rewrite("n.md", "n.md", "[[x?]]");
        assert_eq!(done.text.as_deref().unwrap(), "[[b/x-]]");
        // A name that cannot be written inside a wiki link.
        let m = map(&[("a?.md", "a#b.md"), ("n.md", "n.md")]);
        let done = m.rewrite("n.md", "n.md", "[[a?]]");
        assert_eq!((done.text, done.rewritten, done.left), (None, 0, 1));
    }

    #[test]
    fn the_links_of_a_notion_export_follow_the_shortened_names() {
        let id = "0123456789abcdef0123456789abcdef";
        let sub = "fedcba9876543210fedcba9876543210";
        let old_root = format!("Projects {id}.md");
        let old_page = format!("Projects {id}/Plan B {sub}.md");
        let old_image = format!("Projects {id}/Plan B {sub}/Screen shot.png");
        let m = map(&[
            (old_root.as_str(), "Imported/Projects.md"),
            (old_page.as_str(), "Imported/Projects/Plan B.md"),
            (old_image.as_str(), "Imported/Projects/Plan B/Screen shot.png"),
        ]);
        let root = format!("# Projects\n\n[Plan B](Projects%20{id}/Plan%20B%20{sub}.md)\n");
        assert_eq!(
            m.rewrite(&old_root, "Imported/Projects.md", &root).text.as_deref().unwrap(),
            "# Projects\n\n[Plan B](Projects/Plan%20B.md)\n"
        );
        let page =
            format!("![Screen shot](Plan%20B%20{sub}/Screen%20shot.png)\n[back](../Projects%20{id}.md)\n");
        assert_eq!(
            m.rewrite(&old_page, "Imported/Projects/Plan B.md", &page).text.as_deref().unwrap(),
            "![Screen shot](Plan%20B/Screen%20shot.png)\n[back](../Projects.md)\n"
        );
    }

    #[test]
    fn relative_paths() {
        assert_eq!(relative("", "a/b.md"), "a/b.md");
        assert_eq!(relative("a", "a/b.md"), "b.md");
        assert_eq!(relative("a/c", "a/b.md"), "../b.md");
        assert_eq!(relative("x/y", "a/b.md"), "../../a/b.md");
    }
}
