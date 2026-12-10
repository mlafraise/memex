//! Glue between instance events and `memex-notify`: decides who receives
//! what on which channel.

use crate::state::AppState;
use memex_core::{Role, User};
use memex_notify::{AddressKind, Channel, Event, NotifyError};
use memex_store::NotifyChannel;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Built channels, keyed by `(id, serialized config)` so a config change
/// rebuilds them.
#[derive(Default)]
pub struct ChannelCache(Mutex<HashMap<String, Built>>);

/// `(config fingerprint, channel)`.
type Built = (String, Arc<dyn Channel>);

impl ChannelCache {
    fn get(
        &self,
        ch: &NotifyChannel,
        policy: memex_notify::outgoing::Policy,
    ) -> Result<Arc<dyn Channel>, NotifyError> {
        let fingerprint = format!("{}:{}", ch.kind, ch.config);
        let mut cache = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((fp, built)) = cache.get(&ch.id) {
            if *fp == fingerprint {
                return Ok(built.clone());
            }
        }
        let built: Arc<dyn Channel> = Arc::from(memex_notify::build(&ch.kind, &ch.config, policy)?);
        cache.insert(ch.id.clone(), (fingerprint, built.clone()));
        Ok(built)
    }
}

fn address_kind(ch: &NotifyChannel) -> AddressKind {
    memex_notify::provider(&ch.kind).map(|p| p.address).unwrap_or(AddressKind::None)
}

/// Events whose message contains a secret link: they must only go to a
/// personal address, never to a shared destination such as a team webhook.
fn carries_secret(event: Event) -> bool {
    matches!(event, Event::Invitation | Event::PasswordReset | Event::EmailVerification)
}

pub type Params = HashMap<String, String>;

pub fn params(pairs: &[(&str, &str)]) -> Params {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

impl AppState {
    /// Sends `event` through one channel. Used by the admin "send a test" button too.
    pub async fn send_on(
        &self,
        ch: &NotifyChannel,
        to: &str,
        event: Event,
        lang: &str,
        params: &Params,
    ) -> Result<(), NotifyError> {
        let channel = self.channels.get(ch, self.notify_policy())?;
        channel.send(to, &memex_notify::render(event, lang, params)).await
    }

    /// Where `user` can be reached on `ch`, if anywhere.
    fn address_for(&self, user: &User, contacts: &[(String, String)], ch: &NotifyChannel) -> Option<String> {
        let kind = address_kind(ch);
        let saved = contacts.iter().find(|(k, _)| k == kind.as_str()).map(|(_, a)| a.clone());
        match kind {
            AddressKind::Email => saved.or_else(|| Some(user.email.clone())),
            AddressKind::None => Some(String::new()),
            _ => saved,
        }
    }

    /// Notifies a user according to their preferences. Returns how many
    /// messages went out. Without explicit preferences for the event, every
    /// enabled personal channel on which the user has an address is used.
    pub async fn notify_user(&self, user: &User, event: Event, mut params: Params) -> usize {
        let store = self.svc.store.clone();
        let user_id = user.id.clone();
        let event_name = event.as_str().to_string();
        let loaded = tokio::task::spawn_blocking(move || {
            Ok::<_, memex_core::Error>((
                store.list_notify_channels()?,
                store.user_contacts(&user_id)?,
                store.channels_for_event(&user_id, &event_name)?,
                store.notify_prefs(&user_id)?.is_empty(),
            ))
        })
        .await;
        let Ok(Ok((channels, contacts, chosen, no_prefs))) = loaded else { return 0 };
        params.entry("recipient".into()).or_insert_with(|| user.name.clone());
        params.entry("instance".into()).or_insert_with(|| self.instance_name());
        let mut sent = 0;
        for ch in channels.iter().filter(|c| c.enabled) {
            let personal = address_kind(ch) != AddressKind::None;
            let wanted = if no_prefs { personal } else { chosen.contains(&ch.id) };
            if !wanted || (carries_secret(event) && !personal) {
                continue;
            }
            let Some(to) = self.address_for(user, &contacts, ch) else { continue };
            match self.send_on(ch, &to, event, &user.locale, &params).await {
                Ok(()) => sent += 1,
                Err(e) => tracing::warn!("notification {} via {} failed: {e}", event.as_str(), ch.name),
            }
        }
        sent
    }

    /// Sends to a bare e-mail address (someone who has no account yet).
    pub async fn notify_email(&self, email: &str, event: Event, lang: &str, mut params: Params) -> bool {
        let store = self.svc.store.clone();
        let Ok(Ok(channels)) = tokio::task::spawn_blocking(move || store.list_notify_channels()).await else {
            return false;
        };
        params.entry("instance".into()).or_insert_with(|| self.instance_name());
        for ch in channels.iter().filter(|c| c.enabled && address_kind(c) == AddressKind::Email) {
            match self.send_on(ch, email, event, lang, &params).await {
                Ok(()) => return true,
                Err(e) => tracing::warn!("e-mail via {} failed: {e}", ch.name),
            }
        }
        false
    }

    /// Notifies every active administrator.
    pub async fn notify_admins(&self, event: Event, params: Params) {
        let store = self.svc.store.clone();
        let Ok(Ok(users)) = tokio::task::spawn_blocking(move || store.list_users()).await else { return };
        for admin in users.iter().filter(|u| u.role == Role::Admin && !u.disabled) {
            self.notify_user(admin, event, params.clone()).await;
        }
    }

    pub fn instance_name(&self) -> String {
        self.svc
            .store
            .get_setting("instance_name")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Memex".into())
    }
}
