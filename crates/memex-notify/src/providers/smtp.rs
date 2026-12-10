//! E-mail through any SMTP server, with the `lettre` crate (rustls only).

use crate::config::Fields;
use crate::outgoing::Policy;
use crate::{
    http, validate_address, AddressKind, Channel, FieldKind, FieldSpec, Message, NotifyError, ProviderSpec,
};
use async_trait::async_trait;
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde_json::Value;

const DEFAULT_PORT: u16 = 587;

/// `starttls` upgrades a plain connection (port 587), `tls` encrypts from the
/// first byte (port 465), `none` sends everything in clear text.
const ENCRYPTIONS: &[&str] = &["starttls", "tls", "none"];

/// Specification of the `smtp` provider.
pub const SPEC: ProviderSpec = ProviderSpec {
    kind: "smtp",
    label_key: "notify-provider-smtp",
    address: AddressKind::Email,
    fields: &[
        FieldSpec::text("host", "notify-field-host", "smtp.example.org").destination(),
        FieldSpec::text("port", "notify-field-port", "587")
            .optional()
            .with_kind(FieldKind::Number)
            .destination(),
        FieldSpec::text("username", "notify-field-username", "").optional(),
        FieldSpec::secret("password", "notify-field-password").optional(),
        FieldSpec::text("from", "notify-field-from", "Memex <memex@example.org>"),
        FieldSpec::text("encryption", "notify-field-encryption", "starttls")
            .optional()
            .one_of(ENCRYPTIONS)
            .destination(),
    ],
};

struct Smtp {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

/// Builds the channel from its JSON configuration. No connection is opened
/// before the first message.
///
/// The address policy of the HTTP providers is not applied to the host: a
/// relay on the server itself or on its network is an ordinary way to send
/// mail, and what a relay answers is not handed back through the API.
pub fn build(config: &Value, _policy: Policy) -> Result<Box<dyn Channel>, NotifyError> {
    let fields = Fields::new(&SPEC, config)?;
    let host = fields.require("host")?;
    let port = match fields.get("port") {
        None => DEFAULT_PORT,
        Some(port) => port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| NotifyError::Config("`port` must be a number between 1 and 65535".into()))?,
    };
    let from: Mailbox = fields.require("from")?.parse().map_err(|_| {
        NotifyError::Config("`from` must be an e-mail address, e.g. Memex <memex@example.org>".into())
    })?;

    let invalid_host = |e: lettre::transport::smtp::Error| NotifyError::Config(format!("`host`: {e}"));
    let mut builder = match fields.one_of("encryption", ENCRYPTIONS)? {
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(&host).map_err(invalid_host)?,
        "none" => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host.as_str()),
        _ => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host).map_err(invalid_host)?,
    };
    // The timeout applies to each step of the SMTP dialogue.
    builder = builder.port(port).timeout(Some(http::TIMEOUT));
    if let Some(username) = fields.get("username") {
        builder = builder.credentials(Credentials::new(username, fields.get("password").unwrap_or_default()));
    }
    Ok(Box::new(Smtp { transport: builder.build(), from }))
}

#[async_trait]
impl Channel for Smtp {
    fn kind(&self) -> &'static str {
        SPEC.kind
    }

    async fn send(&self, to: &str, message: &Message) -> Result<(), NotifyError> {
        let to = validate_address(AddressKind::Email, to)?
            .parse::<lettre::Address>()
            .map_err(|e| NotifyError::Address(e.to_string()))?;
        let envelope = lettre::Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(message.subject.as_str())
            .message_id(None);
        let text = message.text_with_link();
        let email = match &message.html {
            Some(html) => envelope.multipart(MultiPart::alternative_plain_html(text, html.clone())),
            None => envelope.singlepart(SinglePart::plain(text)),
        }
        .map_err(|e| NotifyError::Transport(format!("could not build the e-mail: {e}")))?;

        match self.transport.send(email).await {
            Ok(_) => Ok(()),
            Err(e) => Err(match e.status() {
                Some(code) => {
                    NotifyError::Provider { status: code.into(), body: http::truncate(&e.to_string()) }
                }
                None => NotifyError::Transport(e.to_string()),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{sample_message, STRICT};
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    /// The fake relay is on this machine and the policy is the strict one:
    /// a relay on a private address is a destination SMTP keeps.
    fn build(config: &Value) -> Result<Box<dyn Channel>, NotifyError> {
        super::build(config, STRICT)
    }

    /// What the fake server saw during one SMTP session.
    #[derive(Debug, Default)]
    struct Session {
        commands: Vec<String>,
        data: String,
    }

    /// Starts a server speaking just enough SMTP for one session and returns
    /// its port. `rcpt_reply` is the answer to `RCPT TO`.
    async fn fake_smtp(rcpt_reply: &'static str) -> (u16, oneshot::Receiver<Session>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (done, session) = oneshot::channel();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let mut session = Session::default();
            let mut in_data = false;
            write.write_all(b"220 fake.test ESMTP\r\n").await.unwrap();
            while let Some(line) = lines.next_line().await.unwrap() {
                let reply = if in_data {
                    if line != "." {
                        // Undo SMTP dot-stuffing.
                        session.data.push_str(line.strip_prefix('.').unwrap_or(&line));
                        session.data.push_str("\r\n");
                        continue;
                    }
                    in_data = false;
                    "250 queued\r\n"
                } else {
                    session.commands.push(line.clone());
                    match line.split([' ', ':']).next().unwrap_or("").to_ascii_uppercase().as_str() {
                        "EHLO" => "250-fake.test\r\n250 8BITMIME\r\n",
                        "MAIL" => "250 ok\r\n",
                        "RCPT" => rcpt_reply,
                        "DATA" => {
                            in_data = true;
                            "354 go ahead\r\n"
                        }
                        "QUIT" => {
                            write.write_all(b"221 bye\r\n").await.unwrap();
                            break;
                        }
                        _ => "502 not implemented\r\n",
                    }
                };
                write.write_all(reply.as_bytes()).await.unwrap();
            }
            let _ = done.send(session);
        });
        (port, session)
    }

    fn config(port: u16) -> Value {
        json!({ "host": "127.0.0.1", "port": port, "from": "Memex <memex@example.org>", "encryption": "none" })
    }

    #[tokio::test]
    async fn sends_a_multipart_message() {
        let (port, session) = fake_smtp("250 ok\r\n").await;
        let channel = build(&config(port)).unwrap();
        assert_eq!(channel.kind(), "smtp");
        channel.send("ada@example.org", &sample_message()).await.unwrap();

        let session = session.await.unwrap();
        assert!(
            session.commands.iter().any(|c| c.starts_with("MAIL FROM:<memex@example.org>")),
            "{session:?}"
        );
        assert!(session.commands.iter().any(|c| c.starts_with("RCPT TO:<ada@example.org>")), "{session:?}");
        assert!(!session.commands.iter().any(|c| c.starts_with("AUTH")), "{session:?}");

        // Undo quoted-printable soft line breaks, should lettre use them.
        let data = session.data.replace("=\r\n", "");
        for expected in [
            "Subject: Test subject\r\n",
            "To: ada@example.org\r\n",
            "From: Memex <memex@example.org>\r\n",
            "Message-ID: <",
            "multipart/alternative",
            "Content-Type: text/plain; charset=utf-8",
            "Plain body",
            "https://brain.example.org/go",
            "Content-Type: text/html; charset=utf-8",
            "<p>HTML body</p>",
        ] {
            assert!(data.contains(expected), "missing {expected:?} in:\n{data}");
        }
        assert!(data.find("text/plain").unwrap() < data.find("text/html").unwrap());
    }

    #[tokio::test]
    async fn sends_plain_text_without_html() {
        let (port, session) = fake_smtp("250 ok\r\n").await;
        let message = Message { html: None, ..sample_message() };
        build(&config(port)).unwrap().send("ada@example.org", &message).await.unwrap();
        let data = session.await.unwrap().data;
        assert!(data.contains("Content-Type: text/plain; charset=utf-8"), "{data}");
        assert!(!data.contains("multipart"), "{data}");
        assert!(data.contains("Plain body"));
    }

    #[tokio::test]
    async fn rendered_messages_survive_the_trip() {
        let (port, session) = fake_smtp("250 ok\r\n").await;
        let params = [("recipient", "Zoé"), ("url", "https://brain.example.org/invite/abc")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let message = crate::render(crate::Event::Invitation, "fr", &params);
        build(&config(port)).unwrap().send("zoe@example.org", &message).await.unwrap();
        let session = session.await.unwrap();
        assert!(session.data.contains("Subject: "), "{}", session.data);
        assert!(session.data.contains("multipart/alternative"));
        assert_eq!(session.commands.last().map(String::as_str), Some("QUIT"));
    }

    #[tokio::test]
    async fn smtp_rejection_is_a_provider_error() {
        let (port, _session) = fake_smtp("550 5.1.1 no such user\r\n").await;
        let error =
            build(&config(port)).unwrap().send("ada@example.org", &sample_message()).await.unwrap_err();
        match error {
            NotifyError::Provider { status, body } => {
                assert_eq!(status, 550);
                assert!(body.contains("no such user"), "{body}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn unreachable_server_is_a_transport_error() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let error =
            build(&config(port)).unwrap().send("ada@example.org", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Transport(_)), "{error:?}");
    }

    #[tokio::test]
    async fn invalid_recipient_is_rejected_before_connecting() {
        let error = build(&config(1)).unwrap().send("not-an-address", &sample_message()).await.unwrap_err();
        assert!(matches!(error, NotifyError::Address(_)));
    }

    #[tokio::test]
    async fn config_is_validated() {
        let with = |key: &str, value: Value| {
            let mut config =
                json!({ "host": "smtp.example.org", "from": "memex@example.org", "password": "pw" });
            config[key] = value;
            build(&config)
        };
        for (key, good) in [
            ("port", json!(465)),
            ("port", json!("2525")),
            ("port", json!("")),
            ("encryption", json!("tls")),
            ("encryption", json!("starttls")),
            ("encryption", json!("none")),
            ("username", json!("memex")),
            ("from", json!("Memex <memex@example.org>")),
        ] {
            assert!(with(key, good.clone()).is_ok(), "{key}={good} rejected");
        }
        for (key, bad) in [
            ("host", json!("")),
            ("host", json!(null)),
            ("port", json!(0)),
            ("port", json!(70000)),
            ("port", json!("smtp")),
            ("from", json!("")),
            ("from", json!("Memex")),
            ("encryption", json!("ssl3")),
        ] {
            assert!(matches!(with(key, bad.clone()), Err(NotifyError::Config(_))), "{key}={bad} accepted");
        }
    }
}
