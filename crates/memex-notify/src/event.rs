//! Notification events and their translated templates.

use crate::Message;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Something worth telling a user about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// The recipient is invited to create an account.
    Invitation,
    /// The recipient asked for (or was sent) a password-reset link.
    PasswordReset,
    /// The recipient must confirm that they read this address (sign-up on
    /// an open instance, or a change of address).
    EmailVerification,
    /// Someone signed up with an address that already has an account.
    AccountExists,
    /// A change of the account's address was asked for (sent to the
    /// address the account still has).
    EmailChangeRequested,
    /// The address of the account changed (sent to the address it had).
    EmailChanged,
    /// A folder was shared with an address that has no account yet.
    ShareInvitation,
    /// The recipient was granted access to a brain, a folder or a note.
    AccessGranted,
    /// An AI client was connected to the recipient's account.
    AiConnected,
    /// A new version of Memex is available (administrators).
    UpdateAvailable,
    /// Test message sent from the channel settings.
    Test,
}

/// One paragraph of a message body.
struct Paragraph {
    /// Translation key used when the `needs` parameter is present (or empty).
    key: &'static str,
    /// Parameter the paragraph depends on; `""` when it is always shown.
    needs: &'static str,
    /// Translation key used when the parameter is missing; `""` skips the
    /// paragraph.
    otherwise: &'static str,
}

const fn always(key: &'static str) -> Paragraph {
    Paragraph { key, needs: "", otherwise: "" }
}

const fn when(needs: &'static str, key: &'static str) -> Paragraph {
    Paragraph { key, needs, otherwise: "" }
}

const fn when_or(needs: &'static str, key: &'static str, otherwise: &'static str) -> Paragraph {
    Paragraph { key, needs, otherwise }
}

impl Event {
    /// Stable identifier, as stored in preferences: `"password_reset"`, ...
    pub fn as_str(&self) -> &'static str {
        match self {
            Event::Invitation => "invitation",
            Event::PasswordReset => "password_reset",
            Event::EmailVerification => "email_verification",
            Event::AccountExists => "account_exists",
            Event::EmailChangeRequested => "email_change_requested",
            Event::EmailChanged => "email_changed",
            Event::ShareInvitation => "share_invitation",
            Event::AccessGranted => "access_granted",
            Event::AiConnected => "ai_connected",
            Event::UpdateAvailable => "update_available",
            Event::Test => "test",
        }
    }

    /// Reverse of [`Event::as_str`].
    pub fn parse(value: &str) -> Option<Event> {
        Event::all().iter().copied().find(|e| e.as_str() == value)
    }

    /// Every event, in display order.
    pub fn all() -> &'static [Event] {
        &[
            Event::Invitation,
            Event::PasswordReset,
            Event::EmailVerification,
            Event::AccountExists,
            Event::EmailChangeRequested,
            Event::EmailChanged,
            Event::ShareInvitation,
            Event::AccessGranted,
            Event::AiConnected,
            Event::UpdateAvailable,
            Event::Test,
        ]
    }

    /// Whether users can choose channels for this event in their
    /// preferences. Not the test message, not the messages written to a
    /// bare address that has no confirmed account behind it yet, and not
    /// the warnings about the address of the account, which must reach it
    /// whatever the preferences say.
    pub fn user_configurable(&self) -> bool {
        !matches!(
            self,
            Event::Test
                | Event::EmailVerification
                | Event::AccountExists
                | Event::EmailChangeRequested
                | Event::EmailChanged
                | Event::ShareInvitation
        )
    }

    /// Whether the parameter `name` is text chosen by a member that this
    /// event shows to someone who is not one: such a value is made inert
    /// (see [`inert`]) and its template keeps it out of the subject.
    fn chosen_by_a_member(self, name: &str) -> bool {
        self == Event::ShareInvitation && matches!(name, "actor" | "brain")
    }

    /// Translation key of the event name shown in preferences.
    pub fn label_key(&self) -> &'static str {
        match self {
            Event::Invitation => "notify-event-invitation",
            Event::PasswordReset => "notify-event-password-reset",
            Event::EmailVerification => "notify-event-email-verification",
            Event::AccountExists => "notify-event-account-exists",
            Event::EmailChangeRequested => "notify-event-email-change-requested",
            Event::EmailChanged => "notify-event-email-changed",
            Event::ShareInvitation => "notify-event-share-invitation",
            Event::AccessGranted => "notify-event-access-granted",
            Event::AiConnected => "notify-event-ai-connected",
            Event::UpdateAvailable => "notify-event-update-available",
            Event::Test => "notify-event-test",
        }
    }

    fn subject_key(self) -> &'static str {
        match self {
            Event::Invitation => "notify-invitation-subject",
            Event::PasswordReset => "notify-password-reset-subject",
            Event::EmailVerification => "notify-email-verification-subject",
            Event::AccountExists => "notify-account-exists-subject",
            Event::EmailChangeRequested => "notify-email-change-requested-subject",
            Event::EmailChanged => "notify-email-changed-subject",
            Event::ShareInvitation => "notify-share-invitation-subject",
            Event::AccessGranted => "notify-access-granted-subject",
            Event::AiConnected => "notify-ai-connected-subject",
            Event::UpdateAvailable => "notify-update-available-subject",
            Event::Test => "notify-test-subject",
        }
    }

    /// Label of the action button; `None` for events without a link.
    fn action_key(self) -> Option<&'static str> {
        match self {
            Event::Invitation => Some("notify-invitation-action"),
            Event::PasswordReset => Some("notify-password-reset-action"),
            Event::EmailVerification => Some("notify-email-verification-action"),
            Event::AccountExists => Some("notify-account-exists-action"),
            Event::EmailChangeRequested => Some("notify-email-change-requested-action"),
            Event::EmailChanged => None,
            Event::ShareInvitation => Some("notify-share-invitation-action"),
            Event::AccessGranted => Some("notify-access-granted-action"),
            Event::AiConnected => Some("notify-ai-connected-action"),
            Event::UpdateAvailable => Some("notify-update-available-action"),
            Event::Test => None,
        }
    }

    fn paragraphs(self) -> &'static [Paragraph] {
        const INVITATION: &[Paragraph] = &[
            when_or("inviter", "notify-invitation-body", "notify-invitation-body-anon"),
            when("role", "notify-invitation-role"),
        ];
        const PASSWORD_RESET: &[Paragraph] = &[always("notify-password-reset-body")];
        const EMAIL_VERIFICATION: &[Paragraph] = &[always("notify-email-verification-body")];
        const ACCOUNT_EXISTS: &[Paragraph] = &[always("notify-account-exists-body")];
        const EMAIL_CHANGE_REQUESTED: &[Paragraph] =
            &[always("notify-email-change-requested-body"), always("notify-email-change-requested-how")];
        const EMAIL_CHANGED: &[Paragraph] =
            &[always("notify-email-changed-body"), always("notify-email-changed-how")];
        const SHARE_INVITATION: &[Paragraph] = &[
            when_or("actor", "notify-share-invitation-body", "notify-share-invitation-body-anon"),
            always("notify-share-invitation-how"),
        ];
        const ACCESS_GRANTED: &[Paragraph] = &[
            when_or("actor", "notify-access-granted-body", "notify-access-granted-body-anon"),
            when("path", "notify-access-granted-path"),
            when("level", "notify-access-granted-level"),
        ];
        const AI_CONNECTED: &[Paragraph] = &[always("notify-ai-connected-body")];
        const UPDATE_AVAILABLE: &[Paragraph] =
            &[always("notify-update-available-body"), when("current", "notify-update-available-current")];
        const TEST: &[Paragraph] = &[always("notify-test-body")];
        match self {
            Event::Invitation => INVITATION,
            Event::PasswordReset => PASSWORD_RESET,
            Event::EmailVerification => EMAIL_VERIFICATION,
            Event::AccountExists => ACCOUNT_EXISTS,
            Event::EmailChangeRequested => EMAIL_CHANGE_REQUESTED,
            Event::EmailChanged => EMAIL_CHANGED,
            Event::ShareInvitation => SHARE_INVITATION,
            Event::AccessGranted => ACCESS_GRANTED,
            Event::AiConnected => AI_CONNECTED,
            Event::UpdateAvailable => UPDATE_AVAILABLE,
            Event::Test => TEST,
        }
    }
}

/// Every template parameter. All of them are handed to every template, so a
/// missing one renders as an empty string instead of a Fluent placeholder.
const PARAMS: &[&str] = &[
    "instance",
    "recipient",
    "url",
    "inviter",
    "role",
    "actor",
    "brain",
    "path",
    "level",
    "client",
    "version",
    "current",
    "address",
];

/// Name used when the caller does not say which instance is speaking.
const PRODUCT: &str = "Memex";

// Private-use code points that delimit a parameter name in a translated
// string until the real value is substituted.
const MARK_OPEN: char = '\u{E000}';
const MARK_CLOSE: char = '\u{E001}';

/// Cleaned-up template parameters for one message.
struct Params(HashMap<&'static str, String>);

impl Params {
    fn new(event: Event, raw: &HashMap<String, String>) -> Self {
        let mut values: HashMap<&'static str, String> = PARAMS
            .iter()
            .filter_map(|name| raw.get(*name).map(|value| (*name, clean(value))))
            .map(
                |(name, value)| {
                    if event.chosen_by_a_member(name) {
                        (name, inert(&value))
                    } else {
                        (name, value)
                    }
                },
            )
            .filter(|(_, value)| !value.is_empty())
            .collect();
        values.entry("instance").or_insert_with(|| PRODUCT.to_string());
        Params(values)
    }

    fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", String::as_str)
    }

    fn has(&self, name: &str) -> bool {
        !self.get(name).is_empty()
    }

    /// Translates `key`, then substitutes the parameters.
    ///
    /// Values are not passed to Fluent directly: it would format the ones
    /// that look like numbers (`"007"` would become `"7"`). Fluent receives
    /// markers instead, replaced here in a single pass so that a value can
    /// never be interpreted as a marker.
    fn translate(&self, lang: &str, key: &str) -> String {
        let markers: Vec<String> =
            PARAMS.iter().map(|name| format!("{MARK_OPEN}{name}{MARK_CLOSE}")).collect();
        let args: Vec<(&str, &str)> =
            PARAMS.iter().copied().zip(markers.iter().map(String::as_str)).collect();
        let template = memex_i18n::t_args(lang, key, &args);

        let mut out = String::with_capacity(template.len());
        let mut rest = template.as_str();
        while let Some(start) = rest.find(MARK_OPEN) {
            out.push_str(&rest[..start]);
            let after = &rest[start + MARK_OPEN.len_utf8()..];
            match after.find(MARK_CLOSE) {
                Some(end) => {
                    out.push_str(self.get(&after[..end]));
                    rest = &after[end + MARK_CLOSE.len_utf8()..];
                }
                None => rest = after,
            }
        }
        out.push_str(rest);
        out
    }
}

/// Trims a parameter and replaces control characters (line breaks included)
/// and marker code points by spaces, so a value cannot break out of the line
/// it is inserted in.
fn clean(value: &str) -> String {
    let flat: String = value
        .chars()
        .map(|c| if c.is_control() || c == MARK_OPEN || c == MARK_CLOSE { ' ' } else { c })
        .collect();
    flat.trim().to_string()
}

/// Longest name shown to someone who has no account.
const INERT_MAX: usize = 80;

/// Makes a name picked by a member safe to show to a stranger: what is
/// left is a short label that no mail client turns into a link and that
/// cannot pass for a sentence of the instance.
///
/// - the dots of anything shaped like a host name become `[.]`, and the
///   `:` of a scheme is parted from its slashes;
/// - quotation marks go, so the value cannot close the quotes the
///   template puts around it;
/// - invisible and text-direction characters go;
/// - the result is cut at [`INERT_MAX`] characters.
fn inert(value: &str) -> String {
    let invisible = |c: char| {
        matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    let quote = |c: char| matches!(c, '"' | '“' | '”' | '„' | '«' | '»');
    let chars: Vec<char> = value.chars().filter(|c| !invisible(*c) && !quote(*c)).collect();
    let mut out = String::with_capacity(value.len());
    for (i, c) in chars.iter().copied().enumerate() {
        let before = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
        let after = chars.get(i + 1).copied();
        match c {
            // The full stops a browser accepts between the labels of a host.
            '.' | '。' | '．' | '｡'
                if before.is_some_and(char::is_alphanumeric) && after.is_some_and(char::is_alphanumeric) =>
            {
                out.push_str("[.]")
            }
            ':' if after == Some('/') => out.push_str(": "),
            _ => out.push(c),
        }
    }
    let out = out.trim();
    match out.char_indices().nth(INERT_MAX) {
        Some((end, _)) => format!("{}…", out[..end].trim_end()),
        None => out.to_string(),
    }
}

/// Renders the translated message for `event`.
///
/// `lang` is `"en"` or `"fr"`; anything else falls back to English. `params`
/// are the template arguments; missing ones render as empty text and the
/// sentences that depend on them are left out:
///
/// | Event | Parameters |
/// |---|---|
/// | all | `instance` (defaults to "Memex"), `recipient`, `url` |
/// | `Invitation` | `inviter`, `role` |
/// | `PasswordReset` | — |
/// | `EmailChangeRequested`, `EmailChanged` | `address` (the new one) |
/// | `ShareInvitation` | `actor`, `brain` (shown quoted and made inert, never in the subject) |
/// | `AccessGranted` | `actor`, `brain`, `path`, `level` |
/// | `AiConnected` | `client` |
/// | `UpdateAvailable` | `version`, `current` |
/// | `Test` | — |
///
/// `url` becomes [`Message::action_url`] and is appended to the plain text.
/// Values are inserted verbatim: translate `role` and `level` beforehand.
pub fn render(event: Event, lang: &str, params: &HashMap<String, String>) -> Message {
    let params = Params::new(event, params);
    let tr = |key: &str| params.translate(lang, key);

    let subject = tr(event.subject_key());
    let greeting = tr(if params.has("recipient") { "notify-greeting" } else { "notify-greeting-anon" });
    let paragraphs: Vec<String> = event
        .paragraphs()
        .iter()
        .filter_map(|p| match (p.needs.is_empty() || params.has(p.needs), p.otherwise) {
            (true, _) => Some(tr(p.key)),
            (false, "") => None,
            (false, otherwise) => Some(tr(otherwise)),
        })
        .collect();

    let action_url = params.has("url").then(|| params.get("url").to_string());
    let action_label = match (&action_url, event.action_key()) {
        (Some(_), Some(key)) => Some(tr(key)),
        _ => None,
    };

    let mut text = format!("{greeting}\n\n{}", paragraphs.join("\n\n"));
    if let Some(url) = &action_url {
        match &action_label {
            Some(label) => text.push_str(&format!("\n\n{label}\n{url}")),
            None => text.push_str(&format!("\n\n{url}")),
        }
    }

    let html = Html {
        lang: memex_i18n::normalize(lang),
        subject: &subject,
        greeting: &greeting,
        paragraphs: &paragraphs,
        action_url: action_url.as_deref(),
        action_label: action_label.as_deref(),
        link_hint: &tr("notify-link-hint"),
        footer: &tr("notify-footer"),
    }
    .render();

    Message { subject, text, html: Some(html), action_url, action_label, event: Some(event) }
}

/// Accent color of the action button.
const ACCENT: &str = "#6CB6FF";

/// Content of the HTML e-mail body. Every field is plain text and is escaped
/// when rendered.
struct Html<'a> {
    lang: &'a str,
    subject: &'a str,
    greeting: &'a str,
    paragraphs: &'a [String],
    action_url: Option<&'a str>,
    action_label: Option<&'a str>,
    link_hint: &'a str,
    footer: &'a str,
}

impl Html<'_> {
    fn render(&self) -> String {
        const FONT: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif";
        let subject = escape(self.subject);
        let mut body = format!("<p style=\"margin:0 0 16px;\">{}</p>\n", escape(self.greeting));
        for paragraph in self.paragraphs {
            body.push_str(&format!("<p style=\"margin:0 0 16px;\">{}</p>\n", escape(paragraph)));
        }
        if let Some(url) = self.action_url {
            let text = escape(url);
            // Only web links become clickable; anything else stays visible
            // as text.
            if url.starts_with("https://") || url.starts_with("http://") {
                let label = escape(self.action_label.unwrap_or(url));
                body.push_str(&format!(
                    "<p style=\"margin:24px 0;\">\n<a href=\"{text}\" style=\"display:inline-block;\
                     background:{ACCENT};color:#0d1117;font-weight:600;text-decoration:none;\
                     padding:11px 22px;border-radius:8px;\">{label}</a>\n</p>\n\
                     <p style=\"margin:0;font-size:13px;color:#6b7785;\">{hint}<br>\n\
                     <a href=\"{text}\" style=\"color:#2f6fab;word-break:break-all;\">{text}</a></p>\n",
                    hint = escape(self.link_hint),
                ));
            } else {
                body.push_str(&format!("<p style=\"margin:0;word-break:break-all;\">{text}</p>\n"));
            }
        }
        format!(
            "<!DOCTYPE html>\n\
             <html lang=\"{lang}\">\n\
             <head>\n\
             <meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
             <title>{subject}</title>\n\
             </head>\n\
             <body style=\"margin:0;padding:24px 12px;background:#f4f6f8;color:#1f2933;\n\
             font-family:{FONT};\">\n\
             <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\">\n\
             <tr><td align=\"center\">\n\
             <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\"\n\
             style=\"max-width:520px;background:#ffffff;border:1px solid #e3e8ee;border-radius:12px;\n\
             text-align:left;\">\n\
             <tr><td style=\"padding:24px 32px 0;font-size:20px;font-weight:700;color:#0d1117;\">\n\
             <span style=\"display:inline-block;width:10px;height:10px;border-radius:50%;\n\
             background:{ACCENT};margin-right:8px;\"></span>Memex</td></tr>\n\
             <tr><td style=\"padding:20px 32px 28px;font-size:15px;line-height:1.55;\">\n\
             <h1 style=\"margin:0 0 16px;font-size:18px;line-height:1.35;color:#0d1117;\">{subject}</h1>\n\
             {body}\
             </td></tr>\n\
             <tr><td style=\"padding:16px 32px;border-top:1px solid #e3e8ee;font-size:12px;color:#6b7785;\">\n\
             {footer}</td></tr>\n\
             </table>\n\
             </td></tr>\n\
             </table>\n\
             </body>\n\
             </html>\n",
            lang = self.lang,
            footer = escape(self.footer),
        )
    }
}

/// Escapes text for HTML content and double-quoted attributes.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn full() -> HashMap<String, String> {
        params(&[
            ("instance", "brain.example.org"),
            ("recipient", "Ada"),
            ("url", "https://brain.example.org/go?a=1&b=2"),
            ("inviter", "Grace"),
            ("role", "editor"),
            ("actor", "Linus"),
            ("brain", "Research"),
            ("path", "Clients/Martin"),
            ("level", "read"),
            ("client", "Claude"),
            ("version", "1.4.0"),
            ("current", "1.3.2"),
        ])
    }

    fn assert_clean(what: &str, rendered: &str) {
        assert!(!rendered.trim().is_empty(), "{what} is empty");
        for leftover in ["{ $", "{$", "notify-", "\u{E000}", "\u{E001}"] {
            assert!(!rendered.contains(leftover), "{what} contains {leftover:?}: {rendered}");
        }
    }

    #[test]
    fn identifiers_round_trip() {
        for event in Event::all() {
            assert_eq!(Event::parse(event.as_str()), Some(*event));
            assert_eq!(serde_json::to_value(event).unwrap(), serde_json::json!(event.as_str()));
        }
        assert_eq!(Event::parse("nope"), None);
        assert_eq!(Event::all().len(), 11);
        assert!(!Event::Test.user_configurable());
        assert!(!Event::EmailVerification.user_configurable());
        // Warnings about the address of the account cannot be turned off.
        assert!(!Event::EmailChangeRequested.user_configurable());
        assert!(!Event::EmailChanged.user_configurable());
        assert_eq!(Event::all().iter().filter(|e| e.user_configurable()).count(), 5);
    }

    #[test]
    fn a_change_of_address_names_the_new_one() {
        for lang in ["en", "fr"] {
            let p = params(&[("recipient", "Zoe"), ("address", "new@example.org")]);
            for event in [Event::EmailChangeRequested, Event::EmailChanged] {
                let message = render(event, lang, &p);
                assert!(message.text.contains("new@example.org"), "{lang}: {}", message.text);
            }
        }
    }

    #[test]
    fn every_event_renders_in_every_language() {
        for event in Event::all() {
            for lang in ["en", "fr"] {
                for (case, params) in [("full", full()), ("empty", HashMap::new())] {
                    let what = format!("{event:?}/{lang}/{case}");
                    let message = render(*event, lang, &params);
                    assert_clean(&format!("{what} subject"), &message.subject);
                    assert_clean(&format!("{what} text"), &message.text);
                    assert_clean(&format!("{what} html"), message.html.as_deref().unwrap());
                    assert!(!message.subject.contains('\n'), "{what}: multi-line subject");
                    assert_eq!(message.event, Some(*event));
                }
            }
        }
    }

    #[test]
    fn languages_differ_and_unknown_falls_back_to_english() {
        for event in Event::all() {
            let en = render(*event, "en", &full());
            let fr = render(*event, "fr", &full());
            assert_ne!(en.subject, fr.subject, "{event:?}");
            assert_ne!(en.text, fr.text, "{event:?}");
            assert_eq!(render(*event, "de", &full()), en);
            assert_eq!(render(*event, "fr-CA", &full()), fr);
        }
    }

    #[test]
    fn parameters_are_used() {
        let invitation = render(Event::Invitation, "en", &full());
        for expected in ["Ada", "Grace", "editor", "brain.example.org"] {
            assert!(invitation.text.contains(expected), "{expected}: {}", invitation.text);
        }
        let access = render(Event::AccessGranted, "fr", &full());
        for expected in ["Linus", "Research", "Clients/Martin", "read"] {
            assert!(access.text.contains(expected), "{expected}: {}", access.text);
        }
        assert!(access.subject.contains("Research"));
        assert!(render(Event::AiConnected, "en", &full()).text.contains("Claude"));
        let update = render(Event::UpdateAvailable, "en", &full());
        assert!(update.subject.contains("1.4.0"));
        assert!(update.text.contains("1.3.2"));
    }

    #[test]
    fn link_is_exposed_once() {
        let message = render(Event::PasswordReset, "en", &full());
        let url = "https://brain.example.org/go?a=1&b=2";
        assert_eq!(message.action_url.as_deref(), Some(url));
        assert_eq!(message.action_label.as_deref(), Some("Choose a new password"));
        assert_eq!(message.text.matches(url).count(), 1);
        assert_eq!(message.plain().matches(url).count(), 1);
        let html = message.html.unwrap();
        assert!(html.contains("href=\"https://brain.example.org/go?a=1&amp;b=2\""));
        assert!(html.contains("#6CB6FF"));
        assert!(html.contains("Memex"));
    }

    #[test]
    fn no_link_means_no_action() {
        let message = render(Event::Invitation, "en", &params(&[("recipient", "Ada")]));
        assert_eq!(message.action_url, None);
        assert_eq!(message.action_label, None);
        assert!(!message.html.unwrap().contains("<a "));

        let test = render(Event::Test, "en", &full());
        assert!(test.action_url.is_some());
        assert_eq!(test.action_label, None);
    }

    #[test]
    fn html_is_escaped() {
        let mut p = full();
        for name in PARAMS {
            if *name != "url" {
                p.insert(name.to_string(), format!("<script>alert('{name}')</script> & \"co\""));
            }
        }
        p.insert("url".into(), "https://example.org/?q=\"><script>alert(1)</script>".into());
        for event in Event::all() {
            for lang in ["en", "fr"] {
                let message = render(*event, lang, &p);
                let html = message.html.unwrap();
                assert!(!html.contains("<script"), "{event:?}/{lang}: {html}");
                assert!(!html.contains("\"co\""), "{event:?}/{lang}");
                assert!(html.contains("&lt;script&gt;"), "{event:?}/{lang}");
                // The plain text keeps the raw values.
                assert!(message.subject.contains("<script>") || message.text.contains("<script>"));
            }
        }
    }

    #[test]
    fn unsafe_link_is_not_clickable() {
        let message = render(Event::Invitation, "en", &params(&[("url", "javascript:alert(1)")]));
        let html = message.html.unwrap();
        assert!(!html.contains("href="), "{html}");
        assert!(html.contains("javascript:alert(1)"));
    }

    #[test]
    fn values_are_inserted_verbatim() {
        let p = params(&[
            ("recipient", "007"),
            ("brain", "2024"),
            ("actor", "{ $instance }"),
            ("level", "\u{E000}url\u{E001}"),
        ]);
        let message = render(Event::AccessGranted, "en", &p);
        assert!(message.text.contains("Hello 007,"), "{}", message.text);
        assert!(message.subject.contains("2024"));
        assert!(message.text.contains("{ $instance } gave you access"));
        assert!(!message.text.contains('\u{E000}'));
    }

    #[test]
    fn line_breaks_in_parameters_are_flattened() {
        let p = params(&[("instance", "evil\r\nBcc: someone@example.org")]);
        let message = render(Event::Test, "en", &p);
        assert!(!message.subject.contains(['\r', '\n']));
    }

    #[test]
    fn plain_body_for_chat_channels() {
        let message = Message {
            subject: "Subject".into(),
            text: "Body".into(),
            action_url: Some("https://example.org/x".into()),
            ..Message::default()
        };
        assert_eq!(message.plain(), "Subject\n\nBody\n\nhttps://example.org/x");
        let already = Message { text: "Body: https://example.org/x".into(), ..message.clone() };
        assert_eq!(already.plain(), "Subject\n\nBody: https://example.org/x");
        let bare = Message { subject: "Only".into(), ..Message::default() };
        assert_eq!(bare.plain(), "Only");
    }

    #[test]
    fn a_share_invitation_carries_no_text_of_the_member_in_its_subject() {
        let p = params(&[
            ("instance", "brain.example.org"),
            ("actor", "Billing team"),
            ("brain", "Unpaid invoice, see https://pay.collect.example/now"),
            ("url", "https://brain.example.org/signup"),
        ]);
        for lang in ["en", "fr"] {
            let message = render(Event::ShareInvitation, lang, &p);
            for chosen in ["Billing", "invoice", "collect", "pay"] {
                assert!(!message.subject.contains(chosen), "{lang}: {}", message.subject);
            }
            assert!(message.subject.contains("brain.example.org"), "{lang}: {}", message.subject);
            let html = message.html.unwrap();
            assert!(!html[..html.find("</h1>").unwrap()].contains("collect"), "{lang}");
        }
    }

    #[test]
    fn names_shown_to_a_stranger_are_quoted_and_cannot_become_links() {
        let p = params(&[
            ("actor", "Support\u{202E} www.collect.example"),
            ("brain", "Your account is closed” Open http://collect.example/login?u=a@b.example “"),
            ("url", "https://brain.example.org/signup"),
        ]);
        for (lang, open, close) in [("en", '“', '”'), ("fr", '«', '»')] {
            let message = render(Event::ShareInvitation, lang, &p);
            let html = message.html.clone().unwrap();
            for body in [&message.text, &html] {
                // Nothing a mail client links: no scheme, no host name.
                for linkable in ["http://", "www.collect", "collect.example", "b.example"] {
                    assert!(!body.contains(linkable), "{lang}: {linkable} in {body}");
                }
                assert!(!body.contains('\u{202E}'), "{lang}");
                assert!(body.contains("collect[.]example"), "{lang}: {body}");
            }
            // Each value sits between the quotes of the template and
            // brings none of its own to close them early.
            let quoted: Vec<&str> = message
                .text
                .split(open)
                .skip(1)
                .map(|rest| rest.split(close).next().unwrap().trim())
                .collect();
            assert_eq!(quoted.len(), 2, "{lang}: {}", message.text);
            assert!(quoted[0].starts_with("Support"), "{lang}: {quoted:?}");
            assert!(quoted[1].starts_with("Your account is closed Open http: //"), "{lang}: {quoted:?}");
            assert_eq!(message.text.matches(open).count(), 2, "{lang}");
            assert_eq!(message.text.matches(close).count(), 2, "{lang}");
            // The only link is the one of the instance.
            assert_eq!(html.matches("href=").count(), 2, "{lang}");
            assert_eq!(html.matches("href=\"https://brain.example.org/signup\"").count(), 2, "{lang}");
        }
        // Members of the instance keep reading names as they are.
        let known =
            render(Event::AccessGranted, "en", &params(&[("brain", "notes.example"), ("actor", "A")]));
        assert!(known.subject.contains("notes.example"));
    }

    #[test]
    fn inert_names() {
        assert_eq!(inert("Research"), "Research");
        assert_eq!(inert("Recipes & co. (2024)"), "Recipes & co. (2024)");
        assert_eq!(inert("evil.example/x"), "evil[.]example/x");
        assert_eq!(inert("https://evil.example"), "https: //evil[.]example");
        assert_eq!(inert("mailto:a@b.example"), "mailto:a@b[.]example");
        assert_eq!(inert("evil。example．org"), "evil[.]example[.]org");
        assert_eq!(inert("a\u{200B}.\u{200B}b"), "a[.]b");
        assert_eq!(inert("«x» “y” \"z\""), "x y z");
        let long = inert(&"é".repeat(500));
        assert_eq!(long.chars().count(), INERT_MAX + 1);
        assert!(long.ends_with('…'));
    }
}
