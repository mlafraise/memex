use crate::error::{ApiError, ApiResult};
use crate::hooks::UpdateController;
use axum::http::HeaderMap;
use memex_auth::oauth::FetchPolicy;
use memex_auth::{KnownAddresses, RateLimiter};
use memex_core::{Error, Result};
use memex_service::Service;
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Everything the server needs besides the service itself.
pub struct ApiOptions {
    /// Public base URL from the configuration file; empty when unknown.
    pub public_url: String,
    /// Trust `X-Forwarded-*` headers (behind a reverse proxy or tunnel).
    pub trusted_proxy: bool,
    pub updater: Arc<dyn UpdateController>,
    pub oauth_fetch_policy: FetchPolicy,
    /// Set when this API is the local instance embedded in the desktop app.
    pub desktop: Option<DesktopMode>,
    /// Integration features; all off by default.
    pub integrations: crate::integrations::Integrations,
    /// Notification channels may send over plain `http` and to private
    /// addresses. From the configuration file only, never a setting of the
    /// app: with it, an administrator can make the server call what only
    /// the server reaches.
    pub notify_allow_private: bool,
}

/// How the local instance of the desktop app differs from a server: its
/// single account mirrors one on a remote server, or belongs to nobody
/// but this device (Local mode).
#[derive(Clone, Default)]
pub struct DesktopMode {
    /// Whether the app is currently connected to an account on a server.
    pub connected: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the app runs in Local mode: no server, notes on this
    /// device only.
    pub local: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for ApiOptions {
    fn default() -> Self {
        ApiOptions {
            public_url: String::new(),
            trusted_proxy: false,
            updater: Arc::new(crate::hooks::NoUpdates),
            oauth_fetch_policy: FetchPolicy::default(),
            desktop: None,
            integrations: Default::default(),
            notify_allow_private: false,
        }
    }
}

/// Messages a single client address may have sent, per hour, to addresses
/// that have no account (a folder shared by e-mail with a stranger).
pub const STRANGER_MAILS_PER_ADDRESS: usize = 20;
/// The same, for the whole instance.
pub const STRANGER_MAILS_PER_INSTANCE: usize = 100;

/// The key a client address is counted under by the rate limiters.
///
/// An IPv6 client is counted by its `/64`: that prefix is what one
/// subscriber is given, and counting whole addresses would hand them 2^64
/// buckets. An IPv4 address written as IPv6 (`::ffff:a.b.c.d`) counts as
/// the IPv4 address it is. What is not an address is kept as it came.
pub fn rate_key(address: &str) -> String {
    match address.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let prefix = u128::from(v6) & (u128::MAX << 64);
                format!("{}/64", std::net::Ipv6Addr::from(prefix))
            }
        },
        Err(_) => address.trim().to_string(),
    }
}

pub struct Inner {
    pub svc: Arc<Service>,
    public_url: RwLock<String>,
    pub trusted_proxy: bool,
    pub updater: Arc<dyn UpdateController>,
    pub oauth_fetch_policy: FetchPolicy,
    pub desktop: Option<DesktopMode>,
    pub integrations: crate::integrations::Integrations,
    /// See [`ApiOptions::notify_allow_private`].
    pub notify_allow_private: bool,
    /// Login links created, per account that creates them.
    pub link_limiter: RateLimiter,
    /// Deliveries to outgoing webhooks.
    pub outbox: crate::webhooks::Outbox,
    /// Requests waiting on the change feed (`?wait=`).
    pub feed_waiters: Arc<tokio::sync::Semaphore>,
    /// Failed sign-ins, per client address and per account. Its own limit
    /// only bounds the first-time setup; those of sign-ins are settings
    /// (see [`crate::admin::login_limits`]).
    pub login_limiter: RateLimiter,
    /// Where each account was lately signed in from.
    pub login_known: KnownAddresses,
    pub signup_limiter: RateLimiter,
    pub register_limiter: RateLimiter,
    /// Confirmation links sent again, per address they go to.
    pub verify_limiter: RateLimiter,
    /// Folders shared by e-mail address, per account that shares.
    pub share_limiter: RateLimiter,
    /// Messages sent to addresses that have no account, per client address
    /// and for the whole instance.
    pub stranger_mail_limiter: RateLimiter,
    pub channels: crate::notifier::ChannelCache,
    /// The sockets of the event stream.
    pub(crate) events: crate::hub::EventHub,
}

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(svc: Arc<Service>, options: ApiOptions) -> AppState {
        AppState(Arc::new(Inner {
            svc,
            public_url: RwLock::new(options.public_url.trim_end_matches('/').to_string()),
            trusted_proxy: options.trusted_proxy,
            updater: options.updater,
            oauth_fetch_policy: options.oauth_fetch_policy,
            desktop: options.desktop,
            integrations: options.integrations,
            notify_allow_private: options.notify_allow_private,
            link_limiter: RateLimiter::new(120, Duration::from_secs(60)),
            outbox: Default::default(),
            feed_waiters: Arc::new(tokio::sync::Semaphore::new(crate::routes::brains::FEED_WAITERS)),
            login_limiter: RateLimiter::new(10, Duration::from_secs(300)),
            login_known: KnownAddresses::default(),
            signup_limiter: RateLimiter::new(20, Duration::from_secs(3600)),
            register_limiter: RateLimiter::new(30, Duration::from_secs(3600)),
            verify_limiter: RateLimiter::new(3, Duration::from_secs(3600)),
            share_limiter: RateLimiter::new(30, Duration::from_secs(3600)),
            stranger_mail_limiter: RateLimiter::new(STRANGER_MAILS_PER_ADDRESS, Duration::from_secs(3600)),
            channels: Default::default(),
            events: Default::default(),
        }))
    }

    /// The configured public URL, if any (no trailing slash).
    pub fn public_url(&self) -> String {
        self.public_url.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Changes the public URL at runtime (quick tunnel) and tells clients.
    pub fn set_public_url(&self, url: &str) {
        let url = url.trim_end_matches('/').to_string();
        *self.public_url.write().unwrap_or_else(|p| p.into_inner()) = url.clone();
        let _ = self.svc.store.set_setting("public_url", &url);
        self.svc.emit(memex_service::Event::PublicUrl { url });
    }

    /// Tells the people whose list of brains or of members depends on the
    /// account of `user_id` to read it again.
    pub async fn tell_people_around(&self, user_id: &str) {
        let id = user_id.to_string();
        let event = match self.run(move |svc| svc.people_around(&id)).await {
            Ok(users) => memex_service::Event::brains_changed_for(users),
            // Too many people told is harmless; someone not told is not.
            Err(_) => memex_service::Event::brains_changed(),
        };
        self.svc.emit(event);
    }

    /// Base URL to use in links and OAuth metadata for this request: the
    /// configured public URL, else what the request itself was addressed to.
    pub fn base_url(&self, headers: &HeaderMap) -> String {
        let configured = self.public_url();
        if !configured.is_empty() {
            return configured;
        }
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let (mut scheme, mut host) =
            ("http".to_string(), header("host").unwrap_or_else(|| "localhost".into()));
        if self.trusted_proxy {
            if let Some(p) = header("x-forwarded-proto") {
                scheme = p.split(',').next().unwrap_or("http").trim().to_string();
            }
            if let Some(h) = header("x-forwarded-host") {
                host = h.split(',').next().unwrap_or("").trim().to_string();
            }
        }
        format!("{scheme}://{host}")
    }

    /// Client address, for rate limiting, as the key it is counted under
    /// (see [`rate_key`]). Behind a trusted proxy this is the right-most
    /// `X-Forwarded-For` entry — the one our own proxy appended.
    /// Headers a client can set freely (`X-Real-IP`, `CF-Connecting-IP`, the
    /// left side of `X-Forwarded-For`) are never used: they would let anyone
    /// pick their own rate-limit bucket.
    pub fn client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
        if self.trusted_proxy {
            let forwarded = headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .map(str::trim)
                .rfind(|s| !s.is_empty());
            if let Some(ip) = forwarded {
                return rate_key(ip);
            }
        }
        peer.map(|p| rate_key(&p.to_string())).unwrap_or_else(|| "unknown".into())
    }

    /// Records one message about to leave for an address that has no
    /// account, asked for from the client address `ip`. False when that
    /// address, or the instance as a whole, has sent its share for the
    /// hour: the message must then not be sent.
    ///
    /// Such a message goes to someone who never asked for anything from
    /// this instance; the limit of the account that shares does not hold
    /// against someone who opens accounts as needed.
    pub fn may_mail_stranger(&self, ip: &str) -> bool {
        let hour = Duration::from_secs(3600);
        let Some(taken) = self.stranger_mail_limiter.take("instance", STRANGER_MAILS_PER_INSTANCE, hour)
        else {
            return false;
        };
        if self.stranger_mail_limiter.check(&format!("address:{ip}")) {
            return true;
        }
        // Refused for this address: the instance has sent nothing.
        self.stranger_mail_limiter.give_back("instance", taken);
        false
    }

    /// What notification channels may connect to on this instance.
    pub fn notify_policy(&self) -> memex_notify::outgoing::Policy {
        crate::admin::notify_policy(self.notify_allow_private)
    }

    /// Whether answers to this request are told to be remembered as
    /// HTTPS-only (`Strict-Transport-Security`): the instance is reached
    /// over HTTPS, and this request was. Never for the local server of
    /// the desktop app, which has no certificate to be held to.
    pub fn hsts(&self, headers: &HeaderMap) -> bool {
        if self.desktop.is_some() || !self.public_url().starts_with("https://") {
            return false;
        }
        // A proxy we trust says how the request reached it; without one,
        // the public URL is all there is to go by (built-in TLS, or a
        // proxy in front that only speaks HTTPS to the outside).
        let forwarded = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok());
        match (self.trusted_proxy, forwarded) {
            (true, Some(proto)) => proto.split(',').next_back().unwrap_or("").trim() == "https",
            _ => true,
        }
    }

    /// Was this request made over HTTPS, as far as we can tell?
    pub fn is_https(&self, headers: &HeaderMap) -> bool {
        if self.public_url().starts_with("https://") {
            return true;
        }
        self.trusted_proxy
            && headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.split(',').next_back().unwrap_or("").trim() == "https")
                .unwrap_or(false)
    }

    /// Runs blocking service code off the async executor.
    pub async fn run<T, F>(&self, f: F) -> ApiResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Service) -> Result<T> + Send + 'static,
    {
        let svc = self.svc.clone();
        tokio::task::spawn_blocking(move || f(&svc))
            .await
            .map_err(|e| ApiError(Error::internal(format!("task failed: {e}"))))?
            .map_err(ApiError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(options: ApiOptions) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let svc = Arc::new(Service::open(dir.path()).unwrap());
        (dir, AppState::new(svc, options))
    }

    #[test]
    fn ipv6_clients_are_counted_by_their_64() {
        assert_eq!(rate_key("203.0.113.7"), "203.0.113.7");
        assert_eq!(rate_key("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(rate_key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"), "2001:db8:1:2::/64");
        assert_eq!(rate_key("2001:db8:1:2::1"), rate_key("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_ne!(rate_key("2001:db8:1:2::1"), rate_key("2001:db8:1:3::1"));
        assert_eq!(rate_key("::1"), "::/64");
        assert_eq!(rate_key(" unknown "), "unknown");
    }

    #[test]
    fn the_client_address_of_a_request_is_its_rate_key() {
        let (_dir, direct) = state(ApiOptions::default());
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "2001:db8:9:9::9".parse().unwrap());
        let peer: IpAddr = "2001:db8:1:2:3:4:5:6".parse().unwrap();
        assert_eq!(direct.client_ip(&headers, Some(peer)), "2001:db8:1:2::/64");
        assert_eq!(direct.client_ip(&headers, Some("::ffff:192.0.2.4".parse().unwrap())), "192.0.2.4");
        assert_eq!(direct.client_ip(&headers, None), "unknown");

        let (_dir, proxied) = state(ApiOptions { trusted_proxy: true, ..Default::default() });
        assert_eq!(proxied.client_ip(&headers, Some(peer)), "2001:db8:9:9::/64");
        headers.insert("x-forwarded-for", "198.51.100.1, 2001:db8:7:7:1:2:3:4".parse().unwrap());
        assert_eq!(proxied.client_ip(&headers, Some(peer)), "2001:db8:7:7::/64");
        // Two addresses of one /64 share a limit.
        let limiter = RateLimiter::new(1, Duration::from_secs(60));
        assert!(limiter.check(&proxied.client_ip(&headers, None)));
        headers.insert("x-forwarded-for", "2001:db8:7:7:ffff::1".parse().unwrap());
        assert!(!limiter.check(&proxied.client_ip(&headers, None)));
    }

    #[test]
    fn mails_to_strangers_are_capped_per_address_and_for_the_instance() {
        let (_dir, state) = state(ApiOptions::default());
        for _ in 0..STRANGER_MAILS_PER_ADDRESS {
            assert!(state.may_mail_stranger("192.0.2.1"));
        }
        assert!(!state.may_mail_stranger("192.0.2.1"), "one address is over its share");
        assert!(state.may_mail_stranger("192.0.2.2"), "another is not");
        // A refusal for one address takes nothing from the instance.
        let mut sent = STRANGER_MAILS_PER_ADDRESS + 1;
        let mut address = 10;
        while sent < STRANGER_MAILS_PER_INSTANCE {
            assert!(state.may_mail_stranger(&format!("192.0.2.{address}")), "{sent} sent");
            assert!(!state.may_mail_stranger("192.0.2.1"));
            sent += 1;
            address += 1;
        }
        assert!(!state.may_mail_stranger("198.51.100.200"), "the instance is over its share");
    }

    #[test]
    fn hsts_is_for_https_instances_only() {
        let https = || ApiOptions { public_url: "https://brain.example.org".into(), ..Default::default() };
        let mut forwarded_http = HeaderMap::new();
        forwarded_http.insert("x-forwarded-proto", "http".parse().unwrap());
        let mut forwarded_https = HeaderMap::new();
        forwarded_https.insert("x-forwarded-proto", "https".parse().unwrap());

        let (_dir, plain) = state(ApiOptions::default());
        assert!(!plain.hsts(&HeaderMap::new()));
        plain.set_public_url("http://192.0.2.1:8787");
        assert!(!plain.hsts(&forwarded_https), "a client cannot ask for it");

        let (_dir, tls) = state(https());
        assert!(tls.hsts(&HeaderMap::new()));
        assert!(tls.hsts(&forwarded_http), "the header is not trusted here");

        let (_dir, proxied) = state(ApiOptions { trusted_proxy: true, ..https() });
        assert!(proxied.hsts(&forwarded_https));
        assert!(proxied.hsts(&HeaderMap::new()));
        assert!(!proxied.hsts(&forwarded_http));

        let (_dir, desktop) = state(ApiOptions { desktop: Some(Default::default()), ..https() });
        assert!(!desktop.hsts(&HeaderMap::new()));
    }
}
