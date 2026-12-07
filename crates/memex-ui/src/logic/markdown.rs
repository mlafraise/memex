//! Markdown reading view.
//!
//! Note content is untrusted (other members, AIs). The renderer therefore:
//! - never emits raw HTML found in the note: it is shown as text;
//! - only links to `http(s)`, `mailto` and paths inside the brain;
//! - only loads images that are files of the brain (through the API);
//! - builds every attribute itself, escaped.

use super::paths;
use super::wikilink::{split_heading, Resolver};
use pulldown_cmark::{html, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

/// What the renderer needs to know about the note being shown.
pub struct RenderCtx<'a> {
    /// Slug of the brain (for links and image URLs).
    pub brain: &'a str,
    /// Path of the note (links are relative to it).
    pub note_path: &'a str,
    pub resolver: &'a Resolver,
    /// Byte offset of `body` inside the full note (after the front matter),
    /// so task checkboxes can point back into the source.
    pub offset: usize,
    /// Whether task checkboxes can be toggled.
    pub editable: bool,
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// What a link destination found in a note points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dest {
    /// `http:`, `https:` or `mailto:` — the cleaned URL.
    External(String),
    /// `#heading` in the same note.
    Anchor(String),
    /// A path inside the brain (not yet resolved), with an optional heading.
    Relative(String, Option<String>),
    /// Anything else (`javascript:`, `data:`, `//host`, …): never linked.
    Blocked,
}

/// Classifies a Markdown link destination. Browsers ignore tabs, new lines
/// and leading control characters in URLs, so they are removed before the
/// scheme is examined.
pub fn classify(dest: &str) -> Dest {
    let cleaned: String = dest.trim().chars().filter(|c| !c.is_control()).collect();
    if cleaned.is_empty() {
        return Dest::Blocked;
    }
    if let Some(anchor) = cleaned.strip_prefix('#') {
        return Dest::Anchor(anchor.to_string());
    }
    if cleaned.starts_with("//") || cleaned.starts_with('\\') {
        return Dest::Blocked;
    }
    let scheme_end = cleaned.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')));
    if let Some(i) = scheme_end {
        if i > 0 && cleaned[i..].starts_with(':') && cleaned.as_bytes()[0].is_ascii_alphabetic() {
            let scheme = cleaned[..i].to_ascii_lowercase();
            return match scheme.as_str() {
                "http" | "https" if cleaned[i..].starts_with("://") => Dest::External(cleaned),
                "mailto" => Dest::External(cleaned),
                _ => Dest::Blocked,
            };
        }
    }
    let without_query = cleaned.split('?').next().unwrap_or("");
    let (path, heading) = match without_query.split_once('#') {
        Some((p, h)) => (p, Some(paths::decode(h)).filter(|h| !h.is_empty())),
        None => (without_query, None),
    };
    if path.is_empty() {
        return Dest::Blocked;
    }
    Dest::Relative(paths::decode(path), heading)
}

pub fn note_href(brain: &str, path: &str) -> String {
    format!("/b/{}/{}", paths::encode_segment(brain), paths::encode_path(path))
}

pub fn file_url(brain: &str, path: &str) -> String {
    format!("/api/v1/brains/{}/files/{}", paths::encode_segment(brain), paths::encode_path(path))
}

fn internal_link(ctx: &RenderCtx, path: &str, heading: Option<&str>) -> String {
    let mut tag = format!(
        "<a class=\"internal\" href=\"{}\" data-path=\"{}\"",
        escape(&note_href(ctx.brain, path)),
        escape(path)
    );
    if let Some(h) = heading {
        tag.push_str(&format!(" data-heading=\"{}\"", escape(h)));
    }
    tag.push('>');
    tag
}

fn unresolved_link(target: &str) -> String {
    format!("<a class=\"internal unresolved\" href=\"#\" data-create=\"{}\">", escape(target))
}

/// Opening tag for a link; the closing tag is returned alongside.
fn link_open(ctx: &RenderCtx, wiki: bool, dest: &str) -> (String, &'static str) {
    if wiki {
        let (target, heading) = split_heading(dest);
        if target.is_empty() {
            return match heading {
                Some(h) => {
                    (format!("<a class=\"anchor\" href=\"#\" data-heading=\"{}\">", escape(h)), "</a>")
                }
                None => ("<span>".into(), "</span>"),
            };
        }
        return match ctx.resolver.resolve(ctx.note_path, target) {
            Some(path) => (internal_link(ctx, &path, heading), "</a>"),
            None => (unresolved_link(target), "</a>"),
        };
    }
    match classify(dest) {
        Dest::External(url) => (
            format!(
                "<a class=\"external\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer nofollow\">",
                escape(&url)
            ),
            "</a>",
        ),
        Dest::Anchor(a) => {
            (format!("<a class=\"anchor\" href=\"#\" data-heading=\"{}\">", escape(&a)), "</a>")
        }
        Dest::Relative(path, heading) => match ctx.resolver.resolve(ctx.note_path, &path) {
            Some(found) => (internal_link(ctx, &found, heading.as_deref()), "</a>"),
            None => (unresolved_link(&path), "</a>"),
        },
        Dest::Blocked => ("<span class=\"blocked-link\">".into(), "</span>"),
    }
}

/// An image or embed, as one HTML fragment.
fn image(ctx: &RenderCtx, wiki: bool, dest: &str, alt: &str) -> String {
    let target = if wiki { Dest::Relative(split_heading(dest).0.to_string(), None) } else { classify(dest) };
    match target {
        Dest::Relative(path, _) => match ctx.resolver.resolve(ctx.note_path, &path) {
            Some(found) => match paths::file_kind(&found) {
                paths::FileKind::Image => {
                    // Obsidian: `![[image.png|300]]` sets the width.
                    let width = alt.trim().parse::<u32>().ok().filter(|w| wiki && (1..=4000).contains(w));
                    let alt_text = if width.is_some() { paths::file_name(&found) } else { alt };
                    let mut tag = format!(
                        "<img class=\"embed\" loading=\"lazy\" src=\"{}\" alt=\"{}\"",
                        escape(&file_url(ctx.brain, &found)),
                        escape(alt_text)
                    );
                    if let Some(w) = width {
                        tag.push_str(&format!(" width=\"{w}\""));
                    }
                    tag.push('>');
                    tag
                }
                // Other files and notes are linked, not transcluded.
                _ => {
                    let label = if alt.is_empty() || wiki {
                        paths::title_of(&found).to_string()
                    } else {
                        alt.to_string()
                    };
                    format!("{}{}</a>", internal_link(ctx, &found, None), escape(&label))
                }
            },
            None => format!(
                "<span class=\"missing-embed\">{}</span>",
                escape(if alt.is_empty() { &path } else { alt })
            ),
        },
        // Remote images are not loaded (privacy, and the CSP forbids it): link to them.
        Dest::External(url) if url.starts_with("http") => format!(
            "<a class=\"external\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer nofollow\">{}</a>",
            escape(&url),
            escape(if alt.is_empty() { &url } else { alt })
        ),
        _ => format!("<span class=\"blocked-link\">{}</span>", escape(alt)),
    }
}

/// Renders the body of a note (without its front matter) to safe HTML.
pub fn render(body: &str, ctx: &RenderCtx) -> String {
    render_with(body, ctx, &ArchivedLabels::default())
}

/// Wording of the bar above an archived passage.
pub struct ArchivedLabels<'a> {
    pub title: &'a str,
    pub restore: &'a str,
}

impl Default for ArchivedLabels<'_> {
    fn default() -> Self {
        ArchivedLabels { title: "Archived passage", restore: "Restore" }
    }
}

/// Opening of the block an archived passage is shown in. The button
/// carries the byte offset of the passage in the note (`data-restore`).
fn archived_open(ctx: &RenderCtx, labels: &ArchivedLabels, offset: usize) -> String {
    let mut out = String::from("<div class=\"archived-passage\"><div class=\"archived-bar\"><span>");
    html_escape(&mut out, labels.title);
    out.push_str("</span>");
    if ctx.editable {
        out.push_str(&format!("<button type=\"button\" class=\"btn small\" data-restore=\"{offset}\">"));
        html_escape(&mut out, labels.restore);
        out.push_str("</button>");
    }
    out.push_str("</div>");
    out
}

fn html_escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// [`render`], with the wording of archived passages. A passage between
/// its two marker lines is shown in a block of its own, muted by the style
/// sheet; markers that pair with nothing are shown as the text they are.
pub fn render_with(body: &str, ctx: &RenderCtx, labels: &ArchivedLabels) -> String {
    // Line of each marker of an archived passage, and what it does.
    let passages = memex_archive::passages(body);
    let marker_at = |offset: usize| {
        let line = memex_archive::line_of(body, offset);
        passages.iter().find_map(|p| {
            if p.start_line == line {
                Some((true, p.outer.start))
            } else if p.end_line == line {
                Some((false, p.outer.start))
            } else {
                None
            }
        })
    };
    // Passages whose block is open, and whether a marker is being skipped.
    let mut open_passages: Vec<usize> = Vec::new();
    let mut in_marker = false;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_WIKILINKS;
    let mut events: Vec<Event> = Vec::new();
    let mut closers: Vec<&'static str> = Vec::new();
    // While inside an image: (is wiki, destination, collected alt text, nesting depth).
    let mut pending_image: Option<(bool, String, String, usize)> = None;
    // While inside a heading: (index of its start event, text so far).
    let mut heading: Option<(usize, String)> = None;
    let mut slugs = Slugs::default();

    for (event, range) in Parser::new_ext(body, options).into_offset_iter() {
        if let Some((wiki, dest, alt, depth)) = pending_image.as_mut() {
            match event {
                Event::Start(Tag::Image { .. }) => *depth += 1,
                Event::End(TagEnd::Image) if *depth > 0 => *depth -= 1,
                Event::End(TagEnd::Image) => {
                    let html = image(ctx, *wiki, dest, alt);
                    events.push(Event::InlineHtml(CowStr::from(html)));
                    pending_image = None;
                }
                Event::Text(t) | Event::Code(t) | Event::InlineHtml(t) | Event::Html(t) => alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                _ => {}
            }
            continue;
        }
        if in_marker {
            in_marker = !matches!(event, Event::End(TagEnd::HtmlBlock));
            continue;
        }
        if let (Event::Start(Tag::HtmlBlock), false) = (&event, passages.is_empty()) {
            // A marker is a block of one line; anything else on that line
            // would not have made it a marker.
            let one_line = !body[range.clone()].trim_end().contains('\n');
            match marker_at(range.start).filter(|_| one_line) {
                Some((true, at)) => {
                    open_passages.push(at);
                    events.push(Event::Html(CowStr::from(archived_open(ctx, labels, ctx.offset + at))));
                    in_marker = true;
                    continue;
                }
                Some((false, at)) if open_passages.last() == Some(&at) => {
                    open_passages.pop();
                    events.push(Event::Html(CowStr::from("</div>")));
                    in_marker = true;
                    continue;
                }
                _ => {}
            }
        }
        if let Some((_, text)) = heading.as_mut() {
            match &event {
                Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => text.push_str(t),
                Event::SoftBreak | Event::HardBreak => text.push(' '),
                _ => {}
            }
        }
        match event {
            Event::Start(Tag::Heading { level, classes, attrs, .. }) => {
                heading = Some((events.len(), String::new()));
                events.push(Event::Start(Tag::Heading { level, id: None, classes, attrs }));
            }
            Event::End(TagEnd::Heading(level)) => {
                // Headings get a stable id so `[[note#heading]]` can scroll to them.
                if let Some((start, text)) = heading.take() {
                    if let Some(Event::Start(Tag::Heading { id, .. })) = events.get_mut(start) {
                        *id = Some(CowStr::from(slugs.next(&text)));
                    }
                }
                events.push(Event::End(TagEnd::Heading(level)));
            }
            // Raw HTML is shown, never interpreted.
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            Event::Start(Tag::HtmlBlock) => events.push(Event::Start(Tag::Paragraph)),
            Event::End(TagEnd::HtmlBlock) => events.push(Event::End(TagEnd::Paragraph)),
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                let wiki = matches!(link_type, LinkType::WikiLink { .. });
                let (open, close) = link_open(ctx, wiki, &dest_url);
                closers.push(close);
                events.push(Event::InlineHtml(CowStr::from(open)));
            }
            Event::End(TagEnd::Link) => {
                events.push(Event::InlineHtml(CowStr::from(closers.pop().unwrap_or("</a>"))));
            }
            Event::Start(Tag::Image { link_type, dest_url, .. }) => {
                let wiki = matches!(link_type, LinkType::WikiLink { .. });
                pending_image = Some((wiki, dest_url.to_string(), String::new(), 0));
            }
            Event::TaskListMarker(checked) => {
                let mut tag = format!(
                    "<input type=\"checkbox\" class=\"task\" data-off=\"{}\"",
                    ctx.offset + range.start
                );
                if checked {
                    tag.push_str(" checked");
                }
                if !ctx.editable {
                    tag.push_str(" disabled");
                }
                tag.push('>');
                events.push(Event::InlineHtml(CowStr::from(tag)));
            }
            other => events.push(other),
        }
    }

    // An end marker the parser did not see as a block of its own (inside
    // an indented code block, say): the block ends with the note.
    for _ in open_passages {
        events.push(Event::Html(CowStr::from("</div>")));
    }

    let mut out = String::with_capacity(body.len() * 3 / 2);
    html::push_html(&mut out, events.into_iter());
    out
}

/// Prefix of heading ids: note content must not be able to claim an id the
/// app itself uses.
pub const HEADING_PREFIX: &str = "h-";

/// Slug of a heading: lowercase, letters and digits kept (any script),
/// everything else collapsed to single hyphens.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "section".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Id of the heading with this text (`[[note#Heading text]]`), ignoring duplicates.
pub fn heading_id(text: &str) -> String {
    format!("{HEADING_PREFIX}{}", slug(text))
}

/// Hands out heading ids, numbering repeated headings (`h-plan`, `h-plan-2`).
#[derive(Default)]
pub struct Slugs {
    seen: std::collections::HashMap<String, usize>,
}

impl Slugs {
    pub fn next(&mut self, text: &str) -> String {
        let base = heading_id(text);
        let count = self.seen.entry(base.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            base
        } else {
            format!("{base}-{count}")
        }
    }
}

/// Toggles the task marker (`[ ]` / `[x]`) located at byte `offset` of `source`.
/// Returns the new source, or None when there is no marker there (the note
/// changed since it was rendered).
pub fn toggle_task(source: &str, offset: usize) -> Option<String> {
    let marker = source.get(offset..offset + 3)?;
    let replacement = match marker {
        "[ ]" => "[x]",
        "[x]" | "[X]" => "[ ]",
        _ => return None,
    };
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..offset]);
    out.push_str(replacement);
    out.push_str(&source[offset + 3..]);
    Some(out)
}

/// Splits a leading `# Title` off the body: returns the title and the offset after it.
pub fn leading_title(body: &str) -> Option<(String, usize)> {
    let trimmed_start = body.len() - body.trim_start_matches(['\n', '\r']).len();
    let rest = &body[trimmed_start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let line = rest[..line_end].trim_end_matches('\r');
    let title = line.strip_prefix("# ")?.trim().trim_end_matches('#').trim();
    if title.is_empty() {
        return None;
    }
    Some((title.to_string(), trimmed_start + (line_end + 1).min(rest.len())))
}

/// First paragraph-ish text of a note, for list previews.
pub fn excerpt(body: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_heading = false;
    let mut in_code = false;
    let body = leading_title(body).map_or(body, |(_, skip)| &body[skip..]);
    // A preview shows what is current.
    let body = memex_archive::visible(body);
    for event in Parser::new_ext(
        &body,
        Options::ENABLE_WIKILINKS | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH,
    ) {
        match event {
            Event::Start(Tag::Heading { .. }) => in_heading = true,
            Event::End(TagEnd::Heading(_)) => in_heading = false,
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(t) | Event::Code(t) if !in_heading && !in_code => out.push_str(&t),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(TagEnd::Paragraph)
            | Event::End(TagEnd::Item)
                if !out.ends_with(' ') && !out.is_empty() =>
            {
                out.push(' ');
            }
            _ => {}
        }
        if out.chars().count() >= max_chars {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() > max_chars {
        let cut: String = trimmed.chars().take(max_chars).collect();
        format!("{}…", cut.trim_end())
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver() -> Resolver {
        Resolver::new([
            "Clients/Boulangerie Martin/brief.md",
            "Clients/Boulangerie Martin/contrat.md",
            "Projets/Site v2.md",
            "img/logo.png",
            "docs/offre.pdf",
        ])
    }

    fn render_at(body: &str, offset: usize) -> String {
        let r = resolver();
        let ctx = RenderCtx {
            brain: "mon-agence",
            note_path: "Clients/Boulangerie Martin/brief.md",
            resolver: &r,
            offset,
            editable: true,
        };
        render(body, &ctx)
    }

    fn r(body: &str) -> String {
        render_at(body, 0)
    }

    // ----- XSS ---------------------------------------------------------------

    #[test]
    fn script_tags_are_escaped() {
        let html = r("Hello <script>window.__xss = 1</script> world\n\n<script>alert(1)</script>\n");
        assert!(!html.contains("<script"), "{html}");
        assert!(html.contains("&lt;script&gt;window.__xss = 1&lt;/script&gt;"), "{html}");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
    }

    #[test]
    fn img_onerror_is_escaped() {
        let html = r("<img src=x onerror=\"window.__xss=1\">\n\ninline <img src=x onerror=alert(1)> here");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("&lt;img src=x onerror="), "{html}");
    }

    #[test]
    fn html_blocks_iframes_and_styles_are_escaped() {
        let html = r("<div onclick=\"x()\">\n<iframe src=\"https://evil.example\"></iframe>\n</div>\n\n<style>body{display:none}</style>\n\n<a href=\"javascript:alert(1)\">x</a>");
        for needle in ["<div", "<iframe", "<style", "<a href=\"javascript"] {
            assert!(!html.contains(needle), "{needle} in {html}");
        }
    }

    #[test]
    fn javascript_links_are_not_links() {
        for dest in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            " javascript:alert(1)",
            "java\tscript:alert(1)",
            "vbscript:x",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "//evil.example/x",
            "obsidian://open?vault=x",
        ] {
            assert_eq!(classify(dest), Dest::Blocked, "{dest}");
        }
        let html = r(
            "[x](javascript:alert(1)) and [y](data:text/html;base64,AAAA) and [z](<java\tscript:alert(1)>)",
        );
        assert!(!html.contains("href"), "{html}");
        assert!(!html.to_lowercase().contains("javascript:"), "{html}");
        assert!(html.contains("<span class=\"blocked-link\">x</span>"), "{html}");
    }

    #[test]
    fn data_images_are_not_loaded() {
        let html = r("![alt](data:image/svg+xml;base64,PHN2Zz4=) ![x](javascript:alert(1))");
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("data:image"), "{html}");
        assert!(html.contains("<span class=\"blocked-link\">alt</span>"), "{html}");
    }

    #[test]
    fn remote_images_become_links() {
        let html = r("![tracker](https://evil.example/pixel.png)");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("<a class=\"external\" href=\"https://evil.example/pixel.png\""), "{html}");
    }

    #[test]
    fn attributes_cannot_be_broken_out_of() {
        let html = r("[x](https://example.org/\"onmouseover=\"alert(1)) [[a\" onclick=\"alert(1)]] ![a\" onerror=\"x](img/logo.png)");
        // Quotes inside attribute values are always escaped.
        assert!(html.contains("href=\"https://example.org/&quot;onmouseover=&quot;alert(1)\""), "{html}");
        assert!(html.contains("data-create=\"a&quot; onclick=&quot;alert(1)\""), "{html}");
        assert!(!html.contains("\" onerror=\""), "{html}");
        assert!(html.contains("alt=\"a&quot; onerror=&quot;x\""), "{html}");
    }

    #[test]
    fn link_titles_and_code_are_escaped() {
        let html = r("`<b>code</b>`\n\n```html\n<script>alert(1)</script>\n```\n\n[t](https://example.org \"<b>title</b>\")");
        assert!(!html.contains("<b>"), "{html}");
        assert!(!html.contains("<script"), "{html}");
    }

    // ----- links ---------------------------------------------------------------

    #[test]
    fn external_links() {
        let html =
            r("[site](https://example.org/a?b=1&c=2) <https://example.org> [mail](mailto:a@example.org)");
        assert!(html.contains("href=\"https://example.org/a?b=1&amp;c=2\" target=\"_blank\" rel=\"noopener noreferrer nofollow\""), "{html}");
        assert!(html.contains("href=\"mailto:a@example.org\""), "{html}");
        assert_eq!(classify("HTTPS://Example.org"), Dest::External("HTTPS://Example.org".into()));
        assert_eq!(classify("http:relative"), Dest::Blocked);
    }

    #[test]
    fn wiki_links_resolve_like_the_server() {
        let html = r("Voir [[contrat]], [[Site v2|le site]], [[contrat#Clauses]] et [[inconnu]].");
        assert!(
            html.contains("<a class=\"internal\" href=\"/b/mon-agence/Clients/Boulangerie%20Martin/contrat.md\" data-path=\"Clients/Boulangerie Martin/contrat.md\">contrat</a>"),
            "{html}"
        );
        assert!(
            html.contains(
                "href=\"/b/mon-agence/Projets/Site%20v2.md\" data-path=\"Projets/Site v2.md\">le site</a>"
            ),
            "{html}"
        );
        assert!(
            html.contains("data-path=\"Clients/Boulangerie Martin/contrat.md\" data-heading=\"Clauses\">"),
            "{html}"
        );
        assert!(
            html.contains("<a class=\"internal unresolved\" href=\"#\" data-create=\"inconnu\">inconnu</a>"),
            "{html}"
        );
    }

    #[test]
    fn markdown_links_to_notes() {
        let html = r("[c](contrat.md) [s](../../Projets/Site%20v2.md#Plan) [m](missing.md) [a](#top)");
        assert!(html.contains("data-path=\"Clients/Boulangerie Martin/contrat.md\">c</a>"), "{html}");
        assert!(html.contains("data-path=\"Projets/Site v2.md\" data-heading=\"Plan\">s</a>"), "{html}");
        assert!(html.contains("data-create=\"missing.md\">m</a>"), "{html}");
        assert!(html.contains("<a class=\"anchor\" href=\"#\" data-heading=\"top\">a</a>"), "{html}");
    }

    #[test]
    fn embeds_and_images() {
        let html = r("![[logo.png]] ![[logo.png|120]] ![Logo](../../img/logo.png) ![[contrat]] ![[offre.pdf]] ![[nope.png]]");
        assert!(html.contains("<img class=\"embed\" loading=\"lazy\" src=\"/api/v1/brains/mon-agence/files/img/logo.png\" alt=\"logo.png\">"), "{html}");
        assert!(html.contains("alt=\"logo.png\" width=\"120\">"), "{html}");
        assert!(
            html.contains("src=\"/api/v1/brains/mon-agence/files/img/logo.png\" alt=\"Logo\">"),
            "{html}"
        );
        assert!(html.contains("data-path=\"Clients/Boulangerie Martin/contrat.md\">contrat</a>"), "{html}");
        assert!(html.contains("data-path=\"docs/offre.pdf\">offre.pdf</a>"), "{html}");
        assert!(html.contains("<span class=\"missing-embed\">nope.png</span>"), "{html}");
    }

    // ----- blocks ---------------------------------------------------------------

    #[test]
    fn tables_strikethrough_footnotes() {
        let html = r("| a | b |\n|---|---|\n| 1 | 2 |\n\n~~old~~ text[^1]\n\n[^1]: note\n");
        assert!(html.contains("<table>") && html.contains("<td>1</td>"), "{html}");
        assert!(html.contains("<del>old</del>"), "{html}");
        assert!(html.contains("footnote"), "{html}");
    }

    #[test]
    fn tasks_point_back_into_the_source() {
        let front = "---\na: 1\n---\n";
        let body = "## Livrables\n\n- [x] Maquettes\n- [ ] Module\n  - [ ] Sous-tâche\n";
        let source = format!("{front}{body}");
        let html = render_at(body, front.len());
        let offsets: Vec<usize> = html
            .split("data-off=\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(offsets.len(), 3, "{html}");
        assert_eq!(&source[offsets[0]..offsets[0] + 3], "[x]");
        assert_eq!(&source[offsets[1]..offsets[1] + 3], "[ ]");
        assert!(html.contains(&format!("data-off=\"{}\" checked>", offsets[0])), "{html}");

        let toggled = toggle_task(&source, offsets[1]).unwrap();
        assert!(toggled.contains("- [x] Module"));
        let back = toggle_task(&toggled, offsets[0]).unwrap();
        assert!(back.contains("- [ ] Maquettes"));
        assert_eq!(toggle_task(&source, 0), None);
        assert_eq!(toggle_task(&source, source.len() - 1), None);
        assert_eq!(toggle_task("é[ ]", 1), None);
    }

    #[test]
    fn read_only_tasks_are_disabled() {
        let res = resolver();
        let ctx = RenderCtx { brain: "b", note_path: "a.md", resolver: &res, offset: 0, editable: false };
        assert!(render("- [ ] x", &ctx).contains(" disabled>"));
    }

    #[test]
    fn headings_get_stable_ids() {
        assert_eq!(slug("Livrables"), "livrables");
        assert_eq!(slug("  Plan d'action — 2025 !  "), "plan-d-action-2025");
        assert_eq!(slug("Équipe & Idées"), "équipe-idées");
        assert_eq!(slug("日本語 の 見出し"), "日本語-の-見出し");
        assert_eq!(slug("!!!"), "section");
        assert_eq!(slug(""), "section");
        assert_eq!(heading_id("Plan B"), "h-plan-b");
        let html = r("## Plan\n\ntext\n\n### Plan\n\n## `Code` et *style*\n\n## <b>x</b> \"q\"\n");
        assert!(html.contains("<h2 id=\"h-plan\">Plan</h2>"), "{html}");
        assert!(html.contains("<h3 id=\"h-plan-2\">Plan</h3>"), "{html}");
        assert!(html.contains("<h2 id=\"h-code-et-style\">"), "{html}");
        // Ids are built from letters and digits only: nothing to escape or to break out with.
        assert!(html.contains("<h2 id=\"h-b-x-b-q\">"), "{html}");
        let mut slugs = Slugs::default();
        assert_eq!([slugs.next("A"), slugs.next("a"), slugs.next("A!")], ["h-a", "h-a-2", "h-a-3"]);
    }

    #[test]
    fn leading_titles() {
        assert_eq!(leading_title("# Brief — Boulangerie\n\ntext"), Some(("Brief — Boulangerie".into(), 24)));
        assert_eq!(leading_title("\n\n# Title ##\r\nrest"), Some(("Title".into(), 14)));
        assert_eq!(leading_title("# Only"), Some(("Only".into(), 6)));
        assert_eq!(leading_title("text\n# Later"), None);
        assert_eq!(leading_title("## Sub"), None);
        assert_eq!(leading_title("#tag"), None);
        assert_eq!(leading_title("# "), None);
        assert_eq!(leading_title(""), None);
    }

    #[test]
    fn excerpts() {
        assert_eq!(
            excerpt("# Title\n\nSite vitrine avec **commande** en ligne.\n\n- [ ] x", 100),
            "Site vitrine avec commande en ligne. x"
        );
        assert_eq!(excerpt("abcdefghij klm", 5), "abcde…");
        assert_eq!(excerpt("<script>x</script>", 50), "");
        assert_eq!(excerpt("", 50), "");
    }

    #[test]
    fn archived_passages_are_shown_in_a_block_of_their_own() {
        let body = "Now.\n\n<!-- memex:archived -->\n## Before\n\n- [ ] old task\n<!-- /memex:archived -->\n\nLater.\n";
        let html = render_at(body, 10);
        let open = "<div class=\"archived-passage\"><div class=\"archived-bar\"><span>Archived passage</span><button type=\"button\" class=\"btn small\" data-restore=\"16\">Restore</button></div>";
        assert!(html.contains(open), "{html}");
        assert!(!html.contains("memex:archived"), "{html}");
        let (before, rest) = html.split_once(open).unwrap();
        let (inside, after) = rest.split_once("</div>\n<p>Later.</p>").unwrap_or_else(|| panic!("{html}"));
        assert!(before.contains("<p>Now.</p>") && after.trim().is_empty(), "{html}");
        assert!(inside.contains("Before</h2>") && inside.contains("old task"), "{html}");
        // The text of the note is all there, and tasks keep their place in it.
        let task = body.find("[ ]").unwrap() + 10;
        assert!(inside.contains(&format!("data-off=\"{task}\"")), "{html}");

        // Read-only: no button.
        let r = resolver();
        let ctx = RenderCtx { brain: "b", note_path: "a.md", resolver: &r, offset: 0, editable: false };
        let html = render(body, &ctx);
        assert!(html.contains("archived-passage") && !html.contains("data-restore"), "{html}");
        // The wording is the caller's, escaped.
        let labels = ArchivedLabels { title: "Passage <archivé>", restore: "Rétablir" };
        let html = render_with(body, &ctx, &labels);
        assert!(html.contains("<span>Passage &lt;archivé&gt;</span>"), "{html}");
    }

    #[test]
    fn stray_markers_hide_nothing() {
        // No end: the marker is text like any other raw HTML, and everything is shown.
        let html = render_at("Now.\n\n<!-- memex:archived -->\nBefore.\n", 0);
        assert!(!html.contains("archived-passage"), "{html}");
        assert!(html.contains("&lt;!-- memex:archived --&gt;") && html.contains("Before."), "{html}");
        // In a code block the markers are code.
        let html = render_at("```\n<!-- memex:archived -->\nx\n<!-- /memex:archived -->\n```\n", 0);
        assert!(!html.contains("archived-passage") && html.contains("&lt;!-- memex:archived"), "{html}");
        // Markers next to text, without blank lines, still make one block that is closed.
        let html = render_at("a\n<!-- memex:archived -->\nb\n<!-- /memex:archived -->\nc\n", 0);
        assert_eq!(html.matches("<div class=\"archived-passage\">").count(), 1, "{html}");
        assert_eq!(html.matches("</div>").count(), 2, "{html}");
        assert!(html.contains("<p>b</p>") || html.contains("<p>b\n</p>"), "{html}");
    }

    #[test]
    fn previews_leave_archived_passages_out() {
        let body = "# T\n\nNow.\n\n<!-- memex:archived -->\nBefore.\n<!-- /memex:archived -->\n";
        assert_eq!(excerpt(body, 50), "Now.");
    }
}
