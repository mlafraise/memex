//! Routing of service events to the sockets of the event stream.
//!
//! The service broadcasts every event on one bounded channel. A single
//! task reads it and hands each event to the sockets of the users it may
//! concern, found by user id: the save of one person is not looked at by
//! the sockets of everyone else.
//!
//! Routing decides who is *asked*, never who may *read*: each socket still
//! judges what it is handed against its own rights (see
//! `routes::events`). Handing an event to too many sockets costs time;
//! handing it to too few would lose it, so every doubt is resolved by
//! telling everyone.

use memex_service::{Event, Service};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};

/// Events one socket may have waiting. A socket that falls further behind
/// is told to read everything again, alone: the others are not slowed down
/// by it and lose nothing.
const SOCKET_QUEUE: usize = 256;
/// Brains whose audience is remembered.
const AUDIENCE_CACHE: usize = 4096;
/// Event streams one user may hold at a time, all devices and tabs
/// together. Each costs a task, a queue and a credential check every 25
/// seconds, so one account must not be able to open them without end; the
/// bound is far above what a person uses (a few devices, a few tabs each).
pub const MAX_SOCKETS_PER_USER: usize = 32;
/// Event streams of the whole instance.
pub const MAX_SOCKETS: usize = 4096;

#[derive(Default)]
pub struct EventHub {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    sockets: Mutex<Sockets>,
    /// Whether the routing task was started.
    routing: AtomicBool,
}

#[derive(Default)]
struct Sockets {
    next_id: u64,
    by_user: HashMap<String, Vec<Socket>>,
    /// Seats taken, per user and in all (see [`Seat`]).
    seats: HashMap<String, usize>,
    seated: usize,
}

/// Why a new event stream is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// The user holds [`MAX_SOCKETS_PER_USER`] streams already.
    User,
    /// The instance holds [`MAX_SOCKETS`] streams already.
    Instance,
}

/// The right to one event stream, counted against the bounds from the
/// moment it is taken (the handshake) to the moment it is dropped (the end
/// of the stream, or a handshake that never completed).
///
/// The newest stream is the one refused, never an older one closed to make
/// room: a stream that works is not disturbed by what the same account
/// opens elsewhere, and nobody can use the bound to cut someone's stream.
/// Streams whose other end is gone do not hold their seat for long: a
/// socket that stops answering pings is closed (see `routes::events`).
pub struct Seat {
    hub: Arc<Inner>,
    user_id: String,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut sockets = self.hub.sockets();
        sockets.seated = sockets.seated.saturating_sub(1);
        if let Some(count) = sockets.seats.get_mut(&self.user_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                sockets.seats.remove(&self.user_id);
            }
        }
    }
}

struct Socket {
    id: u64,
    queue: mpsc::Sender<Arc<Event>>,
    overflowed: Arc<AtomicBool>,
}

/// The events handed to one socket. Dropping it ends the subscription.
pub struct Subscription {
    hub: Arc<Inner>,
    user_id: String,
    id: u64,
    queue: mpsc::Receiver<Arc<Event>>,
    overflowed: Arc<AtomicBool>,
    /// Given back when the subscription ends.
    _seat: Seat,
}

/// What a socket finds next in its queue.
pub enum Next {
    Event(Arc<Event>),
    /// Events were dropped: the client must read everything again.
    Resync,
    /// The hub is gone.
    Closed,
}

impl Subscription {
    pub async fn next(&mut self) -> Next {
        let Some(event) = self.queue.recv().await else { return Next::Closed };
        if self.overflowed.swap(false, Ordering::SeqCst) {
            // What is waiting is covered by the resync.
            while self.queue.try_recv().is_ok() {}
            return Next::Resync;
        }
        Next::Event(event)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut sockets = self.hub.sockets();
        if let Some(list) = sockets.by_user.get_mut(&self.user_id) {
            list.retain(|socket| socket.id != self.id);
            if list.is_empty() {
                sockets.by_user.remove(&self.user_id);
            }
        }
    }
}

/// Who an event is handed to.
enum Audience<'a> {
    Everyone,
    Users(&'a [String]),
}

impl Inner {
    fn sockets(&self) -> std::sync::MutexGuard<'_, Sockets> {
        self.sockets.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn is_empty(&self) -> bool {
        self.sockets().by_user.is_empty()
    }

    fn hand(&self, audience: Audience<'_>, event: &Arc<Event>) {
        let sockets = self.sockets();
        let hand = |socket: &Socket| {
            if let Err(mpsc::error::TrySendError::Full(_)) = socket.queue.try_send(event.clone()) {
                socket.overflowed.store(true, Ordering::SeqCst);
            }
        };
        match audience {
            Audience::Everyone => sockets.by_user.values().flatten().for_each(hand),
            Audience::Users(users) => {
                users.iter().filter_map(|user| sockets.by_user.get(user)).flatten().for_each(hand)
            }
        }
    }

    /// The routing task itself missed events: every socket must resync.
    fn resync_all(&self) {
        for socket in self.sockets().by_user.values().flatten() {
            socket.overflowed.store(true, Ordering::SeqCst);
            // Wakes the socket; a full queue wakes it by itself.
            let _ = socket.queue.try_send(Arc::new(Event::brains_changed()));
        }
    }
}

impl EventHub {
    /// Takes a seat for one more event stream of `user_id`, or says which
    /// bound is reached.
    pub fn seat(&self, user_id: &str) -> Result<Seat, Full> {
        let mut sockets = self.inner.sockets();
        if sockets.seats.get(user_id).copied().unwrap_or(0) >= MAX_SOCKETS_PER_USER {
            return Err(Full::User);
        }
        if sockets.seated >= MAX_SOCKETS {
            return Err(Full::Instance);
        }
        sockets.seated += 1;
        *sockets.seats.entry(user_id.to_string()).or_default() += 1;
        Ok(Seat { hub: self.inner.clone(), user_id: user_id.to_string() })
    }

    /// Subscribes the socket holding `seat`. Must be called from the runtime
    /// that serves the socket: the first call starts the routing task on it.
    pub fn subscribe(&self, svc: &Arc<Service>, seat: Seat) -> Subscription {
        let user_id = seat.user_id.as_str();
        let (queue, receiver) = mpsc::channel(SOCKET_QUEUE);
        let overflowed = Arc::new(AtomicBool::new(false));
        let id = {
            let mut sockets = self.inner.sockets();
            sockets.next_id += 1;
            let id = sockets.next_id;
            sockets.by_user.entry(user_id.to_string()).or_default().push(Socket {
                id,
                queue,
                overflowed: overflowed.clone(),
            });
            id
        };
        if !self.inner.routing.swap(true, Ordering::SeqCst) {
            // Weak on both sides: the task ends with the service (its
            // channel closes) or with the hub, and keeps neither alive.
            tokio::spawn(route(Arc::downgrade(&self.inner), Arc::downgrade(svc), svc.subscribe()));
        }
        Subscription {
            hub: self.inner.clone(),
            user_id: user_id.to_string(),
            id,
            queue: receiver,
            overflowed,
            _seat: seat,
        }
    }

    /// Number of sockets subscribed.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.sockets().by_user.values().map(Vec::len).sum()
    }
}

/// The users who may see something of each brain, as last computed.
#[derive(Default)]
struct Audiences {
    /// Brain id → the `rights` counter of the store when the list was
    /// computed, and the list.
    known: HashMap<String, (u64, Arc<Vec<String>>)>,
}

impl Audiences {
    /// `None` when the audience cannot be told: everyone is asked.
    async fn of(&mut self, svc: &Arc<Service>, brain_id: &str) -> Option<Arc<Vec<String>>> {
        // Read before the list is: see `Store::epochs`.
        let rights = svc.store.epochs().rights;
        if let Some((at, users)) = self.known.get(brain_id) {
            if *at == rights {
                return Some(users.clone());
            }
        }
        let (svc, id) = (svc.clone(), brain_id.to_string());
        let users = tokio::task::spawn_blocking(move || svc.brain_audience(&id)).await.ok()?.ok()?;
        let users = Arc::new(users);
        if self.known.len() >= AUDIENCE_CACHE {
            self.known.clear();
        }
        self.known.insert(brain_id.to_string(), (rights, users.clone()));
        Some(users)
    }
}

async fn route(hub: Weak<Inner>, svc: Weak<Service>, mut events: broadcast::Receiver<Event>) {
    let mut audiences = Audiences::default();
    loop {
        let received = events.recv().await;
        let (Some(hub), Some(svc)) = (hub.upgrade(), svc.upgrade()) else { break };
        let event = match received {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => {
                hub.resync_all();
                continue;
            }
            Err(RecvError::Closed) => break,
        };
        if hub.is_empty() {
            continue;
        }
        let event = Arc::new(event);
        let brain_users;
        let audience = match &*event {
            Event::Changed { brain_id, .. } | Event::ScopeChanged { brain_id, user_id: None } => {
                brain_users = audiences.of(&svc, brain_id).await;
                match &brain_users {
                    Some(users) => Audience::Users(users),
                    None => Audience::Everyone,
                }
            }
            Event::ScopeChanged { user_id: Some(user), .. } => Audience::Users(std::slice::from_ref(user)),
            Event::BrainsChanged { users: Some(users) } => Audience::Users(users),
            Event::BrainsChanged { users: None } | Event::PublicUrl { .. } => Audience::Everyone,
        };
        hub.hand(audience, &event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(n: i64) -> Arc<Event> {
        Arc::new(Event::ScopeChanged { brain_id: n.to_string(), user_id: None })
    }

    fn subscribe(hub: &EventHub, user: &str) -> Subscription {
        // The routing task is not under test: events are handed directly.
        hub.inner.routing.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let svc = Arc::new(Service::open(dir.path()).unwrap());
        hub.subscribe(&svc, hub.seat(user).unwrap())
    }

    #[tokio::test]
    async fn streams_are_bounded_per_user_and_for_the_instance() {
        let hub = EventHub::default();
        let mut held: Vec<Subscription> = (0..MAX_SOCKETS_PER_USER).map(|_| subscribe(&hub, "ann")).collect();
        // The newest is refused; the ones in place are untouched.
        assert_eq!(hub.seat("ann").err(), Some(Full::User));
        assert_eq!(hub.len(), MAX_SOCKETS_PER_USER);
        // Someone else is not concerned.
        let bob = hub.seat("bob").unwrap();
        // A stream that ends, or a handshake that never completes, gives
        // its seat back.
        held.pop();
        let again = hub.seat("ann").unwrap();
        assert_eq!(hub.seat("ann").err(), Some(Full::User));
        drop(again);
        drop(bob);
        drop(held);
        assert!(hub.inner.is_empty());
        assert_eq!(hub.inner.sockets().seated, 0);
        assert!(hub.inner.sockets().seats.is_empty());

        // The instance as a whole: many users, each under their own bound.
        let seats: Vec<Seat> = (0..MAX_SOCKETS).map(|n| hub.seat(&format!("user-{n}")).unwrap()).collect();
        assert_eq!(hub.seat("one-more").err(), Some(Full::Instance));
        drop(seats);
        assert!(hub.seat("one-more").is_ok());
    }

    #[tokio::test]
    async fn events_go_to_the_sockets_of_the_users_named() {
        let hub = EventHub::default();
        let mut ann = subscribe(&hub, "ann");
        let mut ann_too = subscribe(&hub, "ann");
        let mut bob = subscribe(&hub, "bob");
        hub.inner.hand(Audience::Users(&["ann".to_string(), "nobody".to_string()]), &changed(1));
        hub.inner.hand(Audience::Everyone, &changed(2));
        let brain = |next: Next| match next {
            Next::Event(event) => match &*event {
                Event::ScopeChanged { brain_id, .. } => brain_id.clone(),
                other => panic!("{other:?}"),
            },
            _ => panic!("expected an event"),
        };
        assert_eq!(brain(ann.next().await), "1");
        assert_eq!(brain(ann.next().await), "2");
        assert_eq!(brain(ann_too.next().await), "1");
        assert_eq!(brain(bob.next().await), "2");

        drop(ann);
        drop(bob);
        assert_eq!(hub.len(), 1);
        drop(ann_too);
        assert!(hub.inner.is_empty());
    }

    /// A socket that does not read fast enough resyncs alone, once, and
    /// then hears events again.
    #[tokio::test]
    async fn a_slow_socket_resyncs_alone() {
        let hub = EventHub::default();
        let mut slow = subscribe(&hub, "slow");
        let mut quick = subscribe(&hub, "quick");
        let both = ["slow".to_string(), "quick".to_string()];
        let total = SOCKET_QUEUE as i64 + 50;
        for n in 0..total {
            hub.inner.hand(Audience::Users(&both), &changed(n));
            assert!(matches!(quick.next().await, Next::Event(_)), "event {n}");
        }
        assert!(matches!(slow.next().await, Next::Resync));
        hub.inner.hand(Audience::Users(&both), &changed(total));
        assert!(matches!(slow.next().await, Next::Event(_)));
        assert!(matches!(quick.next().await, Next::Event(_)));
        assert!(slow.queue.try_recv().is_err(), "what the resync covers is not sent after it");
    }

    #[tokio::test]
    async fn every_socket_resyncs_when_routing_itself_fell_behind() {
        let hub = EventHub::default();
        let mut ann = subscribe(&hub, "ann");
        let mut bob = subscribe(&hub, "bob");
        hub.inner.resync_all();
        assert!(matches!(ann.next().await, Next::Resync));
        assert!(matches!(bob.next().await, Next::Resync));
    }
}
