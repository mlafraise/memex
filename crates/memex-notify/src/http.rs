//! Helpers shared by the HTTP providers.

use crate::outgoing::{self, Policy};
use crate::NotifyError;
use std::time::Duration;

/// Every provider call is bounded by this timeout.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(15);

/// How much of a provider's error answer is kept.
const MAX_BODY_CHARS: usize = 500;

/// Checks, without resolving anything, that `raw` is a URL this instance
/// may send to: `https`, no credentials, no private literal address,
/// unless the policy allows private destinations. `name` is the field the
/// URL comes from.
pub(crate) fn destination(name: &str, raw: &str, policy: Policy) -> Result<url::Url, NotifyError> {
    outgoing::check_url(raw.trim(), policy).map_err(|e| NotifyError::Config(format!("`{name}`: {e}")))
}

/// Posts to `url` and maps any non-2xx answer to [`NotifyError::Provider`].
///
/// Every request goes through the same guard as outgoing webhooks: the
/// host is resolved once, every address must pass `policy`, the
/// connection is pinned to the checked address, and neither redirects nor
/// an ambient proxy are followed. Requests carry credentials, and where
/// they go is typed in by an administrator.
pub(crate) async fn post(
    url: &url::Url,
    policy: Policy,
    prepare: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
) -> Result<(), NotifyError> {
    let user_agent = concat!("Memex/", env!("CARGO_PKG_VERSION"));
    let client =
        outgoing::pinned_client(url, policy, TIMEOUT, user_agent).await.map_err(NotifyError::Destination)?;
    // URLs can embed credentials (Telegram bot token, webhook URLs): they
    // must never end up in an error message.
    let response = prepare(client.post(url.clone()))
        .send()
        .await
        .map_err(|e| NotifyError::Transport(e.without_url().to_string()))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    Err(NotifyError::Provider { status: status.as_u16(), body: truncate(&body) })
}

/// Shortens a provider answer to something that fits in a log line.
pub(crate) fn truncate(body: &str) -> String {
    let body = body.trim();
    match body.char_indices().nth(MAX_BODY_CHARS) {
        Some((end, _)) => format!("{}…", &body[..end]),
        None => body.to_string(),
    }
}

/// Validates the base URL of an API and returns it without its trailing
/// slash, so paths can be appended with `format!("{base}/path")`.
pub(crate) fn base_url(name: &str, raw: &str, policy: Policy) -> Result<String, NotifyError> {
    let url = destination(name, raw, policy)?;
    if url.query().is_some() {
        return Err(NotifyError::Config(format!("`{name}`: must not contain a query string")));
    }
    Ok(raw.trim().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{OPEN, STRICT};

    #[test]
    fn base_urls() {
        assert_eq!(base_url("f", " https://api.example.org/ ", STRICT).unwrap(), "https://api.example.org");
        assert_eq!(base_url("f", "http://127.0.0.1:8080/v1", OPEN).unwrap(), "http://127.0.0.1:8080/v1");
        for bad in ["ftp://example.org", "example.org", "https://example.org/?a=1"] {
            assert!(base_url("f", bad, OPEN).is_err(), "{bad}");
        }
    }

    #[test]
    fn destinations_are_public_https_unless_the_operator_opted_out() {
        for refused in [
            "http://api.example.org",
            "http://127.0.0.1:8080/v1",
            "https://127.0.0.1/v1",
            "https://10.0.0.1/",
            "https://[::1]/",
            "https://user:pw@api.example.org",
        ] {
            let error = base_url("api_base", refused, STRICT).unwrap_err();
            assert!(matches!(&error, NotifyError::Config(why) if why.starts_with("`api_base`")), "{refused}");
        }
        assert!(base_url("api_base", "http://10.0.0.1:8080", OPEN).is_ok());
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_this_machine_is_refused_before_any_connection() {
        let url = destination("url", "https://localhost:1/hook", STRICT).unwrap();
        let error = post(&url, STRICT, |request| request).await.unwrap_err();
        assert!(
            matches!(&error, NotifyError::Destination(why) if why == "the host resolves to a private address"),
            "{error:?}"
        );
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate("  short  "), "short");
        let long = "é".repeat(600);
        let cut = truncate(&long);
        assert_eq!(cut.chars().count(), MAX_BODY_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
