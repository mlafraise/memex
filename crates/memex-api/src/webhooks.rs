//! Outgoing webhooks: telling another server that a note changed under a
//! folder (see `docs/integrations.md`).
//!
//! A webhook belongs to an account and speaks with that account's rights
//! as they are *when a delivery leaves*, not as they were when it was
//! created: before every attempt the account is looked up again, and what
//! it can no longer read is not sent. A webhook created through an API
//! key is also held to that key, and ends with it.
//!
//! Deliveries live in memory: a bounded number wait at once, each is
//! tried a few times with growing pauses, and a restart drops what was
//! waiting. The change feed (`/brains/{brain}/changes?since=`) is the
//! channel that loses nothing; every delivery carries the `seq` to catch
//! up from.

use crate::state::AppState;
use memex_auth::{accounts, apikeys};
use memex_core::{Change, ChangeOp, Principal, Result, Via};
use memex_notify::outgoing::{self, Delivery, Policy};
use memex_service::{Event, Service};
use memex_store::Webhook;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Webhooks one account may hold.
pub const MAX_PER_ACCOUNT: usize = 20;
/// Deliveries that may wait, retries included. Past it, new ones are
/// dropped (and logged) rather than kept without bound.
const QUEUE: usize = 1000;
/// Requests in flight at once.
const CONCURRENCY: usize = 8;
/// Deliveries given up on in a row before a webhook is disabled.
pub const FAILURE_LIMIT: i64 = 10;
/// Pauses before the second and later attempts of a delivery.
const BACKOFF: [Duration; 4] =
    [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120), Duration::from_secs(600)];

/// The deliveries waiting or in flight.
pub struct Outbox {
    pending: Arc<AtomicUsize>,
    slots: Arc<Semaphore>,
}

impl Default for Outbox {
    fn default() -> Self {
        Outbox { pending: Default::default(), slots: Arc::new(Semaphore::new(CONCURRENCY)) }
    }
}

impl Outbox {
    /// Deliveries waiting or in flight.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::Relaxed)
    }
}

/// What deliveries may connect to on this instance.
pub fn policy(state: &AppState) -> Policy {
    Policy {
        allow_private: state.integrations.webhooks_allow_private,
        is_public: memex_auth::oauth::ip_is_public,
    }
}

/// Whether `path` is `folder` or inside it; the empty folder is the brain.
fn under(folder: &str, path: &str) -> bool {
    folder.is_empty() || path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// The account a webhook speaks for, as it stands now; `None` when the
/// account, or the key the webhook was made with, is gone or disabled.
fn principal_of(svc: &Service, hook: &Webhook) -> Result<Option<Principal>> {
    let Some(user) = svc.store.get_user(&hook.user_id)?.filter(|u| !u.disabled) else { return Ok(None) };
    Ok(match &hook.key_id {
        Some(id) => svc.store.get_api_key(id)?.map(|key| apikeys::principal(&user, &key)),
        None => Some(accounts::first_party(&user, Via::Api)),
    })
}

/// The event and body to send to `hook` for `change`, if any: nothing
/// when the change is outside its folder, when its account may not read
/// the note today, or when the brain is encrypted.
///
/// The body says that something happened and where; it never holds what
/// the note contains.
fn payload(
    svc: &Service,
    hook: &Webhook,
    change: &Change,
    delivery: &str,
) -> Option<(&'static str, Vec<u8>)> {
    let principal = principal_of(svc, hook).ok().flatten()?;
    // Fails for an account that lost the brain, and for a locked one.
    let (brain, access) = svc.open_brain(&principal, &hook.brain_id).ok()?;
    if svc.is_encrypted(&brain) || !under(&hook.path, &change.path) || !access.can_read(&change.path) {
        return None;
    }
    let change = memex_service::redact_change(&access, change.clone());
    let kind = match (change.op, &change.moved_from, &change.moved_to) {
        (ChangeOp::Put, Some(_), _) => "note.moved",
        (ChangeOp::Put, None, _) if change.prev_hash.is_none() => "note.created",
        (ChangeOp::Put, None, _) => "note.modified",
        // The other half of a move inside the folder: told once, above.
        (ChangeOp::Delete, _, Some(to)) if under(&hook.path, to) => return None,
        (ChangeOp::Delete, _, _) => "note.deleted",
    };
    let mut body = json!({
        "id": delivery,
        "type": kind,
        "webhook_id": hook.id,
        "brain_id": brain.id,
        "brain": brain.slug,
        "path": change.path,
        "seq": change.seq,
        "hash": change.hash,
        "at": change.at,
        "via": change.via,
    });
    if let Some(from) = &change.moved_from {
        body["moved_from"] = json!(from);
    }
    if let Some(to) = &change.moved_to {
        body["moved_to"] = json!(to);
    }
    Some((kind, serde_json::to_vec(&body).ok()?))
}

/// Starts following the changes of the instance. Does nothing unless the
/// configuration turned webhooks on.
pub fn start(state: &AppState) {
    if !state.integrations.webhooks {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let mut events = state.svc.subscribe();
    let weak = Arc::downgrade(&state.0);
    runtime.spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match events.recv().await {
                Ok(Event::Changed { brain_id, change }) => {
                    let Some(inner) = weak.upgrade() else { break };
                    plan(AppState(inner), brain_id, change).await;
                }
                Ok(_) => {}
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!("webhooks: {missed} changes were not looked at (too many at once)");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// Queues one delivery per webhook the change concerns.
async fn plan(state: AppState, brain_id: String, change: Change) {
    let Ok(hooks) = state.run(move |svc| svc.store.live_webhooks(&brain_id)).await else { return };
    for hook in hooks {
        if !under(&hook.path, &change.path) {
            continue;
        }
        let outbox = &state.outbox;
        if outbox.pending.fetch_add(1, Ordering::Relaxed) >= QUEUE {
            outbox.pending.fetch_sub(1, Ordering::Relaxed);
            tracing::warn!(webhook = %hook.id, "webhooks: queue full, delivery dropped");
            continue;
        }
        let (state, change) = (state.clone(), change.clone());
        tokio::spawn(async move {
            deliver(&state, hook, change).await;
            state.outbox.pending.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// Tries one delivery until it is accepted or given up on, and notes the
/// outcome on the webhook.
async fn deliver(state: &AppState, hook: Webhook, change: Change) {
    let delivery = memex_core::new_id();
    let pauses = state.integrations.webhook_backoff.clone().unwrap_or_else(|| BACKOFF.to_vec());
    let mut last = String::new();
    for pause in std::iter::once(Duration::ZERO).chain(pauses) {
        tokio::time::sleep(pause).await;
        // Looked at again before every attempt: the webhook may have been
        // deleted or disabled, and its account may have lost the folder,
        // while this delivery waited.
        let (id, seen, delivery_id) = (hook.id.clone(), change.clone(), delivery.clone());
        let ready = state
            .run(move |svc| {
                let Some(hook) = svc.store.get_webhook(&id)?.filter(|h| h.disabled_at.is_none()) else {
                    return Ok(None);
                };
                Ok(payload(svc, &hook, &seen, &delivery_id).map(|(kind, body)| (hook, kind, body)))
            })
            .await;
        let Ok(Some((hook, kind, body))) = ready else { return };
        let Ok(_slot) = state.outbox.slots.acquire().await else { return };
        let request = Delivery {
            url: &hook.url,
            secret: &hook.secret,
            id: &delivery,
            event: kind,
            body: &body,
            timestamp: memex_core::now(),
        };
        match outgoing::deliver(&request, policy(state)).await {
            Ok(status) if (200..300).contains(&status) => {
                let id = hook.id.clone();
                let _ = state
                    .run(move |svc| {
                        svc.store.record_webhook_delivery(&id, true, &status.to_string(), FAILURE_LIMIT)
                    })
                    .await;
                return;
            }
            // A redirect is an answer we do not follow: a failure too.
            Ok(status) => last = status.to_string(),
            Err(reason) => last = reason,
        }
    }
    let id = hook.id.clone();
    let disabled = state
        .run(move |svc| {
            let disabled = svc.store.record_webhook_delivery(&id, false, &last, FAILURE_LIMIT)?;
            if disabled {
                if let Some(user) = svc.store.get_user(&hook.user_id)? {
                    apikeys::audit(&svc.store, &user, None, "webhook.disabled", &hook.id, &last);
                }
            }
            Ok(disabled)
        })
        .await;
    if let Ok(true) = disabled {
        tracing::warn!("webhooks: a webhook was disabled after {FAILURE_LIMIT} failed deliveries in a row");
    }
}

#[cfg(test)]
mod tests {
    use super::under;

    #[test]
    fn a_folder_holds_itself_and_what_is_inside() {
        assert!(under("", "a/b.md"));
        assert!(under("a", "a/b.md") && under("a/b.md", "a/b.md"));
        assert!(!under("a", "ab/c.md") && !under("a/b", "a/c.md"));
    }
}
