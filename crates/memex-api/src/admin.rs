//! Administration rules shared by the HTTP API and the `memex` command-line
//! tool: instance settings and notification channels.
//!
//! Both act on the same database, so the validation lives here once. The
//! running server reads settings and channels from the database every time
//! it needs them: a change made from the command line applies immediately,
//! without a restart.

use memex_core::{new_id, now, Error, Result};
use memex_notify::outgoing::Policy;
use memex_notify::{AddressKind, Event, NotifyError};
use memex_store::{NotifyChannel, Store};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Accepted values of the `update_mode` setting; the second one is the default.
pub const UPDATE_MODES: &[&str] = &["auto", "notify", "manual"];
/// Update mode of an instance that never chose one.
pub const DEFAULT_UPDATE_MODE: &str = "notify";

/// Longest instance or channel name kept.
const NAME_MAX: usize = 60;

fn clean_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(NAME_MAX).collect()
}

/// Stores the display name of the instance (trimmed, at most 60 characters).
pub fn set_instance_name(store: &Store, name: &str) -> Result<()> {
    store.set_setting("instance_name", &clean_name(name))
}

/// Stores whether members may create brains.
pub fn set_allow_member_brains(store: &Store, allowed: bool) -> Result<()> {
    store.set_setting("allow_member_brains", if allowed { "true" } else { "false" })
}

/// Accepted values of the `registration` setting; the first one is the default.
pub const REGISTRATION_MODES: &[&str] = &["closed", "open"];

/// Whole-number settings where 0 means "no limit": the cap on the number
/// of accounts, and the two per-member quotas.
pub const LIMIT_SETTINGS: &[&str] = &["max_accounts", "max_brains_per_member", "max_storage_mb_per_member"];
/// Settings holding the address of a legal page shown at sign-up.
pub const LINK_SETTINGS: &[&str] = &["terms_url", "privacy_url"];

/// Largest value accepted for a limit; far above any real use, and small
/// enough that mebibytes still fit in an `i64` once turned into bytes.
pub const LIMIT_MAX: i64 = 1_000_000_000;

/// True when an enabled channel can write to an e-mail address.
pub fn has_email_channel(store: &Store) -> Result<bool> {
    Ok(store.list_notify_channels()?.iter().any(|c| {
        c.enabled && memex_notify::provider(&c.kind).is_some_and(|p| p.address == AddressKind::Email)
    }))
}

/// Opens or closes registration.
///
/// Opening needs a channel that sends e-mail: without one nobody could
/// confirm their address, so nobody could ever sign in. It also lets
/// members create brains (`allow_member_brains`), because an account that
/// can hold nothing is of no use to someone who signed up on their own;
/// the administrator can turn that back off afterwards. Closing changes
/// nothing else: the accounts created while registration was open, and
/// the brains created then or by them, stay out of the administrators'
/// reach (see `memex_service::Service::admin_reads`).
pub fn set_registration(store: &Store, mode: &str) -> Result<()> {
    if !REGISTRATION_MODES.contains(&mode) {
        return Err(Error::invalid("error-invalid", "registration must be closed or open"));
    }
    if mode == "open" {
        if !has_email_channel(store)? {
            return Err(Error::conflict(
                "error-registration-no-email",
                "open registration needs an e-mail channel: add one in the notification settings first",
            ));
        }
        if store.get_setting("registration")?.as_deref() != Some("open") {
            set_allow_member_brains(store, true)?;
        }
    }
    store.set_setting("registration", mode)
}

/// Stores one of [`LIMIT_SETTINGS`]; 0 removes the limit.
pub fn set_limit(store: &Store, key: &str, value: i64) -> Result<()> {
    if !LIMIT_SETTINGS.contains(&key) {
        return Err(Error::invalid("error-invalid", "unknown limit"));
    }
    if !(0..=LIMIT_MAX).contains(&value) {
        return Err(Error::invalid("error-invalid", format!("{key} must be between 0 and {LIMIT_MAX}")));
    }
    store.set_setting(key, &value.to_string())
}

/// Longest retention of the trash that can be set, in days.
pub const TRASH_RETENTION_MAX: i64 = 36_500;

/// Stores after how many days a deleted brain is destroyed; 0 keeps the
/// trash for ever.
pub fn set_trash_retention(store: &Store, days: i64) -> Result<()> {
    if !(0..=TRASH_RETENTION_MAX).contains(&days) {
        return Err(Error::invalid(
            "error-invalid",
            format!("trash_retention_days must be between 0 and {TRASH_RETENTION_MAX}"),
        ));
    }
    store.set_setting(memex_service::TRASH_RETENTION_DAYS, &days.to_string())
}

/// Failed sign-ins accepted from one client address within the window.
pub const LOGIN_ATTEMPTS: &str = "login_attempts";
/// Failed sign-ins accepted for one account within the window.
pub const LOGIN_ACCOUNT_ATTEMPTS: &str = "login_account_attempts";
/// Length of the window over which failed sign-ins are counted, in minutes.
pub const LOGIN_WINDOW_MINUTES: &str = "login_window_minutes";
/// The settings that bound failed sign-ins.
pub const LOGIN_SETTINGS: &[&str] = &[LOGIN_ATTEMPTS, LOGIN_ACCOUNT_ATTEMPTS, LOGIN_WINDOW_MINUTES];

/// `(default, smallest, largest)` value of one of [`LOGIN_SETTINGS`].
///
/// None can be turned off: a count is at least 1 and the window at least
/// a minute. The largest count is far above what any address shared by
/// many people needs; the longest window is a day.
pub fn login_setting_range(key: &str) -> Option<(i64, i64, i64)> {
    match key {
        LOGIN_ATTEMPTS | LOGIN_ACCOUNT_ATTEMPTS => Some((10, 1, 100_000)),
        LOGIN_WINDOW_MINUTES => Some((5, 1, 1440)),
        _ => None,
    }
}

/// Stores one of [`LOGIN_SETTINGS`].
pub fn set_login_setting(store: &Store, key: &str, value: i64) -> Result<()> {
    let Some((_, min, max)) = login_setting_range(key) else {
        return Err(Error::invalid("error-invalid", "unknown sign-in setting"));
    };
    if !(min..=max).contains(&value) {
        return Err(Error::invalid("error-invalid", format!("{key} must be between {min} and {max}")));
    }
    store.set_setting(key, &value.to_string())
}

/// How many failed sign-ins are accepted, and over how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct LoginLimits {
    /// Per client address.
    pub attempts: i64,
    /// Per account.
    pub account_attempts: i64,
    pub window_minutes: i64,
}

/// The limits on failed sign-ins as set, or their defaults. A stored value
/// that is not a number within its range counts as not set.
pub fn login_limits(store: &Store) -> LoginLimits {
    let read = |key: &str| {
        let (default, min, max) = login_setting_range(key).expect("a sign-in setting");
        store
            .get_setting(key)
            .ok()
            .flatten()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| (min..=max).contains(v))
            .unwrap_or(default)
    };
    LoginLimits {
        attempts: read(LOGIN_ATTEMPTS),
        account_attempts: read(LOGIN_ACCOUNT_ATTEMPTS),
        window_minutes: read(LOGIN_WINDOW_MINUTES),
    }
}

/// Accepted values of the `brain_encryption` setting; the first one is
/// the default.
pub const ENCRYPTION_MODES: &[&str] = &["off", "optional", "default"];

/// Stores whether people may encrypt their brains. Turning it off stops
/// the offer; brains that are encrypted stay so and stay usable.
pub fn set_brain_encryption(store: &Store, mode: &str) -> Result<()> {
    if !ENCRYPTION_MODES.contains(&mode) {
        return Err(Error::invalid("error-invalid", "brain_encryption must be off, optional or default"));
    }
    store.set_setting(memex_core::BRAIN_ENCRYPTION, mode)
}

/// Stores one of [`LINK_SETTINGS`]: an `http(s)` address, or nothing.
pub fn set_link(store: &Store, key: &str, url: &str) -> Result<()> {
    if !LINK_SETTINGS.contains(&key) {
        return Err(Error::invalid("error-invalid", "unknown link"));
    }
    let url = url.trim();
    let valid = url.is_empty()
        || (url.len() <= 500
            && url::Url::parse(url)
                .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some()));
    if !valid {
        return Err(Error::invalid("error-invalid", format!("{key} must be an http(s) address")));
    }
    store.set_setting(key, url)
}

/// The settings of a public instance, as stored.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct Hosting {
    /// `closed` or `open`.
    pub registration: String,
    /// Whether an e-mail channel exists; registration is only really open
    /// with one.
    pub email_channel: bool,
    pub max_accounts: i64,
    pub max_brains_per_member: i64,
    pub max_storage_mb_per_member: i64,
    pub terms_url: String,
    pub privacy_url: String,
}

impl Hosting {
    /// Whether sign-ups are accepted right now.
    pub fn accepts_sign_ups(&self) -> bool {
        self.registration == "open" && self.email_channel
    }
}

pub fn hosting(store: &Store) -> Result<Hosting> {
    let text = |key: &str| Ok::<_, Error>(store.get_setting(key)?.unwrap_or_default());
    let number = |key: &str| Ok::<_, Error>(text(key)?.trim().parse::<i64>().unwrap_or(0).max(0));
    Ok(Hosting {
        registration: if text("registration")? == "open" { "open" } else { "closed" }.to_string(),
        email_channel: has_email_channel(store)?,
        max_accounts: number("max_accounts")?,
        max_brains_per_member: number("max_brains_per_member")?,
        max_storage_mb_per_member: number("max_storage_mb_per_member")?,
        terms_url: text("terms_url")?,
        privacy_url: text("privacy_url")?,
    })
}

/// Stores the update mode after checking it is one of [`UPDATE_MODES`].
pub fn set_update_mode(store: &Store, mode: &str) -> Result<()> {
    if !UPDATE_MODES.contains(&mode) {
        return Err(Error::invalid("error-invalid", "update_mode must be auto, notify or manual"));
    }
    store.set_setting("update_mode", mode)
}

/// What to change on a notification channel; `None` leaves a part as it is.
#[derive(Debug, Clone, Default)]
pub struct ChannelChange {
    pub name: Option<String>,
    /// Provider fields. Secrets left out or empty keep their stored value;
    /// an explicit JSON `null` clears one.
    pub config: Option<Value>,
    pub enabled: Option<bool>,
}

/// What notification channels may connect to: public addresses over
/// `https`, unless the operator allowed private destinations in the
/// configuration file (`notify_allow_private`).
pub fn notify_policy(allow_private: bool) -> Policy {
    Policy { allow_private, is_public: memex_auth::oauth::ip_is_public }
}

fn check_config(kind: &str, config: &Value, policy: Policy) -> Result<()> {
    memex_notify::build(kind, config, policy)
        .map(|_| ())
        .map_err(|e| Error::invalid("error-invalid", e.to_string()))
}

fn channel_name(name: Option<&str>, fallback: &str) -> String {
    let name = clean_name(name.unwrap_or_default());
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

/// Creates a channel of the provider `kind` after validating its
/// configuration. Enabled unless the change says otherwise.
pub fn create_channel(
    store: &Store,
    kind: &str,
    change: ChannelChange,
    policy: Policy,
) -> Result<NotifyChannel> {
    if memex_notify::provider(kind).is_none() {
        return Err(Error::invalid("error-invalid", "unknown channel kind"));
    }
    let config = memex_notify::merge_config(kind, &json!({}), &change.config.unwrap_or_else(|| json!({})));
    check_config(kind, &config, policy)?;
    let channel = NotifyChannel {
        id: new_id(),
        name: channel_name(change.name.as_deref(), kind),
        kind: kind.to_string(),
        config,
        enabled: change.enabled.unwrap_or(true),
        created_at: now(),
    };
    store.upsert_notify_channel(&channel)?;
    Ok(channel)
}

/// Applies a change to the channel `id`. The resulting configuration is
/// validated before anything is stored.
///
/// A change of where the channel connects (host, port, URL, encryption)
/// is refused unless it comes with every secret the channel stores:
/// whoever edits a channel cannot read its secrets, and must not be able
/// to have them sent somewhere else.
pub fn update_channel(
    store: &Store,
    id: &str,
    change: ChannelChange,
    policy: Policy,
) -> Result<NotifyChannel> {
    let mut channel = store.get_notify_channel(id)?.ok_or_else(|| Error::not_found("channel"))?;
    if let Some(new) = &change.config {
        let kept = memex_notify::secrets_to_confirm(&channel.kind, &channel.config, new);
        if !kept.is_empty() {
            return Err(Error::invalid(
                "error-channel-secrets-required",
                format!(
                    "the destination of this channel changes: enter its secrets again ({})",
                    kept.join(", ")
                ),
            ));
        }
        channel.config = memex_notify::merge_config(&channel.kind, &channel.config, new);
        check_config(&channel.kind, &channel.config, policy)?;
    }
    if change.name.is_some() {
        channel.name = channel_name(change.name.as_deref(), &channel.kind);
    }
    if let Some(enabled) = change.enabled {
        channel.enabled = enabled;
    }
    store.upsert_notify_channel(&channel)?;
    Ok(channel)
}

/// Sends the test message through `channel`, built from its stored
/// configuration. The error carries the provider's answer: it is for
/// someone at the server (the command line), not for an API response.
pub async fn send_test(
    channel: &NotifyChannel,
    to: &str,
    lang: &str,
    recipient: &str,
    instance: &str,
    policy: Policy,
) -> std::result::Result<(), NotifyError> {
    let params: HashMap<String, String> = [("recipient", recipient), ("instance", instance)]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let built = memex_notify::build(&channel.kind, &channel.config, policy)?;
    built.send(to, &memex_notify::render(Event::Test, lang, &params)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRICT: Policy = Policy { allow_private: false, is_public: memex_auth::oauth::ip_is_public };

    #[test]
    fn channels_are_validated_and_secrets_survive_an_edit() {
        let store = Store::memory().unwrap();
        let bad = ChannelChange { config: Some(json!({ "from": "a@example.org" })), ..Default::default() };
        assert!(create_channel(&store, "resend", bad, STRICT).is_err(), "the API key is required");
        assert!(create_channel(&store, "carrier-pigeon", ChannelChange::default(), STRICT).is_err());
        assert!(store.list_notify_channels().unwrap().is_empty());

        let created = create_channel(
            &store,
            "resend",
            ChannelChange {
                name: Some("  Mail\u{7} ".into()),
                config: Some(json!({ "api_key": "re_secret", "from": "Memex <memex@example.org>" })),
                enabled: None,
            },
            STRICT,
        )
        .unwrap();
        assert_eq!((created.name.as_str(), created.enabled), ("Mail", true));

        // An edit that leaves the secret blank keeps it.
        let edited = update_channel(
            &store,
            &created.id,
            ChannelChange {
                config: Some(json!({ "api_key": "", "from": "ops@example.org" })),
                enabled: Some(false),
                ..Default::default()
            },
            STRICT,
        )
        .unwrap();
        assert_eq!(edited.config, json!({ "api_key": "re_secret", "from": "ops@example.org" }));
        assert!(!edited.enabled);

        // An invalid edit stores nothing.
        let broken =
            ChannelChange { config: Some(json!({ "from": "not an address" })), ..Default::default() };
        assert!(update_channel(&store, &created.id, broken, STRICT).is_err());
        assert_eq!(store.get_notify_channel(&created.id).unwrap().unwrap(), edited);
        assert!(update_channel(&store, "ghost", ChannelChange::default(), STRICT).is_err());
    }

    #[test]
    fn a_channel_keeps_no_secret_across_a_change_of_destination() {
        let store = Store::memory().unwrap();
        let edit = |id: &str, config: Value| {
            update_channel(&store, id, ChannelChange { config: Some(config), ..Default::default() }, STRICT)
        };
        let mail = email_channel(&store);
        let stored = || store.get_notify_channel(&mail.id).unwrap().unwrap().config;

        // The key was not typed again: it would leave for the new address.
        let moved = json!({ "from": "Memex <memex@example.org>", "api_base": "https://collect.example" });
        let refused = edit(&mail.id, moved.clone()).unwrap_err();
        assert_eq!(refused.code, "error-channel-secrets-required");
        assert!(refused.message.contains("api_key"), "{}", refused.message);
        assert!(!refused.message.contains("re_secret"), "{}", refused.message);
        assert_eq!(stored(), mail.config, "a refusal stores nothing");
        let blank =
            json!({ "api_key": "", "from": "memex@example.org", "api_base": "https://collect.example" });
        assert!(edit(&mail.id, blank).is_err());

        // With the key, the destination changes.
        let mut with_key = moved;
        with_key["api_key"] = json!("re_other");
        assert_eq!(edit(&mail.id, with_key.clone()).unwrap().config, with_key);
        // Other fields still change without it.
        let renamed = json!({ "from": "ops@example.org", "api_base": "https://collect.example" });
        assert_eq!(edit(&mail.id, renamed).unwrap().config["api_key"], "re_other");

        // The same for a relay: host, port and encryption decide where
        // the password goes, and whether in clear text.
        let relay = json!({
            "host": "smtp.example.org", "username": "memex", "password": "pw", "from": "memex@example.org",
        });
        let smtp = create_channel(
            &store,
            "smtp",
            ChannelChange { config: Some(relay.clone()), ..Default::default() },
            STRICT,
        )
        .unwrap();
        for (field, value) in
            [("host", json!("smtp.collect.example")), ("port", json!(2525)), ("encryption", json!("none"))]
        {
            let mut change = relay.clone();
            change["password"] = json!("");
            change[field] = value;
            let refused = edit(&smtp.id, change.clone()).unwrap_err();
            assert_eq!(refused.code, "error-channel-secrets-required", "{field}");
            change["password"] = json!("pw");
            edit(&smtp.id, change).unwrap();
            edit(&smtp.id, relay.clone()).unwrap();
        }
    }

    #[test]
    fn channels_send_to_public_https_destinations_unless_the_operator_opted_out() {
        let store = Store::memory().unwrap();
        let open = Policy { allow_private: true, ..STRICT };
        let create = |kind: &str, config: Value, policy: Policy| {
            create_channel(&store, kind, ChannelChange { config: Some(config), ..Default::default() }, policy)
        };
        for (kind, config) in [
            ("webhook", json!({ "url": "http://hooks.example.org/in" })),
            ("webhook", json!({ "url": "https://127.0.0.1:9000/in" })),
            ("webhook", json!({ "url": "https://169.254.169.254/latest/meta-data/" })),
            ("telegram", json!({ "bot_token": "1:a", "api_base": "http://10.0.0.5:8081" })),
            (
                "resend",
                json!({ "api_key": "k", "from": "memex@example.org", "api_base": "https://[fd00::1]" }),
            ),
        ] {
            assert!(create(kind, config.clone(), STRICT).is_err(), "{kind} {config}");
            create(kind, config, open).unwrap();
        }
        // A relay on the machine or its network stays an ordinary setup.
        create(
            "smtp",
            json!({ "host": "127.0.0.1", "port": 25, "from": "memex@example.org", "encryption": "none" }),
            STRICT,
        )
        .unwrap();
        // An edit is held to the same rule as a creation.
        let hook = create("webhook", json!({ "url": "https://hooks.example.org/in" }), STRICT).unwrap();
        let inward =
            ChannelChange { config: Some(json!({ "url": "https://192.168.1.1/" })), ..Default::default() };
        assert!(update_channel(&store, &hook.id, inward, STRICT).is_err());
    }

    fn email_channel(store: &Store) -> NotifyChannel {
        let config = json!({ "api_key": "re_secret", "from": "Memex <memex@example.org>" });
        create_channel(store, "resend", ChannelChange { config: Some(config), ..Default::default() }, STRICT)
            .unwrap()
    }

    #[test]
    fn registration_opens_only_with_an_e_mail_channel() {
        let store = Store::memory().unwrap();
        assert_eq!(hosting(&store).unwrap().registration, "closed");
        assert!(set_registration(&store, "sometimes").is_err());
        assert_eq!(set_registration(&store, "open").unwrap_err().code, "error-registration-no-email");
        // A webhook reaches a team, not a person's mailbox.
        let hook = json!({ "url": "https://example.org/hook" });
        create_channel(&store, "webhook", ChannelChange { config: Some(hook), ..Default::default() }, STRICT)
            .unwrap();
        assert!(set_registration(&store, "open").is_err());
        assert_eq!(store.get_setting("allow_member_brains").unwrap(), None, "a refusal changes nothing");

        let channel = email_channel(&store);
        set_registration(&store, "open").unwrap();
        assert!(hosting(&store).unwrap().accepts_sign_ups());
        // Opening lets members create brains; the administrator may then
        // decide otherwise, and saving "open" again respects that.
        assert_eq!(store.get_setting("allow_member_brains").unwrap().as_deref(), Some("true"));
        set_allow_member_brains(&store, false).unwrap();
        set_registration(&store, "open").unwrap();
        assert_eq!(store.get_setting("allow_member_brains").unwrap().as_deref(), Some("false"));

        // The channel goes away: the setting stays, sign-ups stop.
        let off = ChannelChange { enabled: Some(false), ..Default::default() };
        update_channel(&store, &channel.id, off, STRICT).unwrap();
        let now = hosting(&store).unwrap();
        assert_eq!((now.registration.as_str(), now.accepts_sign_ups()), ("open", false));
        set_registration(&store, "closed").unwrap();
        assert_eq!(store.get_setting("allow_member_brains").unwrap().as_deref(), Some("false"));
    }

    #[test]
    fn limits_and_links_are_checked() {
        let store = Store::memory().unwrap();
        for key in LIMIT_SETTINGS {
            assert!(set_limit(&store, key, -1).is_err());
            assert!(set_limit(&store, key, LIMIT_MAX + 1).is_err());
            set_limit(&store, key, 10).unwrap();
        }
        assert!(set_limit(&store, "instance_name", 3).is_err());
        let stored = hosting(&store).unwrap();
        assert_eq!(
            (stored.max_accounts, stored.max_brains_per_member, stored.max_storage_mb_per_member),
            (10, 10, 10)
        );
        set_limit(&store, "max_accounts", 0).unwrap();
        assert_eq!(hosting(&store).unwrap().max_accounts, 0);

        for bad in ["example.org/terms", "javascript:alert(1)", "ftp://example.org/terms"] {
            assert!(set_link(&store, "terms_url", bad).is_err(), "{bad}");
        }
        assert!(set_link(&store, "update_mode", "https://example.org").is_err());
        set_link(&store, "terms_url", " https://example.org/terms ").unwrap();
        set_link(&store, "privacy_url", "https://example.org/privacy").unwrap();
        assert_eq!(hosting(&store).unwrap().terms_url, "https://example.org/terms");
        set_link(&store, "terms_url", "").unwrap();
        assert_eq!(hosting(&store).unwrap().terms_url, "");
    }

    #[test]
    fn settings_are_checked() {
        let store = Store::memory().unwrap();
        assert!(set_update_mode(&store, "sometimes").is_err());
        set_update_mode(&store, "auto").unwrap();
        set_instance_name(&store, &format!("  {}  ", "x".repeat(80))).unwrap();
        set_allow_member_brains(&store, true).unwrap();
        assert_eq!(store.get_setting("update_mode").unwrap().as_deref(), Some("auto"));
        assert_eq!(store.get_setting("instance_name").unwrap().unwrap().len(), 60);
        assert_eq!(store.get_setting("allow_member_brains").unwrap().as_deref(), Some("true"));
    }
}
