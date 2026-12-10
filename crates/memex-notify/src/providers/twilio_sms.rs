//! SMS through [Twilio](https://www.twilio.com/docs/messaging/api/message-resource).

use super::twilio_common::{Account, DEFAULT_API_BASE};
use crate::outgoing::Policy;
use crate::{validate_address, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use serde_json::Value;

/// Specification of the `twilio_sms` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "twilio_sms",
    label_key: "notify-provider-twilio-sms",
    address: AddressKind::Phone,
    fields: &[
        FieldSpec::text("account_sid", "notify-field-account-sid", "ACxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
        FieldSpec::secret("auth_token", "notify-field-auth-token"),
        FieldSpec::text("from", "notify-field-from-number", "+15551234567"),
        FieldSpec::url("api_base", "notify-field-api-base", DEFAULT_API_BASE),
    ],
};

struct TwilioSms {
    account: Account,
    from: String,
}

/// Builds the channel from its JSON configuration.
pub fn build(config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let account = Account::from_config(&SPEC, config, policy)?;
    let from = sender(&account.from)?;
    Ok(Box::new(TwilioSms { account, from }))
}

/// A Twilio phone number, or an alphanumeric sender ID (at most 11 letters,
/// digits or spaces, with at least one letter).
fn sender(from: &str) -> Result<String, NotifyError> {
    if let Ok(number) = validate_address(AddressKind::Phone, from) {
        return Ok(number);
    }
    let alphanumeric = from.len() <= 11
        && from.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
        && from.bytes().any(|b| b.is_ascii_alphabetic());
    if alphanumeric {
        Ok(from.to_string())
    } else {
        Err(NotifyError::Config("`from` must be a phone number such as +15551234567, or a sender ID".into()))
    }
}

#[async_trait]
impl Channel for TwilioSms {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError> {
        let to = validate_address(AddressKind::Phone, to)?;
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
        json!({ "account_sid": "AC123", "auth_token": "tok3n", "from": "+1 555 123 4567", "api_base": server.url })
    }

    #[tokio::test]
    async fn posts_the_message() {
        let server = MockServer::start(201, r#"{"sid":"SM1"}"#).await;
        build(&config(&server)).unwrap().send("+33 6 12 34 56 78", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/2010-04-01/Accounts/AC123/Messages.json");
        assert_eq!(request.basic_auth(), Some(("AC123".to_string(), "tok3n".to_string())));
        assert_eq!(request.header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(
            request.form(),
            [
                ("To".to_string(), "+33612345678".to_string()),
                ("From".to_string(), "+15551234567".to_string()),
                (
                    "Body".to_string(),
                    "Test subject\n\nPlain body\n\nhttps://brain.example.org/go".to_string()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn provider_error_is_reported() {
        let server = MockServer::start(401, r#"{"code":20003,"message":"Authenticate"}"#).await;
        let error =
            build(&config(&server)).unwrap().send("+33612345678", &sample_message()).await.unwrap_err();
        assert!(matches!(&error, NotifyError::Provider { status: 401, body } if body.contains("20003")));
        assert!(!error.to_string().contains("tok3n"));
    }

    #[tokio::test]
    async fn invalid_number_is_not_sent() {
        let server = MockServer::start(201, "{}").await;
        let error = build(&config(&server)).unwrap().send("0612345678", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Address(_)));
        assert!(server.requests().is_empty());
    }

    #[test]
    fn config_is_validated() {
        let with = |key: &str, value: Value| {
            let mut config = json!({ "account_sid": "AC123", "auth_token": "tok3n", "from": "+15551234567" });
            config[key] = value;
            build(&config)
        };
        assert!(with("from", json!("+15551234567")).is_ok());
        assert!(with("from", json!("Memex")).is_ok());
        for (key, bad) in [
            ("account_sid", json!("")),
            ("account_sid", json!("AC/../x")),
            ("auth_token", json!(null)),
            ("from", json!("")),
            ("from", json!("12345")),
            ("from", json!("a sender id far too long")),
            ("api_base", json!("twilio")),
        ] {
            assert!(matches!(with(key, bad.clone()), Err(NotifyError::Config(_))), "{key}={bad} accepted");
        }
    }
}
