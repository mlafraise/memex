//! Server configuration file (`/etc/memex/config.toml`).
//!
//! Only what is needed to *start* the server lives here; everything else is
//! stored in the database and edited from the app.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/memex/config.toml";
pub const DEFAULT_DATA_DIR: &str = "/var/lib/memex";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Where the database, brains, history and search index are stored.
    pub data_dir: PathBuf,
    /// Address the HTTP server binds to.
    pub listen: SocketAddr,
    /// Public base URL (`https://brain.example.com`). Left empty in quick
    /// tunnel mode, where it is discovered at runtime.
    pub public_url: String,
    /// Trust `X-Forwarded-*` headers (set when behind nginx, Apache or a tunnel).
    pub trusted_proxy: bool,
    /// API keys can be created and used (see `docs/integrations.md`).
    /// Like the settings below, off unless set, and not written to the
    /// file while off.
    #[serde(skip_serializing_if = "is_false")]
    pub api_keys: bool,
    /// One-time login links can be created and used.
    #[serde(skip_serializing_if = "is_false")]
    pub login_links: bool,
    /// Origins (`https://app.example`) allowed to show this instance in a
    /// frame. Empty: nobody may.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub frame_ancestors: Vec<String>,
    /// Outgoing webhooks can be created and are delivered.
    #[serde(skip_serializing_if = "is_false")]
    pub webhooks: bool,
    /// Webhooks may be delivered over plain `http` and to private
    /// addresses. Leave off unless every account is trusted with the
    /// network the server is on.
    #[serde(skip_serializing_if = "is_false")]
    pub webhooks_allow_private: bool,
    /// Notification channels (webhook, Telegram, e-mail APIs…) may send
    /// over plain `http` and to private addresses. For a destination on
    /// the server's own network; with it, an administrator of the
    /// instance can make the server call what only the server reaches.
    /// SMTP relays are not concerned: they may always be private.
    #[serde(skip_serializing_if = "is_false")]
    pub notify_allow_private: bool,
    pub tls: TlsConfig,
    pub tunnel: TunnelConfig,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TlsConfig {
    pub mode: TlsMode,
    /// Domain to request a certificate for (ACME mode).
    pub domain: String,
    /// Contact e-mail given to the certificate authority.
    pub email: String,
    /// Use the Let's Encrypt staging environment (for tests).
    pub staging: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    /// Plain HTTP (direct, or TLS is terminated by a reverse proxy or tunnel).
    #[default]
    Off,
    /// Built-in HTTPS with automatic Let's Encrypt certificates.
    Acme,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TunnelConfig {
    pub mode: TunnelMode,
    /// Token of a named Cloudflare tunnel (permanent mode).
    pub token: String,
    /// Path to the `cloudflared` binary.
    pub cloudflared: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TunnelMode {
    #[default]
    Off,
    /// Cloudflare Quick Tunnel: no account, the URL changes at every start.
    Quick,
    /// Named Cloudflare tunnel with a stable hostname.
    Named,
}

static ACTIVE_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Records which configuration file this process was started with
/// (`memex serve --config …`). Only the first call has an effect.
pub fn set_active_path(path: &Path) {
    let _ = ACTIVE_PATH.set(path.to_path_buf());
}

/// The configuration file this process was started with, when it exists.
/// Used to include it in automatic backups.
pub fn active_path() -> Option<PathBuf> {
    ACTIVE_PATH.get().filter(|p| p.exists()).cloned()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            listen: SocketAddr::from(([127, 0, 0, 1], 8787)),
            public_url: String::new(),
            trusted_proxy: false,
            api_keys: false,
            login_links: false,
            frame_ancestors: Vec::new(),
            webhooks: false,
            webhooks_allow_private: false,
            notify_allow_private: false,
            tls: TlsConfig::default(),
            tunnel: TunnelConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read configuration file {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("invalid configuration file {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    /// The integration features this file turns on, checked: a list of
    /// frame ancestors that is not made of plain origins stops the server
    /// from starting rather than being half applied.
    pub fn integrations(&self) -> Result<memex_api::Integrations> {
        let frame_ancestors = memex_api::integrations::frame_ancestors(&self.frame_ancestors)
            .map_err(|why| anyhow::anyhow!("frame_ancestors: {why}"))?;
        Ok(memex_api::Integrations {
            api_keys: self.api_keys,
            login_links: self.login_links,
            frame_ancestors,
            webhooks: self.webhooks,
            webhooks_allow_private: self.webhooks_allow_private,
            webhook_backoff: None,
        })
    }

    /// The URL to show when no public URL is configured.
    pub fn local_url(&self) -> String {
        let scheme = if self.tls.mode == TlsMode::Acme { "https" } else { "http" };
        format!("{scheme}://{}", self.listen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let c: Config = toml::from_str("listen = \"0.0.0.0:80\"\n[tunnel]\nmode = \"quick\"\n").unwrap();
        assert_eq!(c.tunnel.mode, TunnelMode::Quick);
        assert_eq!(c.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
        // Integration features are off, and a file that never mentioned
        // them is written back without them.
        assert_eq!(c.integrations().unwrap(), memex_api::Integrations::default());
        assert!(!c.notify_allow_private);
        for key in ["api_keys", "login_links", "frame_ancestors", "webhooks", "notify_allow_private"] {
            assert!(!text.contains(key), "{text}");
        }
    }

    #[test]
    fn integrations_are_read_and_checked() {
        let c: Config = toml::from_str(
            "api_keys = true\nlogin_links = true\nwebhooks = true\nframe_ancestors = [\"https://app.example/\"]\n\
             [tls]\nmode = \"off\"\n",
        )
        .unwrap();
        let on = c.integrations().unwrap();
        assert!(on.api_keys && on.login_links && on.webhooks && !on.webhooks_allow_private);
        assert_eq!(on.frame_ancestors, ["https://app.example"]);
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
        let private: Config = toml::from_str("notify_allow_private = true\n").unwrap();
        assert!(private.notify_allow_private && !private.webhooks_allow_private);
        assert!(toml::to_string_pretty(&private).unwrap().contains("notify_allow_private = true"));
        let bad: Config = toml::from_str("frame_ancestors = [\"*\"]\n").unwrap();
        assert!(bad.integrations().is_err());
        let bad: Config = toml::from_str("frame_ancestors = [\"http://app.example\"]\n").unwrap();
        assert!(bad.integrations().is_err());
    }
}
