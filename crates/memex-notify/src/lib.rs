//! Notification channels for Memex: e-mail, Telegram, SMS, WhatsApp, webhooks.
//!
//! This crate knows nothing about the database. The caller decides *who* gets
//! *which* event on *which* channel, then:
//!
//! 1. renders a translated [`Message`] with [`render`];
//! 2. builds a [`Channel`] from the stored provider configuration with
//!    [`build`];
//! 3. calls [`Channel::send`] with the recipient's address.
//!
//! ```no_run
//! # async fn demo() -> Result<(), memex_notify::NotifyError> {
//! use std::collections::HashMap;
//! use memex_notify::{build, render, Event};
//!
//! let config = serde_json::json!({ "bot_token": "123:abc" });
//! // What channels may connect to: public addresses over `https`, unless
//! // the operator of the instance allowed private destinations.
//! let policy = memex_notify::outgoing::Policy { allow_private: false, is_public: |ip| !ip.is_loopback() };
//! let channel = build("telegram", &config, policy)?;
//! let params = HashMap::from([("instance".to_string(), "brain.example.org".to_string())]);
//! channel.send("123456789", &render(Event::Test, "fr", &params)).await?;
//! # Ok(()) }
//! ```
//!
//! Adding a provider means adding one file under `src/providers/`; see
//! [`providers`](mod@providers).

mod address;
mod config;
mod event;
mod http;
pub mod outgoing;
pub mod providers;
mod spec;
#[cfg(test)]
mod test_support;

pub use address::validate_address;
pub use config::{merge_config, redact_config, secrets_to_confirm};
pub use event::{render, Event};
pub use providers::{build, provider, providers};
pub use spec::{AddressKind, FieldKind, FieldSpec, ProviderSpec};

use async_trait::async_trait;

/// A notification that is already rendered and translated.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    /// Short title: the e-mail subject, the first line of a chat message.
    pub subject: String,
    /// Plain-text body. It may already contain the action link.
    pub text: String,
    /// Optional HTML body, used by e-mail providers only.
    pub html: Option<String>,
    /// Link the recipient is expected to open, if any.
    pub action_url: Option<String>,
    /// Label of the button that opens [`Message::action_url`].
    pub action_label: Option<String>,
    /// Event this message was rendered for, when known. Only the `json`
    /// webhook format exposes it.
    #[serde(default)]
    pub event: Option<Event>,
}

impl Message {
    /// Body for channels without a subject line (SMS, chat): subject, blank
    /// line, text, and the action link exactly once.
    pub fn plain(&self) -> String {
        let body = self.text_with_link();
        match (self.subject.trim().is_empty(), body.is_empty()) {
            (true, _) => body,
            (false, true) => self.subject.trim().to_string(),
            (false, false) => format!("{}\n\n{body}", self.subject.trim()),
        }
    }

    /// The plain-text body, with the action link appended when the text does
    /// not already contain it.
    pub fn text_with_link(&self) -> String {
        let text = self.text.trim();
        match self.action_url.as_deref().map(str::trim) {
            Some(url) if !url.is_empty() && !text.contains(url) => {
                if text.is_empty() {
                    url.to_string()
                } else {
                    format!("{text}\n\n{url}")
                }
            }
            _ => text.to_string(),
        }
    }
}

/// Why a notification could not be sent.
#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    /// The provider configuration is missing a field or has an invalid value.
    #[error("invalid channel configuration: {0}")]
    Config(String),
    /// The recipient address is not valid for this channel.
    #[error("invalid recipient address: {0}")]
    Address(String),
    /// The destination is one this instance does not send to: a private
    /// address, or a host that does not resolve.
    #[error("the destination is refused: {0}")]
    Destination(String),
    /// The provider could not be reached (DNS, TLS, timeout, ...).
    #[error("could not reach the provider: {0}")]
    Transport(String),
    /// The provider answered with an error.
    #[error("the provider answered with status {status}: {body}")]
    Provider {
        /// HTTP status, or SMTP reply code.
        status: u16,
        /// Start of the provider's answer, for diagnostics.
        body: String,
    },
}

impl NotifyError {
    /// The error as it may be shown to whoever asked for the message,
    /// through the API: what this instance decided or observed, and of
    /// what the destination answered only the status code. The answer
    /// itself stays in [`NotifyError::Provider`], for the server log.
    pub fn public_reason(&self) -> String {
        match self {
            NotifyError::Config(_) | NotifyError::Address(_) | NotifyError::Destination(_) => {
                self.to_string()
            }
            NotifyError::Transport(_) => "could not reach the provider".to_string(),
            NotifyError::Provider { status, .. } => format!("the provider answered with status {status}"),
        }
    }
}

/// A configured way to deliver a [`Message`].
///
/// Implementations are cheap to keep around and safe to share between tasks.
#[async_trait]
pub trait Channel: Send + Sync {
    /// Identifier of the provider, e.g. `"smtp"`.
    fn kind(&self) -> &'static str;

    /// Sends `message` to `to`. The meaning of `to` depends on the provider's
    /// [`AddressKind`]; providers with [`AddressKind::None`] ignore it.
    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError>;
}
