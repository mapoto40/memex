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
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        RateLimiter { max, window, hits: Mutex::new(HashMap::new()) }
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
        let mut hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        if hits.len() > 10_000 {
            let keep = window.max(self.window);
            hits.retain(|_, v| v.last().map(|t| now.duration_since(*t) < keep).unwrap_or(false));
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
        if let Some(entry) = hits.get_mut(key) {
            entry.retain(|t| *t != taken);
            if entry.is_empty() {
                hits.remove(key);
            }
        }
    }

    /// True when the key is over the limit, without recording an attempt.
    pub fn blocked(&self, key: &str) -> bool {
        let now = Instant::now();
        let hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        hits.get(key)
            .map(|v| v.iter().filter(|t| now.duration_since(**t) < self.window).count() >= self.max)
            .unwrap_or(false)
    }

    /// Forgets a key (after a successful login, for instance).
    pub fn reset(&self, key: &str) {
        self.hits.lock().unwrap_or_else(|p| p.into_inner()).remove(key);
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
