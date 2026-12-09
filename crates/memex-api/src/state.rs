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
        }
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
            link_limiter: RateLimiter::new(120, Duration::from_secs(60)),
            outbox: Default::default(),
            feed_waiters: Arc::new(tokio::sync::Semaphore::new(crate::routes::brains::FEED_WAITERS)),
            login_limiter: RateLimiter::new(10, Duration::from_secs(300)),
            login_known: KnownAddresses::default(),
            signup_limiter: RateLimiter::new(20, Duration::from_secs(3600)),
            register_limiter: RateLimiter::new(30, Duration::from_secs(3600)),
            verify_limiter: RateLimiter::new(3, Duration::from_secs(3600)),
            share_limiter: RateLimiter::new(30, Duration::from_secs(3600)),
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

    /// Client address, for rate limiting. Behind a trusted proxy this is the
    /// right-most `X-Forwarded-For` entry — the one our own proxy appended.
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
                return ip.to_string();
            }
        }
        peer.map(|p| p.to_string()).unwrap_or_else(|| "unknown".into())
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
