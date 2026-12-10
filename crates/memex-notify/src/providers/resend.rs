//! E-mail through the [Resend](https://resend.com) HTTP API.

use crate::config::Fields;
use crate::outgoing::Policy;
use crate::{http, validate_address, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use serde_json::{json, Value};

const DEFAULT_API_BASE: &str = "https://api.resend.com";

/// Specification of the `resend` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "resend",
    label_key: "notify-provider-resend",
    address: AddressKind::Email,
    fields: &[
        FieldSpec::secret("api_key", "notify-field-api-key"),
        FieldSpec::text("from", "notify-field-from", "Memex <memex@example.org>"),
        FieldSpec::url("api_base", "notify-field-api-base", DEFAULT_API_BASE),
    ],
};

struct Resend {
    endpoint: url::Url,
    policy: Policy,
    api_key: String,
    from: String,
}

/// Builds the channel from its JSON configuration.
pub fn build(config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let fields = Fields::new(&SPEC, config)?;
    let from = fields.require("from")?;
    from.parse::<lettre::message::Mailbox>().map_err(|_| {
        NotifyError::Config("`from` must be an e-mail address, e.g. Memex <memex@example.org>".into())
    })?;
    let base = fields.base_url("api_base", DEFAULT_API_BASE, policy)?;
    Ok(Box::new(Resend {
        endpoint: http::destination("api_base", &format!("{base}/emails"), policy)?,
        policy,
        api_key: fields.require("api_key")?,
        from,
    }))
}

#[async_trait]
impl Channel for Resend {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError> {
        let to = validate_address(AddressKind::Email, to)?;
        let mut body = json!({
            "from": self.from,
            "to": [to],
            "subject": message.subject,
            "text": message.text_with_link(),
        });
        if let Some(html) = &message.html {
            body["html"] = json!(html);
        }
        http::post(&self.endpoint, self.policy, |request| request.bearer_auth(&self.api_key).json(&body))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::OPEN;
    use crate::test_support::{sample_message, MockServer};

    /// Tests talk to a server on this machine, as an operator who allowed
    /// private destinations would.
    fn build(config: &Value) -> Result<Box<dyn Channel>, NotifyError> {
        super::build(config, OPEN)
    }

    fn config(server: &MockServer) -> Value {
        json!({ "api_key": "re_test_key", "from": "Memex <memex@example.org>", "api_base": server.url })
    }

    #[tokio::test]
    async fn posts_the_message() {
        let server = MockServer::start(200, r#"{"id":"1"}"#).await;
        let channel = build(&config(&server)).unwrap();
        channel.send("ada@example.org", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/emails");
        assert_eq!(request.header("authorization"), Some("Bearer re_test_key"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(
            request.json(),
            json!({
                "from": "Memex <memex@example.org>",
                "to": ["ada@example.org"],
                "subject": "Test subject",
                "text": "Plain body\n\nhttps://brain.example.org/go",
                "html": "<p>HTML body</p>",
            })
        );
    }

    #[tokio::test]
    async fn html_is_optional() {
        let server = MockServer::start(200, "{}").await;
        let message = Message { html: None, ..sample_message() };
        build(&config(&server)).unwrap().send("ada@example.org", &message).await.unwrap();
        assert!(server.single_request().json().get("html").is_none());
    }

    #[tokio::test]
    async fn provider_error_is_reported() {
        let server = MockServer::start(422, r#"{"message":"Invalid `from` field"}"#).await;
        let error =
            build(&config(&server)).unwrap().send("ada@example.org", &sample_message()).await.unwrap_err();
        match error {
            NotifyError::Provider { status, body } => {
                assert_eq!(status, 422);
                assert!(body.contains("Invalid `from` field"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn invalid_recipient_is_not_sent() {
        let server = MockServer::start(200, "{}").await;
        let error =
            build(&config(&server)).unwrap().send("not-an-address", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Address(_)));
        assert!(server.requests().is_empty());
    }

    #[test]
    fn config_is_validated() {
        let config_error = |config: Value| matches!(build(&config), Err(NotifyError::Config(_)));
        assert!(config_error(json!({ "from": "memex@example.org" })));
        assert!(config_error(json!({ "api_key": "re_x" })));
        assert!(config_error(json!({ "api_key": "re_x", "from": "not an address" })));
        assert!(config_error(
            json!({ "api_key": "re_x", "from": "memex@example.org", "api_base": "ftp://x" })
        ));
        assert!(build(&json!({ "api_key": "re_x", "from": "memex@example.org" })).is_ok());
    }
}
