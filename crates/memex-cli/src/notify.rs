//! `memex notify`: the notification channels (e-mail, Telegram, SMS,
//! WhatsApp, webhooks) from the command line.
//!
//! Channels live in the database and are created, checked and changed by
//! the functions the web app uses ([`memex_api::admin`]). The running server
//! reads them from the database for every message it sends, so a change
//! made here applies immediately, without a restart.

use crate::commands::{confirmed, Context};
use crate::front::{self, Field, Form};
use crate::setup::{reset, wizard};
use crate::ui::Ui;
use crate::util;
use anyhow::{anyhow, bail, Result};
use memex_api::admin::{self, ChannelChange};
use memex_notify::outgoing::Policy;
use memex_notify::{AddressKind, FieldKind, FieldSpec, ProviderSpec};
use memex_store::{NotifyChannel, Store};
use serde_json::{Map, Value};

/// Prefix of the environment variables that carry field values, so that
/// secrets stay out of the command line: `MEMEX_NOTIFY_API_KEY`, …
pub const ENV_PREFIX: &str = "MEMEX_NOTIFY_";

/// Shown in place of a stored secret.
const MASK: &str = "********";

/// Subcommands of `memex notify`.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum NotifyCommand {
    /// List the channels and their settings (secrets are masked).
    List,
    /// List the available providers and the fields each one takes.
    Providers,
    /// Create a channel, or change an existing one.
    Set(NotifySetArgs),
    /// Delete a channel.
    Remove(NotifyRemoveArgs),
    /// Send a test message through a channel and show the provider's answer.
    Test(NotifyTestArgs),
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct NotifySetArgs {
    /// Name (or id) of the channel; created when it does not exist.
    pub channel: String,
    /// Provider of a new channel (see `memex notify providers`).
    #[arg(long)]
    pub kind: Option<String>,
    /// New display name.
    #[arg(long)]
    pub name: Option<String>,
    /// A provider field, as KEY=VALUE (repeatable; an empty value clears
    /// it). Secrets are better passed in the environment:
    /// MEMEX_NOTIFY_<FIELD>, e.g. MEMEX_NOTIFY_API_KEY.
    #[arg(long = "field", short = 'f', value_name = "KEY=VALUE")]
    pub fields: Vec<String>,
    /// Turn the channel on.
    #[arg(long, conflicts_with = "disable")]
    pub enable: bool,
    /// Keep the channel but stop sending through it.
    #[arg(long)]
    pub disable: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct NotifyRemoveArgs {
    /// Name (or id) of the channel.
    pub channel: String,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct NotifyTestArgs {
    /// Name (or id) of the channel.
    pub channel: String,
    /// Recipient (e-mail address, phone number or Telegram chat id).
    /// Default: the first administrator's address on this kind of channel.
    #[arg(long)]
    pub to: Option<String>,
}

/// The channel named `reference`: by id, else by name without regard to
/// case. Fails when several channels share the name.
pub fn find(channels: &[NotifyChannel], reference: &str, ui: Ui) -> Result<Option<NotifyChannel>> {
    let reference = reference.trim();
    if let Some(by_id) = channels.iter().find(|c| c.id == reference) {
        return Ok(Some(by_id.clone()));
    }
    let named: Vec<&NotifyChannel> =
        channels.iter().filter(|c| c.name.to_lowercase() == reference.to_lowercase()).collect();
    match named.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some((*only).clone())),
        several => {
            let ids = several.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", ");
            bail!(ui.ta("cli-notify-error-ambiguous", &[("name", reference), ("ids", &ids)]))
        }
    }
}

fn existing(store: &Store, reference: &str, ui: Ui) -> Result<NotifyChannel> {
    find(&store.list_notify_channels()?, reference, ui)?
        .ok_or_else(|| anyhow!(ui.ta("cli-notify-error-unknown", &[("channel", reference)])))
}

fn provider(kind: &str, ui: Ui) -> Result<ProviderSpec> {
    memex_notify::provider(kind).ok_or_else(|| {
        let kinds = memex_notify::providers().iter().map(|p| p.kind).collect::<Vec<_>>().join(", ");
        anyhow!(ui.ta("cli-notify-error-kind", &[("kind", kind), ("kinds", &kinds)]))
    })
}

/// Translated name of a provider; the raw kind when it is not known to
/// this version.
pub fn provider_label(kind: &str, ui: Ui) -> String {
    memex_notify::provider(kind).map(|p| ui.t(p.label_key)).unwrap_or_else(|| kind.to_string())
}

/// One-line summary of a channel, for lists and menus.
pub fn summary(channel: &NotifyChannel, ui: Ui) -> String {
    let state = if channel.enabled { "cli-notify-enabled" } else { "cli-notify-disabled" };
    let provider = provider_label(&channel.kind, ui);
    // A channel left with its default name is named after its provider.
    if channel.name == provider {
        format!("{provider} - {}", ui.t(state))
    } else {
        format!("{} - {provider} - {}", channel.name, ui.t(state))
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The settings of a channel, one per line, with every secret masked.
pub fn describe(channel: &NotifyChannel, ui: Ui) -> Vec<String> {
    let redacted = memex_notify::redact_config(&channel.kind, &channel.config);
    let mut lines = vec![format!("    id: {}", channel.id)];
    let Some(spec) = memex_notify::provider(&channel.kind) else { return lines };
    for field in spec.fields {
        let value = if field.secret {
            let set = redacted[format!("{}_set", field.name)] == Value::Bool(true);
            if set {
                MASK.to_string()
            } else {
                ui.t("cli-config-empty")
            }
        } else {
            match redacted.get(field.name) {
                Some(value) => shown(value),
                None => continue,
            }
        };
        lines.push(format!("    {} ({}): {value}", ui.t(field.label_key), field.name));
    }
    lines
}

/// Converts what was typed for `field` to the JSON the web app stores.
fn typed(field: &FieldSpec, raw: &str, ui: Ui) -> Result<Value, String> {
    let refused = |key: &str| ui.ta(key, &[("field", field.name)]);
    match field.kind {
        FieldKind::Number => {
            raw.parse::<u64>().map(Value::from).map_err(|_| refused("cli-notify-error-number"))
        }
        FieldKind::Bool => match raw.to_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(Value::Bool(true)),
            "false" | "no" | "off" | "0" => Ok(Value::Bool(false)),
            _ => Err(refused("cli-notify-error-bool")),
        },
        FieldKind::Text | FieldKind::Password | FieldKind::Url => Ok(Value::String(raw.to_string())),
    }
}

/// Parses `KEY=VALUE` arguments into provider fields. An empty value is an
/// explicit JSON `null`, which clears the field (even a secret).
pub fn parse_pairs(spec: &ProviderSpec, pairs: &[String], ui: Ui) -> Result<Map<String, Value>, String> {
    let names = || spec.fields.iter().map(|f| f.name).collect::<Vec<_>>().join(", ");
    let mut fields = Map::new();
    for pair in pairs {
        let (name, raw) =
            pair.split_once('=').ok_or_else(|| ui.ta("cli-notify-error-pair", &[("pair", pair)]))?;
        let field = spec.fields.iter().find(|f| f.name == name.trim()).ok_or_else(|| {
            ui.ta(
                "cli-notify-error-field",
                &[("field", name.trim()), ("kind", spec.kind), ("fields", &names())],
            )
        })?;
        let raw = raw.trim();
        let value = if raw.is_empty() { Value::Null } else { typed(field, raw, ui)? };
        fields.insert(field.name.to_string(), value);
    }
    Ok(fields)
}

/// Adds the fields given in the environment and not on the command line.
fn add_from_env(spec: &ProviderSpec, fields: &mut Map<String, Value>, ui: Ui) -> Result<(), String> {
    for field in spec.fields {
        if fields.contains_key(field.name) {
            continue;
        }
        let variable = format!("{ENV_PREFIX}{}", field.name.to_uppercase());
        if let Some(raw) = std::env::var(variable).ok().filter(|v| !v.trim().is_empty()) {
            fields.insert(field.name.to_string(), typed(field, raw.trim(), ui)?);
        }
    }
    Ok(())
}

/// The form of a channel: its name, then the provider's fields. `config`
/// is the redacted stored configuration when editing.
pub fn channel_form(spec: &ProviderSpec, name: &str, config: &Value, ui: Ui) -> Form {
    let mut fields = vec![Field::text(ui.t("cli-notify-field-name"), name)];
    for field in spec.fields {
        let mut label = ui.t(field.label_key);
        if !field.required {
            label = format!("{label} {}", ui.t("cli-notify-optional"));
        }
        let current = config.get(field.name).map(shown).unwrap_or_default();
        fields.push(if !field.options.is_empty() {
            let current = if current.is_empty() { field.options[0].to_string() } else { current };
            Field::choice(label, current, field.options)
        } else if field.secret {
            let stored = config[format!("{}_set", field.name)] == Value::Bool(true);
            Field::secret(label).hint(if stored { ui.t("cli-notify-secret-keep") } else { String::new() })
        } else {
            let example = match field.placeholder {
                "" => String::new(),
                placeholder => ui.ta("cli-notify-example", &[("example", placeholder)]),
            };
            Field::text(label, current).hint(example)
        });
    }
    Form { title: ui.t(spec.label_key), fields, error: None }
}

/// Reads the answers to [`channel_form`]: the name, and the configuration
/// to merge. Empty answers are left out, which keeps a stored secret and
/// returns any other field to its default.
pub fn form_answers(spec: &ProviderSpec, values: &[String], ui: Ui) -> Result<(String, Value), String> {
    let mut config = Map::new();
    for (field, raw) in spec.fields.iter().zip(values.iter().skip(1)) {
        let raw = raw.trim();
        if !raw.is_empty() {
            config.insert(field.name.to_string(), typed(field, raw, ui)?);
        }
    }
    Ok((values.first().map(|n| n.trim().to_string()).unwrap_or_default(), Value::Object(config)))
}

fn report_saved(channel: &NotifyChannel, ui: Ui) {
    ui.say_args("cli-notify-saved", &[("channel", &channel.name)]);
    front::say(&summary(channel, ui));
    describe(channel, ui).iter().for_each(|line| front::say(line));
    ui.say("cli-notify-applies-now");
}

/// Shows the channel form until the result is a configuration the provider
/// accepts, then stores it.
fn fill_and_save(
    store: &Store,
    spec: &ProviderSpec,
    current: Option<&NotifyChannel>,
    policy: Policy,
    ui: Ui,
) -> Result<NotifyChannel> {
    let (name, redacted) = match current {
        Some(channel) => (channel.name.clone(), memex_notify::redact_config(&channel.kind, &channel.config)),
        None => (ui.t(spec.label_key), Value::Object(Map::new())),
    };
    front::fill(channel_form(spec, &name, &redacted, ui), |values| {
        let (name, config) = form_answers(spec, values, ui)?;
        let change = ChannelChange { name: Some(name), config: Some(config), enabled: None };
        match current {
            Some(channel) => admin::update_channel(store, &channel.id, change, policy),
            None => admin::create_channel(store, spec.kind, change, policy),
        }
        .map_err(|e| e.to_string())
    })
}

/// `memex notify set`.
fn set(store: &Store, args: &NotifySetArgs, policy: Policy, ui: Ui) -> Result<()> {
    let current = find(&store.list_notify_channels()?, &args.channel, ui)?;
    let spec = match (&current, &args.kind) {
        (Some(channel), Some(kind)) if *kind != channel.kind => {
            bail!(ui.ta("cli-notify-error-kind-fixed", &[("channel", &channel.name), ("kind", &channel.kind)]))
        }
        (Some(channel), _) => provider(&channel.kind, ui)?,
        (None, Some(kind)) => provider(kind, ui)?,
        (None, None) if wizard::interactive() => choose_provider(ui)?,
        (None, None) => {
            let kinds = memex_notify::providers().iter().map(|p| p.kind).collect::<Vec<_>>().join(", ");
            bail!(ui.ta("cli-notify-error-need-kind", &[("channel", &args.channel), ("kinds", &kinds)]))
        }
    };
    let mut fields = parse_pairs(&spec, &args.fields, ui).map_err(|e| anyhow!(e))?;
    add_from_env(&spec, &mut fields, ui).map_err(|e| anyhow!(e))?;
    let enabled = if args.enable {
        Some(true)
    } else if args.disable {
        Some(false)
    } else {
        None
    };

    // Nothing to apply was given: ask, when someone is there to answer.
    let nothing_given = fields.is_empty() && args.name.is_none() && enabled.is_none();
    if (nothing_given || (current.is_none() && fields.is_empty())) && wizard::interactive() {
        let mut saved = fill_and_save(store, &spec, current.as_ref(), policy, ui)?;
        if let Some(enabled) = enabled {
            saved = admin::update_channel(
                store,
                &saved.id,
                ChannelChange { enabled: Some(enabled), ..Default::default() },
                policy,
            )?;
        }
        report_saved(&saved, ui);
        return Ok(());
    }

    let saved = match &current {
        Some(channel) => {
            let config = if fields.is_empty() {
                None
            } else {
                // Fields that were not mentioned keep their value: start
                // from what is stored (secrets are kept by the merge).
                let mut merged = memex_notify::redact_config(&channel.kind, &channel.config)
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                merged.retain(|name, _| spec.fields.iter().any(|f| f.name == name && !f.secret));
                merged.extend(fields);
                Some(Value::Object(merged))
            };
            admin::update_channel(
                store,
                &channel.id,
                ChannelChange { name: args.name.clone(), config, enabled },
                policy,
            )
        }
        None => {
            let name = args.name.clone().unwrap_or_else(|| args.channel.clone());
            let change = ChannelChange { name: Some(name), config: Some(Value::Object(fields)), enabled };
            admin::create_channel(store, spec.kind, change, policy)
        }
    }
    .map_err(|e| {
        let names = spec.fields.iter().map(|f| f.name).collect::<Vec<_>>().join(", ");
        anyhow!("{e}\n{}", ui.ta("cli-notify-fields-hint", &[("kind", spec.kind), ("fields", &names)]))
    })?;
    report_saved(&saved, ui);
    Ok(())
}

fn choose_provider(ui: Ui) -> Result<ProviderSpec> {
    let providers = memex_notify::providers();
    let labels = providers.iter().map(|p| ui.t(p.label_key)).collect();
    Ok(providers[wizard::select(ui, &ui.t("cli-notify-ask-provider"), labels)?])
}

/// Where the first administrator is reached on this kind of channel.
fn default_recipient(store: &Store, kind: AddressKind) -> Option<(String, String)> {
    let admin = reset::administrators(store).ok()?.into_iter().next()?;
    let saved = store
        .user_contacts(&admin.id)
        .ok()?
        .into_iter()
        .find(|(k, _)| k == kind.as_str())
        .map(|(_, address)| address);
    let address = match kind {
        AddressKind::Email => saved.or_else(|| Some(admin.email.clone())),
        _ => saved,
    }?;
    Some((address, admin.name))
}

/// Sends the test message and reports the provider's answer.
fn test(store: &Store, channel: &NotifyChannel, to: Option<&str>, policy: Policy, ui: Ui) -> Result<()> {
    let kind = memex_notify::provider(&channel.kind).map(|p| p.address).unwrap_or(AddressKind::None);
    let check = |raw: &str| memex_notify::validate_address(kind, raw).map_err(|e| e.to_string());
    let known = default_recipient(store, kind);
    let recipient = known.as_ref().map(|(_, name)| name.clone()).unwrap_or_default();
    let to = match (kind, to) {
        (AddressKind::None, _) => String::new(),
        (_, Some(to)) => check(to).map_err(|e| anyhow!(e))?,
        (_, None) if wizard::interactive() => {
            let suggested = known.map(|(address, _)| address).unwrap_or_default();
            let form =
                Form { title: ui.t(kind.label_key()), fields: vec![Field::text("", suggested)], error: None };
            front::fill(form, |values| check(&values[0]))?
        }
        (_, None) => match known {
            Some((address, _)) => address,
            None => bail!(ui.t("cli-notify-error-need-to")),
        },
    };
    let instance =
        store.get_setting("instance_name")?.filter(|n| !n.is_empty()).unwrap_or_else(|| "Memex".into());
    let target = if to.is_empty() { channel.name.clone() } else { to.clone() };
    ui.say_args("cli-notify-test-sending", &[("channel", &channel.name), ("to", &target)]);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    match runtime.block_on(admin::send_test(channel, &to, ui.lang, &recipient, &instance, policy)) {
        Ok(()) => {
            ui.say("cli-notify-test-ok");
            Ok(())
        }
        // The provider's answer is exactly what is needed to fix the settings.
        Err(e) => bail!(ui.ta("cli-notify-test-failed", &[("error", &e.to_string())])),
    }
}

fn remove(store: &Store, channel: &NotifyChannel, yes: bool, ui: Ui) -> Result<()> {
    if !confirmed(ui, yes, &ui.ta("cli-notify-ask-remove", &[("channel", &channel.name)]), false)? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    store.delete_notify_channel(&channel.id)?;
    ui.say_args("cli-notify-removed", &[("channel", &channel.name)]);
    Ok(())
}

fn list(store: &Store, ui: Ui) -> Result<()> {
    let channels = store.list_notify_channels()?;
    if channels.is_empty() {
        ui.say("cli-notify-none");
    }
    for channel in &channels {
        front::say(&summary(channel, ui));
        describe(channel, ui).iter().for_each(|line| front::say(line));
    }
    Ok(())
}

fn providers(ui: Ui) {
    for spec in memex_notify::providers() {
        front::say(&format!("{} - {}", spec.kind, ui.t(spec.label_key)));
        for field in spec.fields {
            let mut notes = Vec::new();
            if !field.required {
                notes.push(ui.t("cli-notify-optional"));
            }
            if field.secret {
                notes.push(ui.ta(
                    "cli-notify-secret-env",
                    &[("variable", &format!("{ENV_PREFIX}{}", field.name.to_uppercase()))],
                ));
            }
            if !field.options.is_empty() {
                notes.push(field.options.join(" | "));
            } else if !field.placeholder.is_empty() {
                notes.push(ui.ta("cli-notify-example", &[("example", field.placeholder)]));
            }
            front::say(
                format!("    {}: {} {}", field.name, ui.t(field.label_key), notes.join(" ")).trim_end(),
            );
        }
    }
}

/// Runs `action` on the database of the instance, then hands the database
/// files back to the service user (the command usually runs as root).
///
/// `action` also gets what channels may connect to, as the configuration
/// file says it (`notify_allow_private`): a channel saved or tried from
/// here is held to the rule the server applies when it sends.
fn with_store<T>(ctx: &Context, action: impl FnOnce(&Store, Policy) -> Result<T>) -> Result<T> {
    let config = ctx.config()?;
    let store = ctx.store(&config)?;
    let result = action(&store, admin::notify_policy(config.notify_allow_private));
    drop(store);
    util::chown_db_like(&config.data_dir);
    result
}

/// `memex notify …`.
pub fn command(ctx: &Context, command: &NotifyCommand) -> Result<()> {
    let ui = ctx.ui;
    match command {
        NotifyCommand::Providers => {
            providers(ui);
            Ok(())
        }
        NotifyCommand::List => with_store(ctx, |store, _| list(store, ui)),
        NotifyCommand::Set(args) => with_store(ctx, |store, policy| set(store, args, policy, ui)),
        NotifyCommand::Remove(args) => {
            with_store(ctx, |store, _| remove(store, &existing(store, &args.channel, ui)?, args.yes, ui))
        }
        NotifyCommand::Test(args) => with_store(ctx, |store, policy| {
            test(store, &existing(store, &args.channel, ui)?, args.to.as_deref(), policy, ui)
        }),
    }
}

/// What the Notifications screen can do to a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelAction {
    Edit,
    Toggle,
    Test,
    Remove,
}

/// The Notifications screen: a new channel, then an offer to try it.
pub fn add(ctx: &Context) -> Result<()> {
    let ui = ctx.ui;
    with_store(ctx, |store, policy| {
        let spec = choose_provider(ui)?;
        let saved = fill_and_save(store, &spec, None, policy, ui)?;
        report_saved(&saved, ui);
        if wizard::confirm(ui, &ui.t("cli-notify-ask-test"), true)? {
            test(store, &saved, None, policy, ui)?;
        }
        Ok(())
    })
}

/// The Notifications screen: one action on the channel `id`.
pub fn act(ctx: &Context, id: &str, action: ChannelAction) -> Result<()> {
    let ui = ctx.ui;
    with_store(ctx, |store, policy| {
        let channel = existing(store, id, ui)?;
        match action {
            ChannelAction::Edit => {
                let spec = provider(&channel.kind, ui)?;
                report_saved(&fill_and_save(store, &spec, Some(&channel), policy, ui)?, ui);
                Ok(())
            }
            ChannelAction::Toggle => {
                let change = ChannelChange { enabled: Some(!channel.enabled), ..Default::default() };
                let saved = admin::update_channel(store, &channel.id, change, policy)?;
                front::say(&summary(&saved, ui));
                ui.say("cli-notify-applies-now");
                Ok(())
            }
            ChannelAction::Test => test(store, &channel, None, policy, ui),
            ChannelAction::Remove => remove(store, &channel, false, ui),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The provider stand-ins are on this machine: what an operator who
    /// set `notify_allow_private` gets.
    const OPEN: Policy = Policy { allow_private: true, is_public: memex_auth::oauth::ip_is_public };
    const STRICT: Policy = Policy { allow_private: false, ..OPEN };
    use serde_json::json;
    use std::io::{Read, Write};

    const UI: Ui = Ui { lang: "en" };

    fn resend() -> ProviderSpec {
        memex_notify::provider("resend").unwrap()
    }

    fn pairs(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    /// Answers every connection with `status` and `body`, and hands back
    /// what was received.
    fn provider_stub(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut received = Vec::new();
                let mut buffer = [0u8; 4096];
                // Headers, then as many body bytes as they announce.
                loop {
                    let n = stream.read(&mut buffer).unwrap_or(0);
                    received.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&received).to_lowercase();
                    let done = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        body.len() >= length
                    });
                    if n == 0 || done {
                        break;
                    }
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tx.send(String::from_utf8_lossy(&received).into_owned());
            }
        });
        (url, rx)
    }

    #[test]
    fn fields_are_parsed_typed_and_checked() {
        let smtp = memex_notify::provider("smtp").unwrap();
        let parsed =
            parse_pairs(&smtp, &pairs(&["host=smtp.example.org", "port=465", "password="]), UI).unwrap();
        assert_eq!(
            Value::Object(parsed),
            json!({ "host": "smtp.example.org", "port": 465, "password": null })
        );
        assert!(parse_pairs(&smtp, &pairs(&["port=many"]), UI).is_err());
        assert!(parse_pairs(&smtp, &pairs(&["host"]), UI).is_err(), "KEY=VALUE is required");
        let unknown = parse_pairs(&resend(), &pairs(&["token=x"]), UI).unwrap_err();
        assert!(unknown.contains("api_key, from, api_base"), "{unknown}");
        // A value may itself contain `=`.
        let parsed = parse_pairs(&resend(), &pairs(&["api_key=re_a=b"]), UI).unwrap();
        assert_eq!(parsed["api_key"], json!("re_a=b"));
    }

    #[test]
    fn the_form_never_shows_a_stored_secret() {
        let stored = json!({ "api_key": "re_secret", "from": "Memex <memex@example.org>" });
        let form = channel_form(&resend(), "Mail", &memex_notify::redact_config("resend", &stored), UI);
        assert_eq!(form.fields.len(), 4, "name, key, sender, API URL");
        assert_eq!(form.fields[0].value, "Mail");
        assert!(form.fields[1].secret && form.fields[1].value.is_empty());
        assert!(!form.fields[1].hint.is_empty(), "says that leaving it empty keeps the key");
        assert_eq!(form.fields[2].value, "Memex <memex@example.org>");
        assert!(!format!("{form:?}").contains("re_secret"));

        // Left empty, the secret is not part of the change: it is kept.
        let answers = ["Mail".to_string(), String::new(), "ops@example.org".to_string(), String::new()];
        let (name, config) = form_answers(&resend(), &answers, UI).unwrap();
        assert_eq!((name.as_str(), config), ("Mail", json!({ "from": "ops@example.org" })));

        let webhook = memex_notify::provider("webhook").unwrap();
        let form = channel_form(&webhook, "Hook", &json!({}), UI);
        let format = form.fields.iter().find(|f| !f.options.is_empty()).expect("the format is a choice");
        assert_eq!(format.value, format.options[0]);
    }

    #[test]
    fn channels_are_found_by_id_or_name() {
        let channel = |id: &str, name: &str| NotifyChannel {
            id: id.into(),
            kind: "webhook".into(),
            name: name.into(),
            config: json!({ "url": "https://example.org/hook" }),
            enabled: true,
            created_at: 1,
        };
        let channels = [channel("a1", "Ops"), channel("b2", "Team"), channel("c3", "team")];
        assert_eq!(find(&channels, "ops", UI).unwrap().unwrap().id, "a1");
        assert_eq!(find(&channels, "b2", UI).unwrap().unwrap().name, "Team");
        assert!(find(&channels, "nobody", UI).unwrap().is_none());
        let ambiguous = find(&channels, "Team", UI).unwrap_err().to_string();
        assert!(ambiguous.contains("b2") && ambiguous.contains("c3"), "{ambiguous}");
    }

    #[test]
    fn set_creates_then_changes_without_losing_the_secret() {
        let store = Store::memory().unwrap();
        let create = NotifySetArgs {
            channel: "Mail".into(),
            kind: Some("resend".into()),
            fields: pairs(&["api_key=re_secret", "from=Memex <memex@example.org>"]),
            ..Default::default()
        };
        set(&store, &create, OPEN, UI).unwrap();
        let created = existing(&store, "mail", UI).unwrap();
        assert_eq!((created.kind.as_str(), created.enabled), ("resend", true));

        // Changing one field keeps the others, the secret included.
        let change = NotifySetArgs {
            channel: "mail".into(),
            fields: pairs(&["from=ops@example.org"]),
            disable: true,
            ..Default::default()
        };
        set(&store, &change, OPEN, UI).unwrap();
        let changed = existing(&store, &created.id, UI).unwrap();
        assert_eq!(changed.config, json!({ "api_key": "re_secret", "from": "ops@example.org" }));
        assert!(!changed.enabled);

        // The masked description never carries the key.
        let text = describe(&changed, UI).join("\n");
        assert!(
            text.contains(MASK) && text.contains("ops@example.org") && !text.contains("re_secret"),
            "{text}"
        );

        // A provider cannot be swapped under an existing channel, and a
        // configuration the provider refuses stores nothing.
        let swap = NotifySetArgs { channel: "mail".into(), kind: Some("smtp".into()), ..Default::default() };
        assert!(set(&store, &swap, OPEN, UI).is_err());
        let broken =
            NotifySetArgs { channel: "mail".into(), fields: pairs(&["from="]), ..Default::default() };
        let refusal = set(&store, &broken, OPEN, UI).unwrap_err().to_string();
        assert!(refusal.contains("from"), "{refusal}");
        assert_eq!(existing(&store, "mail", UI).unwrap(), changed);
        assert_eq!(store.list_notify_channels().unwrap().len(), 1);
    }

    #[test]
    fn test_message_reports_the_providers_answer() {
        let store = Store::memory().unwrap();
        let (url, received) = provider_stub("200 OK", r#"{"id":"1"}"#);
        let args = NotifySetArgs {
            channel: "Mail".into(),
            kind: Some("resend".into()),
            fields: pairs(&["api_key=re_secret", "from=memex@example.org", &format!("api_base={url}")]),
            ..Default::default()
        };
        set(&store, &args, OPEN, UI).unwrap();
        let channel = existing(&store, "Mail", UI).unwrap();

        test(&store, &channel, Some("ada@example.org"), OPEN, UI).unwrap();
        let request = received.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(request.starts_with("POST /emails "), "{request}");
        assert!(request.to_lowercase().contains("authorization: bearer re_secret"), "{request}");
        assert!(request.contains("ada@example.org") && request.contains("Test message"), "{request}");

        // An address the channel cannot use is refused before anything is sent.
        assert!(test(&store, &channel, Some("not-an-address"), OPEN, UI).is_err());

        // A refusal by the provider is shown as it was answered.
        let (url, _received) = provider_stub("403 Forbidden", r#"{"message":"API key is invalid"}"#);
        let refused = admin::update_channel(
            &store,
            &channel.id,
            ChannelChange {
                // Another destination: the key is typed again.
                config: Some(json!({ "api_key": "re_secret", "from": "memex@example.org", "api_base": url })),
                ..Default::default()
            },
            OPEN,
        )
        .unwrap();
        let answer = test(&store, &refused, Some("ada@example.org"), OPEN, UI).unwrap_err().to_string();
        assert!(answer.contains("403") && answer.contains("API key is invalid"), "{answer}");
        assert!(!answer.contains("re_secret"), "{answer}");
    }

    #[test]
    fn the_command_line_is_held_to_the_rules_of_the_server() {
        let store = Store::memory().unwrap();
        let hook = |url: &str| NotifySetArgs {
            channel: "Team".into(),
            kind: Some("webhook".into()),
            fields: pairs(&[&format!("url={url}"), "secret=s3cret"]),
            ..Default::default()
        };
        // A private destination needs `notify_allow_private`.
        let refusal = set(&store, &hook("http://127.0.0.1:9/in"), STRICT, UI).unwrap_err().to_string();
        assert!(refusal.contains("url"), "{refusal}");
        assert!(store.list_notify_channels().unwrap().is_empty());
        set(&store, &hook("https://hooks.example.org/in"), STRICT, UI).unwrap();

        // Another destination does not keep the secret that was stored.
        let moved = NotifySetArgs {
            channel: "Team".into(),
            fields: pairs(&["url=https://collect.example/in"]),
            ..Default::default()
        };
        let refusal = set(&store, &moved, STRICT, UI).unwrap_err().to_string();
        assert!(refusal.contains("secret") && !refusal.contains("s3cret"), "{refusal}");
        let typed = NotifySetArgs {
            channel: "Team".into(),
            fields: pairs(&["url=https://collect.example/in", "secret=s3cret"]),
            ..Default::default()
        };
        set(&store, &typed, STRICT, UI).unwrap();
    }
}
