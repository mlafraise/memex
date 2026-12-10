//! Deliveries to the URL of an outgoing webhook: a URL chosen by a user,
//! requested by the server. Everything here exists so that such a URL
//! cannot be used to reach what only the server can reach.
//!
//! - `https` only, no credentials in the URL;
//! - the host is resolved here, every address it resolves to must pass
//!   the caller's check, and the connection is pinned to the address that
//!   was checked (resolving again at connect time could give another);
//! - redirects are not followed, no ambient proxy is used;
//! - the whole exchange has a short deadline and the response body is
//!   never read.
//!
//! [`Policy::allow_private`] lifts the scheme and address rules, for an
//! instance whose operator delivers inside their own network.

use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

pub const TIMESTAMP_HEADER: &str = "x-memex-timestamp";
pub const SIGNATURE_HEADER: &str = "x-memex-signature";
pub const DELIVERY_HEADER: &str = "x-memex-delivery";
pub const EVENT_HEADER: &str = "x-memex-event";

/// The whole exchange: connecting, sending, the status line.
const TIMEOUT: Duration = Duration::from_secs(10);

/// What a delivery may connect to.
#[derive(Clone, Copy)]
pub struct Policy {
    /// Accept plain `http` and any address. Off unless the operator of
    /// the instance turned it on.
    pub allow_private: bool,
    /// Says whether an address is on the public Internet.
    pub is_public: fn(IpAddr) -> bool,
}

/// One request to make.
pub struct Delivery<'a> {
    pub url: &'a str,
    pub secret: &'a str,
    /// Identifies the delivery across its attempts.
    pub id: &'a str,
    pub event: &'a str,
    pub body: &'a [u8],
    /// Unix time of this attempt, signed with the body.
    pub timestamp: i64,
}

/// `v1=<hex>`: HMAC-SHA256, keyed with the secret, of
/// `<timestamp>.<body>`. Signing the time with the body lets a receiver
/// refuse a captured request replayed later.
pub fn signature(secret: &str, timestamp: i64, body: &[u8]) -> String {
    // HMAC takes a key of any length.
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("v1={}", hex::encode(mac.finalize().into_bytes()))
}

/// Checks what can be checked of a URL without resolving it, and returns
/// it parsed. Run when a webhook is created and again at each delivery.
pub fn check_url(raw: &str, policy: Policy) -> Result<Url, String> {
    if raw.len() > 2000 || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("not a URL".into());
    }
    let url = Url::parse(raw).map_err(|_| "not a URL".to_string())?;
    match url.scheme() {
        "https" => {}
        "http" if policy.allow_private => {}
        _ => return Err("the URL must be https".into()),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the URL must not carry credentials".into());
    }
    if url.fragment().is_some() {
        return Err("the URL must not have a fragment".into());
    }
    let literal = match url.host() {
        Some(url::Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
        Some(url::Host::Domain(name)) if !name.is_empty() => None,
        _ => return Err("the URL has no host".into()),
    };
    if let Some(ip) = literal {
        literal_allowed(ip, policy)?;
    }
    Ok(url)
}

/// A client for one request to `url`, which went through [`check_url`].
///
/// The host is resolved here, once: every address it resolves to must
/// pass the policy, and the client connects to the address that was
/// checked and to nothing else. It follows no redirect and uses no
/// ambient proxy. `Err` holds a short reason that says nothing of what
/// the destination answered.
pub async fn pinned_client(
    url: &Url,
    policy: Policy,
    timeout: Duration,
    user_agent: &str,
) -> Result<reqwest::Client, String> {
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        // Never through an ambient proxy: the address is pinned on purpose.
        .no_proxy()
        .user_agent(user_agent);
    match url.host() {
        Some(url::Host::Domain(_)) => {
            let lookup =
                tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host.as_str(), port)));
            let addrs: Vec<_> = match lookup.await {
                Ok(Ok(addrs)) => addrs.collect(),
                _ => return Err("the host does not resolve".into()),
            };
            // One private address among them is enough to refuse: which one a
            // later connection would pick is not ours to guess.
            if addrs.is_empty() {
                return Err("the host does not resolve".into());
            }
            if !policy.allow_private && !addrs.iter().all(|a| (policy.is_public)(a.ip())) {
                return Err("the host resolves to a private address".into());
            }
            builder = builder.resolve(&host, addrs[0]);
        }
        // A literal address is checked again here, so that a caller that
        // skipped `check_url` still cannot reach a private one.
        Some(url::Host::Ipv4(ip)) => literal_allowed(IpAddr::V4(ip), policy)?,
        Some(url::Host::Ipv6(ip)) => literal_allowed(IpAddr::V6(ip), policy)?,
        None => return Err("the URL has no host".into()),
    }
    builder.build().map_err(|_| "no HTTP client".to_string())
}

fn literal_allowed(ip: IpAddr, policy: Policy) -> Result<(), String> {
    if policy.allow_private || (policy.is_public)(ip) {
        Ok(())
    } else {
        Err("the URL points to a private address".into())
    }
}

/// Sends one delivery and returns the status of the response. `Err` holds
/// a short reason fit for the status column of the webhook; it never
/// holds anything read from the response.
pub async fn deliver(delivery: &Delivery<'_>, policy: Policy) -> Result<u16, String> {
    let url = check_url(delivery.url, policy)?;
    let http = pinned_client(&url, policy, TIMEOUT, "memex-webhook").await?;
    let sent = http
        .post(url)
        .header("content-type", "application/json")
        .header(TIMESTAMP_HEADER, delivery.timestamp.to_string())
        .header(SIGNATURE_HEADER, signature(delivery.secret, delivery.timestamp, delivery.body))
        .header(DELIVERY_HEADER, delivery.id)
        .header(EVENT_HEADER, delivery.event)
        .body(delivery.body.to_vec())
        .send()
        .await;
    match sent {
        // The body is dropped unread: nothing a receiver answers is kept,
        // shown or waited for.
        Ok(response) => Ok(response.status().as_u16()),
        Err(e) if e.is_timeout() => Err("timeout".into()),
        Err(e) if e.is_connect() => Err("connection failed".into()),
        Err(_) => Err("request failed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public(ip: IpAddr) -> bool {
        !ip.is_loopback() && ip != IpAddr::from([10, 0, 0, 1]) && ip != IpAddr::from([169, 254, 169, 254])
    }
    const STRICT: Policy = Policy { allow_private: false, is_public: public };
    const OPEN: Policy = Policy { allow_private: true, is_public: public };

    #[test]
    fn urls_are_https_without_credentials_and_never_a_private_literal() {
        assert!(check_url("https://hooks.example/in?x=1", STRICT).is_ok());
        for bad in [
            "http://hooks.example/in",
            "ftp://hooks.example/in",
            "file:///etc/passwd",
            "https://user:pw@hooks.example/",
            "https://hooks.example/#frag",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://10.0.0.1:8443/",
            "https://169.254.169.254/latest/meta-data/",
            "https://hooks.example/a b",
            "not a url",
        ] {
            assert!(check_url(bad, STRICT).is_err(), "{bad}");
        }
        assert!(check_url("http://127.0.0.1:9000/in", OPEN).is_ok());
        assert!(check_url("ftp://127.0.0.1/", OPEN).is_err());
    }

    #[test]
    fn the_signature_covers_the_time_and_the_body() {
        let s = signature("secret", 1700000000, b"{}");
        assert!(s.starts_with("v1=") && s.len() == 3 + 64);
        assert_eq!(s, signature("secret", 1700000000, b"{}"));
        assert_ne!(s, signature("secret", 1700000001, b"{}"));
        assert_ne!(s, signature("secret", 1700000000, b"{ }"));
        assert_ne!(s, signature("other", 1700000000, b"{}"));
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_this_machine_is_refused_before_any_connection() {
        let d = Delivery {
            url: "https://localhost:1/in",
            secret: "s",
            id: "d",
            event: "note.created",
            body: b"{}",
            timestamp: 1,
        };
        assert_eq!(deliver(&d, STRICT).await.unwrap_err(), "the host resolves to a private address");
    }
}
