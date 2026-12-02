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
        let now = Instant::now();
        let mut hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        if hits.len() > 10_000 {
            hits.retain(|_, v| v.last().map(|t| now.duration_since(*t) < self.window).unwrap_or(false));
        }
        let entry = hits.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        if entry.len() >= self.max {
            return false;
        }
        entry.push(now);
        true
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

#[cfg(test)]
mod tests {
    use super::*;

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
