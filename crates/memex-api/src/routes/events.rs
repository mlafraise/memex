//! Real-time event stream over WebSocket.
//!
//! A socket is handed the events that may concern its user (see
//! [`crate::hub`]) and judges each against its own rights before sending
//! it. What it found about its session and its rights is remembered
//! between events, under three conditions that together keep the stream as
//! strict as checking the database for every event:
//!
//! - the store's counters of sessions and rights have not moved since (see
//!   `Store::epochs`): any logout, password change, disabled or deleted
//!   account, role change, grant, revocation, brain creation or deletion,
//!   conversion to an encrypted brain or change of setting makes the next
//!   event check everything again, before it is sent;
//! - the session has not reached its expiry time;
//! - no ping happened since: every 25 seconds the credentials are checked
//!   again whatever the counters say, and what was remembered is dropped.
//!
//! Nothing is remembered about encrypted brains: their events are judged
//! with the database and the keys of the session, each time.
//!
//! The number of streams is bounded, per user and for the instance (see
//! [`crate::hub::Seat`]). One stream too many is refused at the handshake
//! with `429` and `error-too-many-streams`, before anything is upgraded:
//! clients then back off as they do for any failed connection, where a
//! socket accepted and closed at once would make them reconnect in a loop.
//! A socket that no longer answers pings is closed, so that connections
//! lost without a goodbye do not keep their seats.

use crate::error::ApiError;
use crate::extract::{authenticate, bearer, csrf_safe, same_origin, Caller};
use crate::hub::{Full, Next, Seat};
use crate::state::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use memex_auth::accounts;
use memex_core::perm::Access;
use memex_core::{Error, ErrorKind, Principal, Role};
use memex_service::Event;
use memex_store::Epochs;
use std::collections::HashMap;
use std::time::Duration;

/// Brains whose rights one socket remembers.
const REMEMBERED_BRAINS: usize = 256;
/// Time between two pings.
const PING_EVERY: Duration = Duration::from_secs(25);
/// A socket silent for this long (three pings without a pong) is gone.
const SILENCE: Duration = Duration::from_secs(80);

pub async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // A WebSocket handshake is a GET that carries cookies: without this
    // check any website could open the stream as the visitor.
    // A cookie that other sites can make the browser send (see
    // `csrf_safe`) is held to the strict check; an app token is not a
    // cookie and keeps the plain one.
    let own =
        if bearer(&headers).is_some() { same_origin(&state, &headers) } else { csrf_safe(&state, &headers) };
    if !own {
        return Err(ApiError(Error::forbidden()));
    }
    // First-party sessions only: an AI client or an API key follows a
    // brain through its change feed instead.
    let caller = caller.first_party()?;
    // Taken now and held by the stream: a handshake that is never
    // completed gives it back when the closure below is dropped.
    let seat = state.events.seat(&caller.principal.user_id).map_err(|full| {
        let message = match full {
            Full::User => "too many event streams are open for this account",
            Full::Instance => "too many event streams are open on this server",
        };
        ApiError(Error::new(ErrorKind::RateLimited, "error-too-many-streams", message))
    })?;
    Ok(ws.on_upgrade(move |socket| stream(state, headers, seat, socket)))
}

/// Who is listening *now*, from the credentials presented at the handshake.
fn listener(state: &AppState, headers: &HeaderMap) -> Option<Caller> {
    authenticate(state, &Method::GET, headers).ok()
}

/// The event as this listener may see it, if at all, asking the database.
fn visible(state: &AppState, p: &Principal, event: Event) -> Option<Event> {
    match event {
        Event::Changed { brain_id, change } => {
            let brain = state.svc.store.get_brain(&brain_id).ok().flatten()?;
            let access = state.svc.access(p, &brain).ok()?;
            changed(&access, brain_id, change)
        }
        // Only for people who can open the brain at all.
        Event::ScopeChanged { ref brain_id, ref user_id } => {
            let concerned = match user_id {
                Some(u) => *u == p.user_id,
                None => state.svc.open_brain(p, brain_id).is_ok(),
            };
            concerned.then_some(event)
        }
        Event::BrainsChanged { .. } | Event::PublicUrl { .. } => Some(event),
    }
}

/// A change as the holder of `access` may see it, if at all.
fn changed(access: &Access, brain_id: String, change: memex_core::Change) -> Option<Event> {
    access
        .can_read(&change.path)
        .then(|| Event::Changed { brain_id, change: memex_service::redact_change(access, change) })
}

enum Verdict {
    /// The frame to send.
    Send(String),
    Skip,
    /// The session is gone: close the stream.
    Close,
}

fn send(event: &Event) -> Verdict {
    Verdict::Send(serde_json::to_string(event).unwrap_or_default())
}

fn send_if(event: Option<Event>) -> Verdict {
    event.as_ref().map(send).unwrap_or(Verdict::Skip)
}

/// What a socket remembers of a brain stored in clear.
#[derive(Clone)]
enum Seen {
    Rights(Access),
    /// No such brain.
    Missing,
}

/// What a socket found the last time it asked the database.
struct Known {
    /// The store's counters, read before anything else was.
    epochs: Epochs,
    user_id: String,
    role: Role,
    /// When the session ends by itself.
    expires_at: i64,
    /// Rights on the brains stored in clear that events were about.
    brains: HashMap<String, Seen>,
}

impl Known {
    fn is_current(&self, state: &AppState) -> bool {
        self.epochs == state.svc.store.epochs() && memex_core::now() < self.expires_at
    }

    /// The verdict on `event`, when what is remembered settles it.
    fn judge(&self, event: &Event) -> Option<Verdict> {
        match event {
            Event::Changed { brain_id, change } => Some(match self.brains.get(brain_id)? {
                Seen::Rights(access) => send_if(changed(access, brain_id.clone(), change.clone())),
                Seen::Missing => Verdict::Skip,
            }),
            Event::ScopeChanged { user_id: Some(user), .. } => {
                Some(if *user == self.user_id { send(event) } else { Verdict::Skip })
            }
            Event::ScopeChanged { brain_id, user_id: None } => Some(match self.brains.get(brain_id)? {
                Seen::Rights(access) if access.any() => send(event),
                _ => Verdict::Skip,
            }),
            Event::BrainsChanged { .. } | Event::PublicUrl { .. } => Some(send(event)),
        }
    }
}

/// Judges `event` for the listener by asking the database, as if nothing
/// were remembered, and returns what may be remembered from now on.
fn look(
    state: &AppState,
    headers: &HeaderMap,
    remembered: Option<Known>,
    event: &Event,
) -> (Option<Known>, Verdict) {
    let svc = &state.svc;
    // Read first: a change that lands while we look makes the next event
    // look again.
    let epochs = svc.store.epochs();
    let Some(caller) = listener(state, headers) else { return (None, Verdict::Close) };
    let p = &caller.principal;
    // A session that vanished since the line above is never remembered.
    let expires_at = caller
        .session
        .as_deref()
        .and_then(|token| accounts::session_expires_at(&svc.store, token).ok().flatten())
        .unwrap_or(0);
    let brains = remembered
        .filter(|k| k.epochs.rights == epochs.rights && k.user_id == p.user_id && k.role == p.role)
        .map(|k| k.brains)
        .unwrap_or_default();
    let mut known = Known { epochs, user_id: p.user_id.clone(), role: p.role, expires_at, brains };

    let brain_id = match event {
        Event::Changed { brain_id, .. } | Event::ScopeChanged { brain_id, user_id: None } => brain_id,
        _ => {
            let verdict = known.judge(event).unwrap_or(Verdict::Skip);
            return (Some(known), verdict);
        }
    };
    let seen = match svc.store.get_brain(brain_id) {
        Ok(None) => Seen::Missing,
        // An encrypted brain is judged with the keys of the session and
        // whether it is open, which no counter tells: nothing is kept.
        Ok(Some(brain)) if svc.is_encrypted(&brain) => {
            return (Some(known), send_if(visible(state, p, event.clone())));
        }
        Ok(Some(brain)) => match svc.access(p, &brain) {
            Ok(access) => Seen::Rights(access),
            Err(_) => return (Some(known), Verdict::Skip),
        },
        Err(_) => return (Some(known), Verdict::Skip),
    };
    if known.brains.len() >= REMEMBERED_BRAINS {
        known.brains.clear();
    }
    known.brains.insert(brain_id.clone(), seen);
    let verdict = known.judge(event).unwrap_or(Verdict::Skip);
    (Some(known), verdict)
}

/// The verdict on `event`: from what the socket remembers while that is
/// current, from the database otherwise.
async fn judge(
    state: &AppState,
    headers: &HeaderMap,
    known: &mut Option<Known>,
    event: std::sync::Arc<Event>,
) -> Verdict {
    if let Some(verdict) = known.as_ref().filter(|k| k.is_current(state)).and_then(|k| k.judge(&event)) {
        return verdict;
    }
    let (st, h, remembered) = (state.clone(), headers.clone(), known.take());
    match tokio::task::spawn_blocking(move || look(&st, &h, remembered, &event)).await {
        Ok((found, verdict)) => {
            *known = found;
            verdict
        }
        Err(_) => Verdict::Close,
    }
}

async fn stream(state: AppState, headers: HeaderMap, seat: Seat, socket: WebSocket) {
    stream_with(state, headers, seat, socket, PING_EVERY, SILENCE).await
}

/// [`stream`] with its two delays given, so that tests need not wait for
/// the real ones.
pub(crate) async fn stream_with(
    state: AppState,
    headers: HeaderMap,
    seat: Seat,
    mut socket: WebSocket,
    ping_every: Duration,
    silence: Duration,
) {
    let mut events = state.events.subscribe(&state.svc, seat);
    let mut known: Option<Known> = None;
    let mut ping = tokio::time::interval(ping_every);
    // When the other end was last heard: any frame counts, a pong included.
    let mut heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            next = events.next() => {
                let payload = match next {
                    Next::Event(event) => match judge(&state, &headers, &mut known, event).await {
                        Verdict::Send(payload) => payload,
                        Verdict::Skip => continue,
                        Verdict::Close => break,
                    },
                    // Too slow to keep up: tell the client to refetch everything.
                    Next::Resync => r#"{"type":"resync"}"#.to_string(),
                    Next::Closed => break,
                };
                if socket.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                // Also the moment to notice a session that ended quietly,
                // and to stop trusting what was remembered.
                known = None;
                let (st, h) = (state.clone(), headers.clone());
                let alive = tokio::task::spawn_blocking(move || listener(&st, &h).is_some())
                    .await
                    .unwrap_or(false);
                // A connection cut without a goodbye still accepts what is
                // written to it for a long time: only its silence tells.
                let gone = heard.elapsed() > silence;
                if !alive || gone || socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => heard = tokio::time::Instant::now(),
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
