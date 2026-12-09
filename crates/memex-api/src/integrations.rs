//! What lets another application build on an instance: API keys, one-time
//! login links, framing, outgoing webhooks. All of it is off unless the
//! configuration file turns it on ([`Integrations::default`]): an instance
//! that sets nothing behaves as it always did.

use url::Url;

/// Integration features of an instance, from its configuration file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Integrations {
    /// API keys can be created and used.
    pub api_keys: bool,
    /// One-time login links can be created and used.
    pub login_links: bool,
    /// Origins allowed to show the instance in a frame, as validated by
    /// [`frame_ancestor`]. Empty: nobody may, as before.
    pub frame_ancestors: Vec<String>,
    /// Outgoing webhooks can be created and are delivered.
    pub webhooks: bool,
    /// Webhooks may be delivered over plain `http` and to private
    /// addresses. For an operator who delivers inside their own network;
    /// with it, anyone who may create a webhook can make the server call
    /// what only the server reaches.
    pub webhooks_allow_private: bool,
    /// Pauses between the attempts of a delivery, when not the default.
    /// Tests shorten them.
    pub webhook_backoff: Option<Vec<std::time::Duration>>,
}

impl Integrations {
    /// Whether another site may frame this instance at all.
    pub fn framed(&self) -> bool {
        !self.frame_ancestors.is_empty()
    }
}

/// Validates one entry of `frame_ancestors` and returns it as it goes into
/// the `Content-Security-Policy` header: `scheme://host[:port]`.
///
/// `https` only, except `http` for a loopback host (development). No
/// wildcard, path, query, fragment or credentials: a wildcard would let
/// any page of a shared domain frame the instance, and the point of the
/// list is to name who may.
pub fn frame_ancestor(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.contains('*') {
        return Err(format!("{raw}: wildcards are not accepted, list each origin"));
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, ';' | ',' | '\'' | '"')) {
        return Err(format!("{raw}: not an origin"));
    }
    let url = Url::parse(raw).map_err(|_| format!("{raw}: not an origin (expected https://host)"))?;
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(|| format!("{raw}: no host"))?;
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(format!("{raw}: must be https (http is accepted for localhost only)")),
    }
    let bare = url.path() == "/" || url.path().is_empty();
    if !bare
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(format!("{raw}: an origin has no path, query or credentials"));
    }
    Ok(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// Validates a whole `frame_ancestors` list, without duplicates.
pub fn frame_ancestors(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for entry in raw.iter().filter(|e| !e.trim().is_empty()) {
        let origin = frame_ancestor(entry)?;
        if !out.contains(&origin) {
            out.push(origin);
        }
    }
    Ok(out)
}

/// Checks where a login link sends the browser once signed in: a path of
/// this instance, nothing else. Returns it unchanged.
///
/// It must start with one `/`. `//host` and `/\host` are read by browsers
/// as another site, a backslash anywhere is normalised to a slash by
/// some, and control characters (tab, newline) are dropped from URLs
/// before they are parsed, which would turn `/\t/host` into `//host`.
pub fn local_redirect(raw: &str) -> Result<&str, &'static str> {
    if raw.len() > 2000 {
        return Err("redirect is too long");
    }
    let mut chars = raw.chars();
    if chars.next() != Some('/') {
        return Err("redirect must be a path of this instance, starting with /");
    }
    if matches!(chars.next(), Some('/')) {
        return Err("redirect must not start with //");
    }
    if raw.chars().any(|c| c == '\\' || c.is_control() || c.is_whitespace()) {
        return Err("redirect must not contain backslashes, spaces or control characters");
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_ancestors_are_exact_https_origins() {
        assert_eq!(frame_ancestor("https://app.example").unwrap(), "https://app.example");
        assert_eq!(frame_ancestor(" https://App.Example:8443/ ").unwrap(), "https://app.example:8443");
        assert_eq!(frame_ancestor("http://localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(frame_ancestor("http://127.0.0.1:3000").unwrap(), "http://127.0.0.1:3000");
        for bad in [
            "http://app.example",
            "https://*.example",
            "*",
            "https://app.example/path",
            "https://app.example?x=1",
            "https://user:pw@app.example",
            "app.example",
            "https://",
            "'self'",
            "https://app.example; script-src *",
            "https://app.example https://evil.example",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            assert!(frame_ancestor(bad).is_err(), "{bad} was accepted");
        }
        let list = ["https://a.example".to_string(), "https://a.example/".to_string(), " ".to_string()];
        assert_eq!(frame_ancestors(&list).unwrap(), ["https://a.example"]);
        assert!(frame_ancestors(&["https://a.example".into(), "*".into()]).is_err());
    }

    #[test]
    fn a_redirect_is_a_path_of_this_instance() {
        for ok in ["/", "/b/notes/Clients/Martin.md", "/b/x?embed=1", "/search?q=a%20b#top", "/%2F/x"] {
            assert_eq!(local_redirect(ok), Ok(ok));
        }
        for bad in [
            "",
            "b/notes",
            "https://evil.example/",
            "//evil.example",
            "///evil.example",
            "/\\evil.example",
            "\\\\evil.example",
            "/x\\y",
            "/\t/evil.example",
            "/\n/evil.example",
            "/ /evil.example",
            "javascript:alert(1)",
            "/\u{0}",
            " /b",
        ] {
            assert!(local_redirect(bad).is_err(), "{bad:?} was accepted");
        }
        assert!(local_redirect(&format!("/{}", "a".repeat(2001))).is_err());
    }
}
