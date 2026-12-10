use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sliding-window rate limiter keyed by an arbitrary string (IP, e-mail…).
///
/// Kept in memory: a restart resets the counters, which is acceptable for a
/// single-process server.
pub struct RateLimiter {
    max: usize,
    window: Duration,
    hits: Mutex<Hits>,
}

/// Keys past which expired ones are swept out.
const SWEEP_ABOVE: usize = 10_000;
/// The sweep reads every key: not more often than this.
const SWEEP_EVERY: Duration = Duration::from_secs(1);
/// Keys a limiter holds at most. Whoever sends from enough addresses to
/// get there is refused under any new key until some expire: memory stays
/// bounded, and filling the table does not buy unlimited attempts.
const MAX_KEYS: usize = 100_000;

#[derive(Default)]
struct Hits {
    by_key: HashMap<String, Vec<Instant>>,
    swept: Option<Instant>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        RateLimiter { max, window, hits: Mutex::new(Hits::default()) }
    }

    /// Records an attempt. Returns false when the caller is over the limit.
    pub fn check(&self, key: &str) -> bool {
        self.take(key, self.max, self.window).is_some()
    }

    /// Records an attempt against a limit given by the caller, for limits
    /// that are settings. `None` when the key is over the limit; otherwise
    /// what [`RateLimiter::give_back`] takes to undo the recording.
    ///
    /// Taking before the outcome is known and giving back on success counts
    /// failures only, without letting a burst of requests through while
    /// none of them has failed yet.
    pub fn take(&self, key: &str, max: usize, window: Duration) -> Option<Instant> {
        let now = Instant::now();
        let mut guard = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        let Hits { by_key: hits, swept } = &mut *guard;
        let due = swept.is_none_or(|at| now.duration_since(at) >= SWEEP_EVERY);
        if hits.len() > SWEEP_ABOVE && (due || hits.len() >= MAX_KEYS) {
            let keep = window.max(self.window);
            hits.retain(|_, v| v.last().map(|t| now.duration_since(*t) < keep).unwrap_or(false));
            *swept = Some(now);
        }
        if hits.len() >= MAX_KEYS && !hits.contains_key(key) {
            return None;
        }
        let entry = hits.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < window);
        if entry.len() >= max {
            return None;
        }
        // Two attempts never share an instant, so each can be given back.
        let at = entry.last().map_or(now, |last| now.max(*last + Duration::from_nanos(1)));
        entry.push(at);
        Some(at)
    }

    /// Forgets one attempt recorded by [`RateLimiter::take`].
    pub fn give_back(&self, key: &str, taken: Instant) {
        let mut hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = hits.by_key.get_mut(key) {
            entry.retain(|t| *t != taken);
            if entry.is_empty() {
                hits.by_key.remove(key);
            }
        }
    }

    /// True when the key is over the limit, without recording an attempt.
    pub fn blocked(&self, key: &str) -> bool {
        let now = Instant::now();
        let hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        hits.by_key
            .get(key)
            .map(|v| v.iter().filter(|t| now.duration_since(**t) < self.window).count() >= self.max)
            .unwrap_or(false)
    }

    /// Forgets a key (after a successful login, for instance).
    pub fn reset(&self, key: &str) {
        self.hits.lock().unwrap_or_else(|p| p.into_inner()).by_key.remove(key);
    }
}

/// For how long an address counts as one an account signs in from.
const KNOWN_FOR: Duration = Duration::from_secs(30 * 24 * 3600);
/// Addresses remembered per account; the oldest gives way.
const KNOWN_PER_ACCOUNT: usize = 8;

/// The addresses each account was lately signed in from.
///
/// Failed sign-ins to an account are counted apart for such an address, so
/// that someone failing from elsewhere cannot keep the owner out of it
/// (see `docs/security.md`). Kept in memory, like the counters.
#[derive(Default)]
pub struct KnownAddresses {
    seen: Mutex<HashMap<String, Vec<(String, Instant)>>>,
}

impl KnownAddresses {
    /// Notes a successful sign-in to `account` from `address`.
    pub fn remember(&self, account: &str, address: &str) {
        let now = Instant::now();
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        if seen.len() > 50_000 {
            seen.retain(|_, v| v.iter().any(|(_, at)| now.duration_since(*at) < KNOWN_FOR));
        }
        let entry = seen.entry(account.to_string()).or_default();
        entry.retain(|(known, at)| known != address && now.duration_since(*at) < KNOWN_FOR);
        if entry.len() >= KNOWN_PER_ACCOUNT {
            entry.remove(0);
        }
        entry.push((address.to_string(), now));
    }

    /// Whether `account` was signed in to from `address` lately.
    pub fn knows(&self, account: &str, address: &str) -> bool {
        let now = Instant::now();
        let seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        seen.get(account).is_some_and(|v| {
            v.iter().any(|(known, at)| known == address && now.duration_since(*at) < KNOWN_FOR)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attempt_given_back_does_not_count() {
        let rl = RateLimiter::new(1, Duration::from_secs(60));
        let window = Duration::from_secs(60);
        // The limit comes with each call, not from the limiter.
        let first = rl.take("a", 2, window).unwrap();
        let second = rl.take("a", 2, window).unwrap();
        assert_ne!(first, second);
        assert!(rl.take("a", 2, window).is_none());
        rl.give_back("a", first);
        let third = rl.take("a", 2, window).unwrap();
        assert!(rl.take("a", 2, window).is_none());
        // Giving back twice, or what was never taken, changes nothing.
        rl.give_back("a", first);
        assert!(rl.take("a", 2, window).is_none());
        rl.give_back("a", second);
        rl.give_back("a", third);
        assert!(rl.take("a", 1, window).is_some());
        // A shorter window forgets sooner.
        std::thread::sleep(Duration::from_millis(30));
        assert!(rl.take("a", 1, Duration::from_millis(20)).is_some());
    }

    #[test]
    fn known_addresses_are_per_account() {
        let known = KnownAddresses::default();
        assert!(!known.knows("ada@example.test", "10.0.0.1"));
        known.remember("ada@example.test", "10.0.0.1");
        assert!(known.knows("ada@example.test", "10.0.0.1"));
        assert!(!known.knows("ada@example.test", "10.0.0.2"));
        assert!(!known.knows("bob@example.test", "10.0.0.1"));
        // Only the latest few addresses of an account are remembered.
        for i in 0..KNOWN_PER_ACCOUNT {
            known.remember("ada@example.test", &format!("10.0.1.{i}"));
        }
        assert!(!known.knows("ada@example.test", "10.0.0.1"));
        assert!(known.knows("ada@example.test", "10.0.1.0"));
    }

    #[test]
    fn the_table_of_keys_is_bounded() {
        let rl = RateLimiter::new(5, Duration::from_millis(1500));
        for i in 0..MAX_KEYS {
            assert!(rl.check(&format!("k{i}")), "key {i}");
        }
        let held = || rl.hits.lock().unwrap().by_key.len();
        assert_eq!(held(), MAX_KEYS);
        // Full of keys that still count: a new one is refused and not
        // stored, a known one goes on as before.
        assert!(!rl.check("one-more"));
        assert!(!rl.check("and-another"));
        assert_eq!(held(), MAX_KEYS);
        assert!(rl.check(&format!("k{}", MAX_KEYS - 1)));
        // Once they have expired they make room.
        std::thread::sleep(Duration::from_millis(1600));
        assert!(rl.check("one-more"));
        assert_eq!(held(), 1);
    }

    #[test]
    fn limits_and_recovers() {
        let rl = RateLimiter::new(2, Duration::from_millis(40));
        assert!(rl.check("a"));
        assert!(rl.check("a"));
        assert!(!rl.check("a"));
        assert!(rl.check("b"));
        std::thread::sleep(Duration::from_millis(50));
        assert!(rl.check("a"));
        rl.reset("a");
        assert!(rl.check("a"));
    }
}
