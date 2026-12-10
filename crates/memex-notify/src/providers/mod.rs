//! The providers shipped with Memex, and their registry.
//!
//! # Adding a provider
//!
//! One provider is one file in this directory:
//!
//! 1. **Create `src/providers/<kind>.rs`** with two public items: a
//!    `SPEC: ProviderSpec` constant (identifier, address kind, configuration
//!    fields) and a `build(config) -> Result<Box<dyn Channel>, NotifyError>`
//!    function that validates the configuration and returns a type
//!    implementing [`Channel`]. `telegram.rs` is a good model for an HTTP API.
//! 2. **Register it** below: one `pub mod` line and one line in `REGISTRY`.
//! 3. **Add the labels** `notify-provider-<kind>` and any new
//!    `notify-field-<name>` to `locales/*/notify.ftl`, and document the
//!    provider in `docs/notifications.md`.
//!
//! Tests live in the provider's file and run against the local mock server of
//! `test_support`; give every provider an `api_base` (or `url`) field so they
//! never need the network.

pub mod resend;
pub mod smtp;
pub mod telegram;
mod twilio_common;
pub mod twilio_sms;
pub mod twilio_whatsapp;
pub mod webhook;

use crate::outgoing::Policy;
use crate::{Channel, NotifyError, ProviderSpec};
use serde_json::Value;

/// Validates a configuration and returns the channel it describes.
type Builder = fn(&Value, Policy) -> Result<Box<dyn Channel>, NotifyError>;

/// Every provider, in the order shown in the admin UI.
const REGISTRY: &[(ProviderSpec, Builder)] = &[
    (smtp::SPEC, smtp::build),
    (resend::SPEC, resend::build),
    (telegram::SPEC, telegram::build),
    (twilio_sms::SPEC, twilio_sms::build),
    (twilio_whatsapp::SPEC, twilio_whatsapp::build),
    (webhook::SPEC, webhook::build),
];

/// Specifications of every provider, in a stable display order.
pub fn providers() -> Vec<ProviderSpec> {
    REGISTRY.iter().map(|(spec, _)| *spec).collect()
}

/// Specification of the provider identified by `kind`.
pub fn provider(kind: &str) -> Option<ProviderSpec> {
    REGISTRY.iter().map(|(spec, _)| *spec).find(|spec| spec.kind == kind)
}

/// Validates `config` and builds the channel of the provider `kind`.
///
/// `policy` says what the channel may connect to; HTTP providers refuse a
/// destination it does not allow, here when it shows in the URL and again
/// at each message once the host is resolved.
///
/// Nothing is sent: an unknown kind, a missing field or an invalid value is
/// reported as [`NotifyError::Config`].
pub fn build(kind: &str, config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let (_, builder) = REGISTRY
        .iter()
        .find(|(spec, _)| spec.kind == kind)
        .ok_or_else(|| NotifyError::Config(format!("unknown provider `{kind}`")))?;
    builder(config, policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{OPEN, STRICT};
    use crate::{AddressKind, Event, FieldKind};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn registry_is_stable_and_consistent() {
        let kinds: Vec<_> = providers().iter().map(|p| p.kind).collect();
        assert_eq!(kinds, ["smtp", "resend", "telegram", "twilio_sms", "twilio_whatsapp", "webhook"]);
        for spec in providers() {
            assert_eq!(provider(spec.kind), Some(spec));
            let names: HashSet<_> = spec.fields.iter().map(|f| f.name).collect();
            assert_eq!(names.len(), spec.fields.len(), "{}: duplicate field", spec.kind);
            for field in spec.fields {
                assert_eq!(field.secret, field.kind == FieldKind::Password, "{}.{}", spec.kind, field.name);
                assert!(!field.name.ends_with("_set"), "{}.{} clashes with redaction", spec.kind, field.name);
            }
        }
        assert_eq!(provider("nope"), None);
    }

    #[test]
    fn specs_serialize_for_the_admin_ui() {
        let spec = serde_json::to_value(provider("telegram").unwrap()).unwrap();
        assert_eq!(spec["kind"], "telegram");
        assert_eq!(spec["address"], "telegram");
        assert_eq!(spec["fields"][0]["name"], "bot_token");
        assert_eq!(spec["fields"][0]["kind"], "password");
        assert_eq!(spec["fields"][0]["secret"], true);
        assert_eq!(serde_json::to_value(AddressKind::None).unwrap(), "none");
        for kind in [AddressKind::Email, AddressKind::Phone, AddressKind::Telegram, AddressKind::None] {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
    }

    #[test]
    fn every_label_key_is_translated() {
        let mut keys: Vec<&str> = Event::all().iter().map(|e| e.label_key()).collect();
        for spec in providers() {
            keys.push(spec.label_key);
            keys.push(spec.address.label_key());
            keys.extend(spec.fields.iter().map(|f| f.label_key));
        }
        for key in keys {
            assert!(key.starts_with("notify-"), "{key}");
            assert!(memex_i18n::has(key), "missing translation key {key}");
            assert_ne!(memex_i18n::t("fr", key), key);
        }
    }

    #[test]
    fn build_rejects_unknown_kind_and_bad_shapes() {
        assert!(matches!(build("nope", &json!({}), STRICT), Err(NotifyError::Config(_))));
        for spec in providers() {
            for bad in [json!({}), json!(null), json!("text"), json!([1, 2])] {
                assert!(
                    matches!(build(spec.kind, &bad, STRICT), Err(NotifyError::Config(_))),
                    "{} accepted {bad}",
                    spec.kind
                );
            }
        }
    }

    #[test]
    fn build_reports_the_kind() {
        let channel = build("webhook", &json!({ "url": "https://example.org/hook" }), STRICT).unwrap();
        assert_eq!(channel.kind(), "webhook");
    }

    /// A configuration that is complete for `kind`, sending to `base`.
    fn config_for(kind: &str, base: &str) -> Value {
        match kind {
            "resend" => json!({ "api_key": "re_x", "from": "memex@example.org", "api_base": base }),
            "telegram" => json!({ "bot_token": "123:abc", "api_base": base }),
            "twilio_sms" | "twilio_whatsapp" => {
                json!({ "account_sid": "AC1", "auth_token": "t", "from": "+15551234567", "api_base": base })
            }
            "webhook" => json!({ "url": base }),
            other => panic!("no sample configuration for {other}"),
        }
    }

    #[test]
    fn http_providers_refuse_private_and_plain_http_destinations() {
        let http: Vec<_> = providers().into_iter().filter(|p| p.kind != "smtp").collect();
        assert_eq!(http.len(), REGISTRY.len() - 1);
        for spec in http {
            for refused in ["http://hooks.example.org/in", "https://127.0.0.1:8443/in", "https://[::1]/in"] {
                let built = build(spec.kind, &config_for(spec.kind, refused), STRICT);
                assert!(matches!(built, Err(NotifyError::Config(_))), "{} accepted {refused}", spec.kind);
                // The operator's opt-out lifts the rule.
                assert!(build(spec.kind, &config_for(spec.kind, refused), OPEN).is_ok(), "{}", spec.kind);
            }
            assert!(build(spec.kind, &config_for(spec.kind, "https://hooks.example.org/in"), STRICT).is_ok());
        }
    }

    #[tokio::test]
    async fn http_providers_resolve_and_refuse_before_connecting() {
        // `localhost` passes the check of the URL and resolves to this
        // machine: nothing may be sent, and no connection attempted.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("https://localhost:{}", listener.local_addr().unwrap().port());
        for spec in providers().into_iter().filter(|p| p.kind != "smtp") {
            let channel = build(spec.kind, &config_for(spec.kind, &base), STRICT).unwrap();
            let to = match spec.address {
                AddressKind::Email => "ada@example.org",
                AddressKind::Phone => "+33612345678",
                _ => "123456789",
            };
            let error = channel.send(to, &crate::test_support::sample_message()).await.unwrap_err();
            assert!(matches!(error, NotifyError::Destination(_)), "{}: {error:?}", spec.kind);
        }
        let accepted = tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
        assert!(accepted.is_err(), "a connection was opened");
    }
}
