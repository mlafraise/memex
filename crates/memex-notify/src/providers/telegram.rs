//! Telegram messages through the [Bot API](https://core.telegram.org/bots/api).

use crate::config::Fields;
use crate::outgoing::Policy;
use crate::{http, validate_address, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use serde_json::{json, Value};

const DEFAULT_API_BASE: &str = "https://api.telegram.org";

/// Specification of the `telegram` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "telegram",
    label_key: "notify-provider-telegram",
    address: AddressKind::Telegram,
    fields: &[
        FieldSpec::secret("bot_token", "notify-field-bot-token"),
        FieldSpec::url("api_base", "notify-field-api-base", DEFAULT_API_BASE),
    ],
};

struct Telegram {
    /// `{api_base}/bot<token>/sendMessage`. Contains the token: never log it.
    endpoint: url::Url,
    policy: Policy,
}

/// Builds the channel from its JSON configuration.
pub fn build(config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let fields = Fields::new(&SPEC, config)?;
    let token = fields.require("bot_token")?;
    // Tokens look like `123456:ABC-DEF_ghi`. The token becomes a path
    // segment, so anything else is refused.
    let well_formed = token.split_once(':').is_some_and(|(id, secret)| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
            && !secret.is_empty()
            && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    if !well_formed {
        return Err(NotifyError::Config("`bot_token` does not look like a Telegram bot token".into()));
    }
    let base = fields.base_url("api_base", DEFAULT_API_BASE, policy)?;
    let endpoint = http::destination("api_base", &format!("{base}/bot{token}/sendMessage"), policy)?;
    Ok(Box::new(Telegram { endpoint, policy }))
}

#[async_trait]
impl Channel for Telegram {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError> {
        let chat_id = validate_address(AddressKind::Telegram, to)?;
        let body = json!({
            "chat_id": chat_id,
            "text": message.plain(),
            "disable_web_page_preview": true,
        });
        http::post(&self.endpoint, self.policy, |request| request.json(&body)).await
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

    const TOKEN: &str = "123456:ABC-DEF_ghi";

    fn config(server: &MockServer) -> Value {
        json!({ "bot_token": TOKEN, "api_base": server.url })
    }

    #[tokio::test]
    async fn posts_the_message() {
        let server = MockServer::start(200, r#"{"ok":true}"#).await;
        build(&config(&server)).unwrap().send("-1001234", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/bot123456:ABC-DEF_ghi/sendMessage");
        assert_eq!(request.header("authorization"), None);
        assert_eq!(
            request.json(),
            json!({
                "chat_id": "-1001234",
                "text": "Test subject\n\nPlain body\n\nhttps://brain.example.org/go",
                "disable_web_page_preview": true,
            })
        );
    }

    #[tokio::test]
    async fn provider_error_is_reported() {
        let server =
            MockServer::start(403, r#"{"ok":false,"description":"Forbidden: bot was blocked by the user"}"#)
                .await;
        let error = build(&config(&server)).unwrap().send("42", &sample_message()).await.unwrap_err();
        assert!(matches!(&error, NotifyError::Provider { status: 403, body } if body.contains("blocked")));
        assert!(!error.to_string().contains(TOKEN));
    }

    #[tokio::test]
    async fn transport_error_does_not_leak_the_token() {
        // A port nothing listens on.
        let url = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", listener.local_addr().unwrap())
        };
        let channel = build(&json!({ "bot_token": TOKEN, "api_base": url })).unwrap();
        let error = channel.send("42", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Transport(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains("ABC-DEF"));
    }

    #[tokio::test]
    async fn invalid_chat_id_is_not_sent() {
        let server = MockServer::start(200, "{}").await;
        let error =
            build(&config(&server)).unwrap().send("ada lovelace", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Address(_)));
        assert!(server.requests().is_empty());
    }

    #[test]
    fn config_is_validated() {
        let config_error = |config: Value| matches!(build(&config), Err(NotifyError::Config(_)));
        assert!(config_error(json!({})));
        assert!(config_error(json!({ "bot_token": "  " })));
        assert!(config_error(json!({ "bot_token": "no-colon" })));
        assert!(config_error(json!({ "bot_token": "123:abc/../../x" })));
        assert!(config_error(json!({ "bot_token": TOKEN, "api_base": "not a url" })));
        assert!(build(&json!({ "bot_token": TOKEN })).is_ok());
    }
}
