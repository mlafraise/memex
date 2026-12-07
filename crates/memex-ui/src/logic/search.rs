//! Search modes. Semantic search is optional on the server: the UI only
//! offers a choice when the server says it is available, and older servers
//! are sent exactly the request they always got.

use crate::logic::paths;

/// How notes are matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Hybrid,
    Keyword,
    Semantic,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Hybrid, Mode::Keyword, Mode::Semantic];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hybrid => "hybrid",
            Mode::Keyword => "keyword",
            Mode::Semantic => "semantic",
        }
    }

    /// Unknown values (an old stored preference, a newer server) mean the default.
    pub fn parse(text: &str) -> Mode {
        match text {
            "keyword" => Mode::Keyword,
            "semantic" => Mode::Semantic,
            _ => Mode::Hybrid,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Mode::Hybrid => "ui-search-mode-hybrid",
            Mode::Keyword => "ui-search-mode-keyword",
            Mode::Semantic => "ui-search-mode-semantic",
        }
    }
}

/// The `mode` query parameter to send, if any. Until the server has said
/// that semantic search is available, nothing is sent: a keyword-only
/// server must not see a parameter it does not know.
pub fn mode_param(chosen: Mode, semantic_available: Option<bool>) -> Option<&'static str> {
    match semantic_available {
        Some(true) => Some(chosen.as_str()),
        _ => None,
    }
}

/// The mode a result list was produced with: what the server reports, else
/// keyword (older servers only know that).
pub fn mode_used(reported: Option<&str>) -> Mode {
    match reported {
        Some(m) => Mode::parse(m),
        None => Mode::Keyword,
    }
}

/// Whether to suggest "By meaning" on an empty result: only when it exists
/// and was not already part of the search.
pub fn suggest_semantic(hits: usize, used: Mode, semantic_available: bool) -> bool {
    hits == 0 && semantic_available && used == Mode::Keyword
}

/// A `folder` parameter as the search works with it: without the slashes
/// around it. Empty means the whole brain.
pub fn folder_scope(param: &str) -> &str {
    param.trim().trim_matches('/')
}

/// Address of the search page for `query`, limited to `folder` unless it
/// is empty. The folder is part of the address, so that a scoped search
/// can be reloaded, bookmarked and shared.
pub fn search_url(query: &str, folder: &str) -> String {
    let mut url = format!("/search?q={}", paths::encode_segment(query));
    let folder = folder_scope(folder);
    if !folder.is_empty() {
        url.push_str("&folder=");
        url.push_str(&paths::encode_path(folder));
    }
    url
}

/// The `folder` query parameter to add to an API search, if any.
pub fn folder_param(folder: &str) -> Option<String> {
    let folder = folder_scope(folder);
    (!folder.is_empty()).then(|| format!("&folder={}", paths::encode_segment(folder)))
}

/// True for a hit that no keyword matched (shown with a badge).
pub fn by_meaning_only(match_kind: Option<&str>) -> bool {
    match_kind == Some("semantic")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_and_names() {
        for m in Mode::ALL {
            assert_eq!(Mode::parse(m.as_str()), m);
            assert!(m.label_key().starts_with("ui-search-mode-"));
        }
        assert_eq!(Mode::parse(""), Mode::Hybrid);
        assert_eq!(Mode::parse("vector"), Mode::Hybrid);
        assert_eq!(Mode::default(), Mode::Hybrid);
    }

    #[test]
    fn older_servers_get_the_plain_request() {
        assert_eq!(mode_param(Mode::Semantic, None), None);
        assert_eq!(mode_param(Mode::Semantic, Some(false)), None);
        assert_eq!(mode_param(Mode::Hybrid, Some(true)), Some("hybrid"));
        assert_eq!(mode_param(Mode::Keyword, Some(true)), Some("keyword"));
        assert_eq!(mode_used(None), Mode::Keyword);
        assert_eq!(mode_used(Some("semantic")), Mode::Semantic);
        assert_eq!(mode_used(Some("hybrid")), Mode::Hybrid);
    }

    #[test]
    fn a_folder_scope_is_kept_in_the_address() {
        assert_eq!(search_url("", ""), "/search?q=");
        assert_eq!(search_url("a b", ""), "/search?q=a%20b");
        assert_eq!(search_url("a b", "/"), "/search?q=a%20b");
        assert_eq!(search_url("", "Clients/Martin"), "/search?q=&folder=Clients/Martin");
        // Slashes stay readable; everything a query string gives a meaning
        // to is encoded.
        assert_eq!(
            search_url("x&y", "/Clients/Martin & Co+1/"),
            "/search?q=x%26y&folder=Clients/Martin%20%26%20Co%2B1"
        );
        assert_eq!(search_url("é", "Équipe"), "/search?q=%C3%A9&folder=%C3%89quipe");
        assert_eq!(folder_scope(" /a/b/ "), "a/b");
        assert_eq!(folder_param(""), None);
        assert_eq!(folder_param("/"), None);
        assert_eq!(folder_param("a/b c").as_deref(), Some("&folder=a%2Fb%20c"));
    }

    #[test]
    fn hints_and_badges() {
        assert!(suggest_semantic(0, Mode::Keyword, true));
        assert!(!suggest_semantic(0, Mode::Keyword, false));
        assert!(!suggest_semantic(0, Mode::Hybrid, true));
        assert!(!suggest_semantic(3, Mode::Keyword, true));
        assert!(by_meaning_only(Some("semantic")));
        assert!(
            !by_meaning_only(Some("both")) && !by_meaning_only(Some("keyword")) && !by_meaning_only(None)
        );
    }
}
