//! WhatsApp through [Twilio](https://www.twilio.com/docs/whatsapp/api): the
//! same Messages API as SMS, with `whatsapp:` in front of both numbers.

use super::twilio_common::{Account, DEFAULT_API_BASE};
use crate::outgoing::Policy;
use crate::{validate_address, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use serde_json::Value;

const PREFIX: &str = "whatsapp:";

/// Specification of the `twilio_whatsapp` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "twilio_whatsapp",
    label_key: "notify-provider-twilio-whatsapp",
    address: AddressKind::Phone,
    fields: &[
        FieldSpec::text("account_sid", "notify-field-account-sid", "ACxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
        FieldSpec::secret("auth_token", "notify-field-auth-token"),
        FieldSpec::text("from", "notify-field-from-number", "+14155238886"),
        FieldSpec::url("api_base", "notify-field-api-base", DEFAULT_API_BASE),
    ],
};

struct TwilioWhatsapp {
    account: Account,
    /// `whatsapp:+15551234567`
    from: String,
}

/// Builds the channel from its JSON configuration.
pub fn build(config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let account = Account::from_config(&SPEC, config, policy)?;
    let from = whatsapp_address(&account.from)
        .map_err(|_| NotifyError::Config("`from` must be a phone number such as +14155238886".into()))?;
    Ok(Box::new(TwilioWhatsapp { account, from }))
}

/// `whatsapp:<E.164 number>`; a `whatsapp:` prefix already present is fine.
fn whatsapp_address(number: &str) -> Result<String, NotifyError> {
    let number = number.trim();
    let number = number.strip_prefix(PREFIX).unwrap_or(number);
    Ok(format!("{PREFIX}{}", validate_address(AddressKind::Phone, number)?))
}

#[async_trait]
impl Channel for TwilioWhatsapp {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError> {
        let to = whatsapp_address(to)?;
        self.account.send(&to, &self.from, &message.plain()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::OPEN;
    use crate::test_support::{sample_message, MockServer};
    use serde_json::json;

    /// Tests talk to a server on this machine, as an operator who allowed
    /// private destinations would.
    fn build(config: &Value) -> Result<Box<dyn Channel>, NotifyError> {
        super::build(config, OPEN)
    }

    fn config(server: &MockServer) -> Value {
        json!({ "account_sid": "AC123", "auth_token": "tok3n", "from": "+14155238886", "api_base": server.url })
    }

    #[tokio::test]
    async fn posts_the_message_with_whatsapp_prefixes() {
        let server = MockServer::start(201, r#"{"sid":"SM1"}"#).await;
        build(&config(&server)).unwrap().send("+33 6 12 34 56 78", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/2010-04-01/Accounts/AC123/Messages.json");
        assert_eq!(request.basic_auth(), Some(("AC123".to_string(), "tok3n".to_string())));
        assert_eq!(
            request.form(),
            [
                ("To".to_string(), "whatsapp:+33612345678".to_string()),
                ("From".to_string(), "whatsapp:+14155238886".to_string()),
                (
                    "Body".to_string(),
                    "Test subject\n\nPlain body\n\nhttps://brain.example.org/go".to_string()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn existing_prefix_is_not_doubled() {
        let server = MockServer::start(201, "{}").await;
        let mut config = config(&server);
        config["from"] = json!("whatsapp:+14155238886");
        build(&config).unwrap().send("whatsapp:+33612345678", &sample_message()).await.unwrap();
        let form = server.single_request().form();
        assert_eq!(form[0].1, "whatsapp:+33612345678");
        assert_eq!(form[1].1, "whatsapp:+14155238886");
    }

    #[tokio::test]
    async fn provider_error_is_reported() {
        let server = MockServer::start(400, r#"{"code":63007,"message":"Channel not found"}"#).await;
        let error =
            build(&config(&server)).unwrap().send("+33612345678", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Provider { status: 400, body } if body.contains("63007")));
    }

    #[tokio::test]
    async fn invalid_number_is_not_sent() {
        let server = MockServer::start(201, "{}").await;
        let error = build(&config(&server)).unwrap().send("ada", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Address(_)));
        assert!(server.requests().is_empty());
    }

    #[test]
    fn config_is_validated() {
        let build_with_from =
            |from: &str| build(&json!({ "account_sid": "AC123", "auth_token": "t", "from": from }));
        assert!(build_with_from("+14155238886").is_ok());
        assert!(matches!(build_with_from("Memex"), Err(NotifyError::Config(_))));
        assert!(matches!(
            build(&json!({ "account_sid": "AC123", "from": "+14155238886" })),
            Err(NotifyError::Config(_))
        ));
    }
}
