//! Generic HTTP webhook, with ready-made formats for Discord and Slack.
//!
//! Requests are signed like those of outgoing note webhooks (see
//! [`crate::outgoing`]): the time of the request goes in
//! [`TIMESTAMP_HEADER`], and with a secret [`SIGNATURE_HEADER`] holds
//! `v1=<hex HMAC-SHA256 of "<timestamp>.<body>">`. Each message has an id
//! of its own, sent in [`DELIVERY_HEADER`] and, in the `json` format,
//! inside the signed body: a receiver that refuses old timestamps and ids
//! it has already seen cannot be replayed a captured request.

use crate::config::Fields;
use crate::outgoing::{self, Policy};
pub use crate::outgoing::{DELIVERY_HEADER, SIGNATURE_HEADER, TIMESTAMP_HEADER};
use crate::{http, AddressKind, Channel, FieldSpec, Message, NotifyError, ProviderSpec};
use async_trait::async_trait;
use serde_json::{json, Value};

const FORMATS: &[&str] = &["json", "discord", "slack"];

/// Specification of the `webhook` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "webhook",
    label_key: "notify-provider-webhook",
    address: AddressKind::None,
    fields: &[
        FieldSpec::url("url", "notify-field-url", "https://example.org/hooks/memex").required(),
        FieldSpec::text("format", "notify-field-format", "json").optional().one_of(FORMATS),
        FieldSpec::secret("secret", "notify-field-secret").optional(),
    ],
};

#[derive(Clone, Copy)]
enum Format {
    Json,
    Discord,
    Slack,
}

struct Webhook {
    /// May embed a credential (Discord and Slack URLs do): never log it.
    url: url::Url,
    format: Format,
    secret: Option<String>,
    policy: Policy,
}

/// Builds the channel from its JSON configuration. The URL must be
/// `https` and must not name a private address, unless `policy` allows
/// private destinations.
pub fn build(config: &Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let fields = Fields::new(&SPEC, config)?;
    let url = http::destination("url", &fields.require("url")?, policy)?;
    let format = match fields.one_of("format", FORMATS)? {
        "discord" => Format::Discord,
        "slack" => Format::Slack,
        _ => Format::Json,
    };
    Ok(Box::new(Webhook { url, format, secret: fields.get("secret"), policy }))
}

impl Webhook {
    /// The body of one request. `id` identifies the message; only the
    /// `json` format has a place for it, the two others being read by
    /// services that fix their own shape.
    fn payload(&self, id: &str, message: &Message) -> Value {
        match self.format {
            Format::Json => {
                let mut payload = json!({
                    "id": id,
                    "subject": message.subject,
                    "text": message.text,
                    "action_url": message.action_url,
                });
                if let Some(event) = message.event {
                    payload["event"] = json!(event);
                }
                payload
            }
            Format::Discord => {
                json!({ "content": format!("**{}**\n{}", message.subject, message.text_with_link()) })
            }
            Format::Slack => {
                json!({ "text": format!("*{}*\n{}", message.subject, message.text_with_link()) })
            }
        }
    }
}

/// `v1=<hex>` signature sent in [`SIGNATURE_HEADER`]: HMAC-SHA256, keyed
/// with the secret, of `<timestamp>.<body>`.
///
/// Receivers recompute it over the value of [`TIMESTAMP_HEADER`], a dot
/// and the raw request body, and compare in constant time.
pub fn signature(secret: &str, timestamp: i64, body: &[u8]) -> String {
    outgoing::signature(secret, timestamp, body)
}

fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

#[async_trait]
impl Channel for Webhook {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    /// `to` is ignored: the destination is the configured URL.
    async fn send(&self, _to: &str, message: &Message) -> Result<(), NotifyError> {
        let id = uuid::Uuid::new_v4().to_string();
        let timestamp = unix_time();
        // Serialized once, so the signature covers the exact bytes sent.
        let body = serde_json::to_vec(&self.payload(&id, message))
            .map_err(|e| NotifyError::Transport(e.to_string()))?;
        let signed = self.secret.as_deref().map(|secret| signature(secret, timestamp, &body));
        http::post(&self.url, self.policy, |request| {
            let request = request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header(TIMESTAMP_HEADER, timestamp.to_string())
                .header(DELIVERY_HEADER, id.as_str());
            match signed {
                Some(signed) => request.header(SIGNATURE_HEADER, signed),
                None => request,
            }
            .body(body)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{sample_message, MockServer, OPEN, STRICT};
    use crate::Event;

    /// Tests talk to a server on this machine, as an operator who allowed
    /// private destinations would.
    fn build(config: &Value) -> Result<Box<dyn Channel>, NotifyError> {
        super::build(config, OPEN)
    }

    /// The body received, and the id that was taken out of it.
    fn without_id(mut body: Value) -> (Value, String) {
        let id = body.as_object_mut().unwrap().remove("id").expect("an id in the body");
        (body, id.as_str().unwrap().to_string())
    }

    fn url(server: &MockServer) -> String {
        format!("{}/hooks/memex?token=abc", server.url)
    }

    #[tokio::test]
    async fn json_format_is_the_default() {
        let server = MockServer::start(204, "").await;
        let channel = build(&json!({ "url": url(&server) })).unwrap();
        channel.send("ignored", &sample_message()).await.unwrap();

        let request = server.single_request();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/hooks/memex?token=abc");
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("x-memex-signature"), None);
        assert_eq!(request.header("authorization"), None);
        let (body, id) = without_id(request.json());
        assert_eq!(request.header("x-memex-delivery"), Some(id.as_str()));
        assert_eq!(
            body,
            json!({
                "event": "test",
                "subject": "Test subject",
                "text": "Plain body",
                "action_url": "https://brain.example.org/go",
            })
        );
    }

    #[tokio::test]
    async fn json_format_without_event_or_link() {
        let server = MockServer::start(200, "ok").await;
        let message = Message { event: None, action_url: None, ..sample_message() };
        build(&json!({ "url": url(&server), "format": "json" })).unwrap().send("", &message).await.unwrap();
        assert_eq!(
            without_id(server.single_request().json()).0,
            json!({ "subject": "Test subject", "text": "Plain body", "action_url": null })
        );
    }

    #[tokio::test]
    async fn the_time_and_the_body_are_signed_when_a_secret_is_set() {
        let server = MockServer::start(200, "ok").await;
        let channel = build(&json!({ "url": url(&server), "secret": "s3cret" })).unwrap();
        let before = unix_time();
        channel.send("", &sample_message()).await.unwrap();

        let request = server.single_request();
        let timestamp: i64 = request.header("x-memex-timestamp").unwrap().parse().unwrap();
        assert!((before..=unix_time()).contains(&timestamp), "{timestamp}");
        let header = request.header("x-memex-signature").unwrap();
        assert_eq!(header, signature("s3cret", timestamp, &request.body));
        let hex = header.strip_prefix("v1=").unwrap();
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        // Neither the body alone nor another time gives this signature: a
        // captured request cannot be sent again under a fresh timestamp.
        assert_ne!(header, signature("s3cret", timestamp + 1, &request.body));
        assert_ne!(header, signature("s3cret", timestamp, b"{}"));
    }

    #[tokio::test]
    async fn every_message_has_its_own_id_inside_the_signed_body() {
        let server = MockServer::start(200, "ok").await;
        let channel = build(&json!({ "url": url(&server), "secret": "s3cret" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();
        channel.send("", &sample_message()).await.unwrap();

        let requests = server.requests();
        let ids: Vec<String> = requests.iter().map(|r| without_id(r.json()).1).collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1], "the same message sent twice is two deliveries");
        for (request, id) in requests.iter().zip(&ids) {
            assert!(id.len() >= 32, "{id}");
            assert_eq!(request.header("x-memex-delivery"), Some(id.as_str()));
        }
    }

    #[test]
    fn signature_matches_a_known_vector() {
        // HMAC-SHA256 of "1.what do ya want for nothing?" keyed with
        // "Jefe" (the key and text of RFC 4231, test case 2).
        assert_eq!(
            signature("Jefe", 1, b"what do ya want for nothing?"),
            "v1=a9049465ce89cfb8e9aac62333abda66f80e3403f51f57f6bae3c3a4485eca38"
        );
        assert_eq!(signature("s", 5, b"{}"), outgoing::signature("s", 5, b"{}"));
    }

    #[test]
    fn plain_http_and_private_addresses_need_the_operators_opt_out() {
        for refused in [
            "http://hooks.example.org/in",
            "http://127.0.0.1:9000/in",
            "https://127.0.0.1:9000/in",
            "https://192.168.1.10/in",
            "https://user:pw@hooks.example.org/in",
        ] {
            let built = super::build(&json!({ "url": refused }), STRICT);
            assert!(matches!(built, Err(NotifyError::Config(_))), "{refused}");
        }
        assert!(super::build(&json!({ "url": "https://hooks.example.org/in" }), STRICT).is_ok());
        assert!(super::build(&json!({ "url": "http://192.168.1.10:9000/in" }), OPEN).is_ok());
    }

    #[tokio::test]
    async fn discord_format() {
        let server = MockServer::start(204, "").await;
        let channel = build(&json!({ "url": url(&server), "format": "discord" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();
        assert_eq!(
            server.single_request().json(),
            json!({ "content": "**Test subject**\nPlain body\n\nhttps://brain.example.org/go" })
        );
    }

    #[tokio::test]
    async fn slack_format() {
        let server = MockServer::start(200, "ok").await;
        let channel = build(&json!({ "url": url(&server), "format": "Slack" })).unwrap();
        channel.send("", &sample_message()).await.unwrap();
        assert_eq!(
            server.single_request().json(),
            json!({ "text": "*Test subject*\nPlain body\n\nhttps://brain.example.org/go" })
        );
    }

    #[tokio::test]
    async fn provider_error_is_reported_with_a_truncated_body() {
        let server = MockServer::start(500, &"x".repeat(5000)).await;
        let error =
            build(&json!({ "url": url(&server) })).unwrap().send("", &sample_message()).await.unwrap_err();
        match error {
            NotifyError::Provider { status, body } => {
                assert_eq!(status, 500);
                assert!(body.chars().count() < 600, "{}", body.len());
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let server = MockServer::start(302, "").await;
        let error =
            build(&json!({ "url": url(&server) })).unwrap().send("", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Provider { status: 302, .. }));
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn config_is_validated() {
        let config_error = |config: Value| matches!(build(&config), Err(NotifyError::Config(_)));
        assert!(config_error(json!({})));
        assert!(config_error(json!({ "url": "" })));
        assert!(config_error(json!({ "url": "discord.com/api/webhooks/1/x" })));
        assert!(config_error(json!({ "url": "file:///etc/passwd" })));
        assert!(config_error(json!({ "url": "https://example.org/hook", "format": "teams" })));
        assert!(build(&json!({ "url": "https://example.org/hook", "format": "", "secret": "" })).is_ok());
    }

    #[test]
    fn rendered_messages_carry_their_event() {
        let message = crate::render(Event::Invitation, "en", &Default::default());
        let channel = Webhook {
            url: url::Url::parse("https://example.org/hook").unwrap(),
            format: Format::Json,
            secret: None,
            policy: STRICT,
        };
        assert_eq!(channel.payload("id", &message)["event"], "invitation");
    }
}
