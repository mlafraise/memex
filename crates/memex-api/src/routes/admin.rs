//! Instance administration: settings, audit log, notification channels, updates.

use crate::admin::{self, ChannelChange};
use crate::error::{invalid, ApiResult};
use crate::extract::Caller;
use crate::notifier::params;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use memex_core::Error;
use memex_notify::Event;
use memex_store::NotifyChannel;
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/settings", get(get_settings).patch(patch_settings))
        .route("/admin/audit", get(audit))
        .route("/admin/brains", get(brains))
        .route("/admin/notify/providers", get(providers))
        .route("/admin/notify/channels", get(list_channels).post(create_channel))
        .route("/admin/notify/channels/{id}", patch(update_channel).delete(delete_channel))
        .route("/admin/notify/channels/{id}/test", post(test_channel))
        .route("/admin/update", get(update_status))
        .route("/admin/update/check", post(update_check))
        .route("/admin/update/apply", post(update_apply))
}

fn settings_json(state: &AppState, headers: &HeaderMap) -> Value {
    let get = |k: &str| state.svc.store.get_setting(k).ok().flatten();
    let hosting = admin::hosting(&state.svc.store).unwrap_or_default();
    let login = admin::login_limits(&state.svc.store);
    json!({
        "instance_name": state.instance_name(),
        "allow_member_brains": state.svc.setting_bool("allow_member_brains", false),
        "update_mode": get("update_mode").unwrap_or_else(|| admin::DEFAULT_UPDATE_MODE.into()),
        "public_url": state.base_url(headers),
        "public_url_is_configured": !state.public_url().is_empty(),
        "registration": hosting.registration,
        "email_channel": hosting.email_channel,
        "max_accounts": hosting.max_accounts,
        "max_brains_per_member": hosting.max_brains_per_member,
        "max_storage_mb_per_member": hosting.max_storage_mb_per_member,
        "terms_url": hosting.terms_url,
        "privacy_url": hosting.privacy_url,
        "login_attempts": login.attempts,
        "login_account_attempts": login.account_attempts,
        "login_window_minutes": login.window_minutes,
        "brain_encryption": memex_auth::keys::encryption_mode(&state.svc.store),
    })
}

async fn get_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(settings_json(&state, &headers)))
}

#[derive(Deserialize)]
struct SettingsPatch {
    instance_name: Option<String>,
    allow_member_brains: Option<bool>,
    update_mode: Option<String>,
    registration: Option<String>,
    max_accounts: Option<i64>,
    max_brains_per_member: Option<i64>,
    max_storage_mb_per_member: Option<i64>,
    terms_url: Option<String>,
    privacy_url: Option<String>,
    brain_encryption: Option<String>,
    login_attempts: Option<i64>,
    login_account_attempts: Option<i64>,
    login_window_minutes: Option<i64>,
}

async fn patch_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<SettingsPatch>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let registration_sent = b.registration.is_some();
    if let Some(mode) = &b.update_mode {
        if !admin::UPDATE_MODES.contains(&mode.as_str()) {
            return Err(invalid("update_mode must be auto, notify or manual"));
        }
    }
    state
        .run(move |svc| {
            if let Some(name) = b.instance_name {
                admin::set_instance_name(&svc.store, &name)?;
            }
            if let Some(v) = b.allow_member_brains {
                admin::set_allow_member_brains(&svc.store, v)?;
            }
            if let Some(mode) = b.update_mode {
                admin::set_update_mode(&svc.store, &mode)?;
            }
            let limits = [
                ("max_accounts", b.max_accounts),
                ("max_brains_per_member", b.max_brains_per_member),
                ("max_storage_mb_per_member", b.max_storage_mb_per_member),
            ];
            for (key, value) in limits {
                if let Some(value) = value {
                    admin::set_limit(&svc.store, key, value)?;
                }
            }
            for (key, url) in [("terms_url", b.terms_url), ("privacy_url", b.privacy_url)] {
                if let Some(url) = url {
                    admin::set_link(&svc.store, key, &url)?;
                }
            }
            if let Some(mode) = b.brain_encryption {
                admin::set_brain_encryption(&svc.store, &mode)?;
            }
            let login = [
                (admin::LOGIN_ATTEMPTS, b.login_attempts),
                (admin::LOGIN_ACCOUNT_ATTEMPTS, b.login_account_attempts),
                (admin::LOGIN_WINDOW_MINUTES, b.login_window_minutes),
            ];
            for (key, value) in login {
                if let Some(value) = value {
                    admin::set_login_setting(&svc.store, key, value)?;
                }
            }
            // Last, and after `allow_member_brains`: opening registration
            // turns that switch on, which must not be undone by the value
            // the form sent along.
            // The change that decides whether administrators open every
            // brain is written down as such.
            let mut detail = String::new();
            if let Some(mode) = b.registration {
                let before = svc.registration_open();
                admin::set_registration(&svc.store, &mode)?;
                if before != svc.registration_open() {
                    detail = format!("registration={mode}");
                }
            }
            svc.store.audit(&memex_store::AuditEntry {
                user_id: Some(caller.user.id.clone()),
                actor: caller.user.name.clone(),
                action: "settings.updated".into(),
                detail,
                ..Default::default()
            })
        })
        .await?;
    if registration_sent {
        // What administrators see may just have changed: lists are read again.
        state.svc.emit(memex_service::Event::brains_changed());
    }
    Ok(Json(settings_json(&state, &headers)))
}

#[derive(Deserialize)]
struct AuditQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

async fn audit(
    State(state): State<AppState>,
    caller: Caller,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let entries = state
        .run(move |svc| {
            let mut entries = svc.store.list_audit(q.before, q.limit.unwrap_or(100).clamp(1, 500))?;
            // Closing registration does not give back what the log says
            // of the brains of people who came while it was open.
            if svc.store.registration_was_open() {
                for entry in &mut entries {
                    redact_audit(entry, &caller.user.id);
                }
            }
            Ok(entries)
        })
        .await?;
    Ok(Json(json!({ "entries": entries })))
}

/// Every brain of the instance, for whoever answers for what it hosts: its
/// name and its owners, and whether the role opens it. Nothing of what a
/// brain holds is here.
async fn brains(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let brains = state.run(move |svc| svc.admin_brains(&caller.principal)).await?;
    Ok(Json(json!({ "brains": brains })))
}

/// What an administrator reads of an entry where they do not open other
/// people's brains: that something happened, by whom and when. The name of
/// the brain, the folder and the person it was shared with are left out,
/// unless the entry is about what the reader did themself. Deleting an
/// account is not a way to learn the names of its brains either. The
/// entries of a webhook name the folder it watches, or quote what the
/// address it calls answered: they are treated alike.
fn redact_audit(entry: &mut memex_store::AuditEntry, reader: &str) {
    let about_a_brain =
        ["brain.", "grant.", "share.", "webhook."].iter().any(|p| entry.action.starts_with(p));
    let own = entry.user_id.as_deref() == Some(reader) && entry.detail != memex_service::WITH_ACCOUNT;
    if about_a_brain && !own {
        entry.target.clear();
        entry.detail.clear();
    }
}

// ----- notification channels --------------------------------------------

async fn providers(caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(json!({ "providers": memex_notify::providers() })))
}

/// Channel as shown to admins: secrets are blanked.
fn channel_json(c: &NotifyChannel) -> Value {
    json!({
        "id": c.id,
        "kind": c.kind,
        "name": c.name,
        "enabled": c.enabled,
        "created_at": c.created_at,
        "config": memex_notify::redact_config(&c.kind, &c.config),
        "address_kind": memex_notify::provider(&c.kind).map(|p| p.address.as_str()).unwrap_or("none"),
    })
}

async fn list_channels(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let list = state.run(|svc| svc.store.list_notify_channels()).await?;
    Ok(Json(json!({ "channels": list.iter().map(channel_json).collect::<Vec<_>>() })))
}

#[derive(Deserialize)]
struct ChannelBody {
    kind: Option<String>,
    name: Option<String>,
    config: Option<Value>,
    enabled: Option<bool>,
}

impl From<ChannelBody> for ChannelChange {
    fn from(b: ChannelBody) -> Self {
        ChannelChange { name: b.name, config: b.config, enabled: b.enabled }
    }
}

async fn create_channel(
    State(state): State<AppState>,
    caller: Caller,
    Json(mut b): Json<ChannelBody>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let kind = b.kind.take().ok_or_else(|| invalid("kind is required"))?;
    let policy = state.notify_policy();
    let channel = state.run(move |svc| admin::create_channel(&svc.store, &kind, b.into(), policy)).await?;
    Ok(Json(json!({ "channel": channel_json(&channel) })))
}

async fn update_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<ChannelBody>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let policy = state.notify_policy();
    let channel = state.run(move |svc| admin::update_channel(&svc.store, &id, b.into(), policy)).await?;
    Ok(Json(json!({ "channel": channel_json(&channel) })))
}

async fn delete_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    caller.admin()?;
    state.run(move |svc| svc.store.delete_notify_channel(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TestBody {
    /// Recipient address; defaults to the admin's own e-mail for e-mail channels.
    to: Option<String>,
}

async fn test_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<TestBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let channel = state
        .run(move |svc| svc.store.get_notify_channel(&id)?.ok_or_else(|| Error::not_found("channel")))
        .await?;
    let to = b.to.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| caller.user.email.clone());
    let p = params(&[("recipient", &caller.user.name), ("instance", &state.instance_name())]);
    match state.send_on(&channel, to.trim(), Event::Test, &caller.user.locale, &p).await {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        // Of what the destination answered, only the status code goes
        // back: the body of an answer is not the caller's to read, whatever
        // address the channel was pointed at. The whole answer is logged.
        Err(e) => {
            tracing::warn!("test message via {} failed: {e}", channel.name);
            Ok(Json(json!({ "ok": false, "error": e.public_reason() })))
        }
    }
}

// ----- updates -----------------------------------------------------------

async fn update_status(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(json!(state.updater.status())))
}

async fn update_check(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    match state.updater.check().await {
        Ok(status) => Ok(Json(json!(status))),
        Err(e) => {
            let mut status = state.updater.status();
            status.error = Some(e);
            Ok(Json(json!(status)))
        }
    }
}

async fn update_apply(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let _ = state.svc.store.audit(&memex_store::AuditEntry {
        user_id: Some(caller.user.id.clone()),
        actor: caller.user.name.clone(),
        action: "update.apply".into(),
        ..Default::default()
    });
    match state.updater.apply().await {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(e) => Ok(Json(json!({ "ok": false, "error": e }))),
    }
}

#[cfg(test)]
mod tests {
    use super::redact_audit;
    use memex_store::AuditEntry;

    fn entry(action: &str, by: &str, target: &str, detail: &str) -> AuditEntry {
        AuditEntry {
            user_id: Some(by.into()),
            actor: by.into(),
            action: action.into(),
            target: target.into(),
            detail: detail.into(),
            ..Default::default()
        }
    }

    /// The entries of someone else's webhook name the folder it watches,
    /// or quote the answer of the address it calls: neither is shown.
    #[test]
    fn the_audit_log_hides_the_folders_of_other_people_s_webhooks() {
        for (action, detail) in [
            ("webhook.created", "Clients/Martin"),
            ("webhook.deleted", "Clients/Martin"),
            ("webhook.disabled", "HTTP 500 from hooks.example.test"),
            ("grant.set", "lin@example.test → read"),
            ("brain.created", ""),
        ] {
            let mut other = entry(action, "lin", "target-of-lin", detail);
            redact_audit(&mut other, "admin");
            assert_eq!((other.target.as_str(), other.detail.as_str()), ("", ""), "{action}");
            assert_eq!((other.action.as_str(), other.actor.as_str()), (action, "lin"));
            let mut own = entry(action, "admin", "mine", detail);
            redact_audit(&mut own, "admin");
            assert_eq!((own.target.as_str(), own.detail.as_str()), ("mine", detail), "{action}");
        }
        // What is not about a brain is left as it is.
        let mut settings = entry("settings.updated", "other", "", "registration=closed");
        redact_audit(&mut settings, "admin");
        assert_eq!(settings.detail, "registration=closed");
    }
}
