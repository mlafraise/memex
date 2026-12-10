//! The Twilio Messages API, shared by `twilio_sms` and `twilio_whatsapp`.
//!
//! This is not a provider: it only knows how to authenticate and post one
//! message. What `To` and `From` look like is decided by each provider.

use crate::config::Fields;
use crate::outgoing::Policy;
use crate::{http, NotifyError, ProviderSpec};
use serde_json::Value;

pub(super) const DEFAULT_API_BASE: &str = "https://api.twilio.com";

/// An authenticated Twilio account.
pub(super) struct Account {
    endpoint: url::Url,
    policy: Policy,
    account_sid: String,
    auth_token: String,
    /// The configured sender, exactly as typed by the administrator.
    pub(super) from: String,
}

impl Account {
    /// Reads `account_sid`, `auth_token`, `from` and `api_base`.
    pub(super) fn from_config(
        spec: &ProviderSpec,
        config: &Value,
        policy: Policy,
    ) -> Result<Self, NotifyError> {
        let fields = Fields::new(spec, config)?;
        let account_sid = fields.require("account_sid")?;
        // The SID becomes a path segment.
        if !account_sid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(NotifyError::Config("`account_sid` must only contain letters and digits".into()));
        }
        let base = fields.base_url("api_base", DEFAULT_API_BASE, policy)?;
        let endpoint = format!("{base}/2010-04-01/Accounts/{account_sid}/Messages.json");
        Ok(Account {
            endpoint: http::destination("api_base", &endpoint, policy)?,
            policy,
            account_sid,
            auth_token: fields.require("auth_token")?,
            from: fields.require("from")?,
        })
    }

    /// Posts one message.
    pub(super) async fn send(&self, to: &str, from: &str, body: &str) -> Result<(), NotifyError> {
        let form = [("To", to), ("From", from), ("Body", body)];
        http::post(&self.endpoint, self.policy, |request| {
            request.basic_auth(&self.account_sid, Some(&self.auth_token)).form(&form)
        })
        .await
    }
}
