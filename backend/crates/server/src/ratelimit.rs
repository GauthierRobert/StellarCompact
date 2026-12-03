//! A bounded keyed token-bucket limiter.
//!
//! One bucket per key (a principal, a client address). The key table is bounded: when it is
//! full, stale buckets are dropped first, and if every bucket is fresh the **least recently
//! seen** one is recycled. A full table therefore never refuses a key it has not seen — an
//! attacker cycling through keys cannot lock everyone else out (they only recycle their own
//! oldest buckets, and a recycled bucket starts full, which is all a fresh key would get).

use std::{
    collections::HashMap,
    hash::Hash,
    sync::Mutex,
    time::{Duration, Instant},
};

struct Bucket {
    tokens: f64,
    seen: Instant,
}

struct Table<K> {
    buckets: HashMap<K, Bucket>,
    last_sweep: Instant,
}

/// A keyed token bucket: `burst` tokens per key, refilled at `per_second`.
pub struct KeyedLimiter<K> {
    per_second: f64,
    burst: f64,
    max_keys: usize,
    table: Mutex<Table<K>>,
}

impl<K> std::fmt::Debug for KeyedLimiter<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyedLimiter")
            .field("per_second", &self.per_second)
            .field("burst", &self.burst)
            .field("max_keys", &self.max_keys)
            .finish_non_exhaustive()
    }
}

/// The outcome of taking a token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Take {
    /// A token was taken.
    Allowed,
    /// The bucket is empty; a token is available again after this long.
    Limited(Duration),
}

impl Take {
    /// Whether the request may proceed.
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

impl<K: Eq + Hash + Clone> KeyedLimiter<K> {
    /// A limiter of `burst` tokens per key refilled at `per_second`, tracking at most
    /// `max_keys` keys (at least 1).
    #[must_use]
    pub fn new(per_second: f64, burst: f64, max_keys: usize) -> Self {
        Self {
            per_second: per_second.max(f64::MIN_POSITIVE),
            burst: burst.max(1.0),
            max_keys: max_keys.max(1),
            table: Mutex::new(Table {
                buckets: HashMap::new(),
                last_sweep: Instant::now(),
            }),
        }
    }

    /// A limiter expressed per minute (burst = the per-minute allowance).
    #[must_use]
    pub fn per_minute(per_minute: u32, max_keys: usize) -> Self {
        let allowance = f64::from(per_minute.max(1));
        Self::new(allowance / 60.0, allowance, max_keys)
    }

    /// How long an untouched bucket takes to be full again (then it carries no information).
    fn full_after(&self) -> Duration {
        Duration::from_secs_f64((self.burst / self.per_second).min(86_400.0))
    }

    /// Takes one token for `key` at `now`.
    pub fn take_at(&self, key: &K, now: Instant) -> Take {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        if !table.buckets.contains_key(key) && table.buckets.len() >= self.max_keys {
            self.make_room(&mut table, now);
        }
        let bucket = table.buckets.entry(key.clone()).or_insert(Bucket {
            tokens: self.burst,
            seen: now,
        });
        let elapsed = now.saturating_duration_since(bucket.seen).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.per_second).min(self.burst);
        bucket.seen = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Take::Allowed
        } else {
            let wait = (1.0 - bucket.tokens) / self.per_second;
            Take::Limited(Duration::from_secs_f64(wait.clamp(0.0, 86_400.0)))
        }
    }

    /// Takes one token for `key` now.
    pub fn take(&self, key: &K) -> Take {
        self.take_at(key, Instant::now())
    }

    /// Frees at least one slot: buckets that would be full again are dropped (at most one
    /// sweep per second), else the least recently seen bucket is recycled.
    fn make_room(&self, table: &mut Table<K>, now: Instant) {
        if now.saturating_duration_since(table.last_sweep) >= Duration::from_secs(1) {
            let horizon = self.full_after();
            table
                .buckets
                .retain(|_, bucket| now.saturating_duration_since(bucket.seen) < horizon);
            table.last_sweep = now;
            if table.buckets.len() < self.max_keys {
                return;
            }
        }
        // Sampling keeps this O(1)-ish under a key flood: the oldest of a bounded sample.
        const SAMPLE: usize = 64;
        let victim = table
            .buckets
            .iter()
            .take(SAMPLE)
            .min_by_key(|(_, bucket)| bucket.seen)
            .map(|(key, _)| key.clone());
        if let Some(victim) = victim {
            table.buckets.remove(&victim);
        }
    }

    /// Keys currently tracked (tests, metrics).
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .buckets
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_allows_its_burst_then_refills_at_the_rate() {
        let limiter = KeyedLimiter::per_minute(2, 16);
        let start = Instant::now();
        let alice = "alice".to_owned();
        assert!(limiter.take_at(&alice, start).is_allowed());
        assert!(limiter.take_at(&alice, start).is_allowed());
        let Take::Limited(wait) = limiter.take_at(&alice, start) else {
            panic!("the third take within the minute is limited");
        };
        assert!(wait > Duration::from_secs(20) && wait <= Duration::from_secs(30));
        assert!(
            limiter.take_at(&"bob".to_owned(), start).is_allowed(),
            "keys are independent"
        );
        assert!(
            limiter
                .take_at(&alice, start + Duration::from_secs(31))
                .is_allowed()
        );
        assert!(
            !limiter
                .take_at(&alice, start + Duration::from_secs(32))
                .is_allowed()
        );
    }

    #[test]
    fn a_full_key_table_never_locks_out_new_or_existing_keys() {
        let limiter: KeyedLimiter<u32> = KeyedLimiter::per_minute(5, 8);
        let start = Instant::now();
        // An attacker floods the table with fresh keys, all within the same instant.
        for key in 0..10_000 {
            assert!(
                limiter.take_at(&key, start).is_allowed(),
                "a key never seen before is always served"
            );
            assert!(limiter.tracked() <= 8, "the table stays bounded");
        }
        // A legitimate newcomer is still served, repeatedly, up to its own allowance.
        for _ in 0..5 {
            assert!(limiter.take_at(&1_000_000, start).is_allowed());
        }
        assert!(!limiter.take_at(&1_000_000, start).is_allowed());
    }

    #[test]
    fn stale_buckets_are_swept_before_anything_is_recycled() {
        let limiter: KeyedLimiter<u32> = KeyedLimiter::new(1.0, 2.0, 4);
        let start = Instant::now();
        for key in 0..4 {
            limiter.take_at(&key, start);
        }
        // Two seconds later every bucket is full again: all four are dropped at once.
        limiter.take_at(&99, start + Duration::from_secs(3));
        assert_eq!(limiter.tracked(), 1);
    }
}
