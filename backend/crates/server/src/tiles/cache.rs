//! The bounded, concurrent, generate-on-miss tile cache.
//!
//! * **Key:** `(gameSeed, level, hilbertIndex(level, x, y))`. The Hilbert index is a
//!   per-level bijection, so it identifies the tile exactly while keeping the tiles a viewport
//!   asks for together adjacent in key space.
//! * **Value:** the *encoded* tile ([`TileBody`]): the JSON bytes plus their gzip and Brotli
//!   forms, each a reference-counted [`Bytes`]. A hit is a shard read-lock, one atomic store
//!   and a refcount bump — nothing is serialised or compressed on the request path.
//! * **Bound:** at most `capacity` entries, so memory is `O(capacity)`, never `O(catalog)`.
//!   Eviction is CLOCK (second chance): O(1), an LRU approximation that lets hits stay
//!   read-only. Shards cut write contention; their capacities sum to exactly `capacity`.
//! * **Single flight:** concurrent misses for one tile share one generation. The generation
//!   runs as its own task on the blocking pool (it is CPU work, so it never stalls the
//!   reactor), bounded to the machine's parallelism, and inserts its result itself — a caller
//!   that goes away mid-flight neither wastes the work nor strands the other waiters.
//!
//! The cache is an optimisation, never the source of truth: every entry can be regenerated
//! from the seed, so eviction only ever costs a regeneration.

use std::{
    collections::HashMap,
    fmt,
    hash::{BuildHasher, RandomState},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};

use bytes::Bytes;
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use stellar_galaxy::{GalaxyShape, GameSeed, TileAddress};
use tokio::sync::Semaphore;

use super::{
    encoding::{self, Encoding},
    generator,
};

/// Entries per shard below which adding shards is not worth the uneven bound.
const MIN_ENTRIES_PER_SHARD: usize = 64;
/// Upper bound on shards.
const MAX_SHARDS: usize = 16;

/// A tile could not be produced. Cheap to clone: every waiter of a flight gets a copy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TileCacheError {
    /// Serialising or compressing the tile failed.
    #[error("tile generation failed: {0}")]
    Generation(Arc<str>),
    /// The generation task was cancelled or panicked.
    #[error("the tile generation task did not complete")]
    Interrupted,
    /// Too many generations are already pending; the caller should retry shortly.
    #[error("too many tile generations are pending")]
    Busy,
}

/// An encoded tile: the exact bytes served, in every content coding.
#[derive(Clone, PartialEq, Eq)]
pub struct TileBody {
    identity: Bytes,
    gzip: Bytes,
    brotli: Bytes,
}

impl TileBody {
    /// Encodes serialised tile JSON into every coding.
    ///
    /// # Errors
    /// [`TileCacheError::Generation`] if a compressor fails (they write to memory, so only on
    /// an internal compressor error).
    pub fn from_json(json: Vec<u8>) -> Result<Self, TileCacheError> {
        let failed = |e: std::io::Error| TileCacheError::Generation(e.to_string().into());
        Ok(Self {
            gzip: encoding::gzip(&json).map_err(failed)?.into(),
            brotli: encoding::brotli(&json).map_err(failed)?.into(),
            identity: json.into(),
        })
    }

    /// The body in `encoding` (a refcount bump, never a copy).
    #[must_use]
    pub fn bytes(&self, encoding: Encoding) -> Bytes {
        match encoding {
            Encoding::Identity => self.identity.clone(),
            Encoding::Gzip => self.gzip.clone(),
            Encoding::Brotli => self.brotli.clone(),
        }
    }

    /// The uncompressed JSON.
    #[must_use]
    pub fn json(&self) -> &[u8] {
        &self.identity
    }
}

impl fmt::Debug for TileBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TileBody")
            .field("identity_bytes", &self.identity.len())
            .field("gzip_bytes", &self.gzip.len())
            .field("brotli_bytes", &self.brotli.len())
            .finish()
    }
}

/// Produces the encoded tile for an address. Must be a pure function of its arguments.
pub type TileSource = dyn Fn(GameSeed, GalaxyShape, TileAddress) -> Result<TileBody, TileCacheError>
    + Send
    + Sync
    + 'static;

/// The production source: generate from the galaxy crate, serialise, compress.
fn procedural(
    seed: GameSeed,
    shape: GalaxyShape,
    address: TileAddress,
) -> Result<TileBody, TileCacheError> {
    let json = generator::generate_json_in(seed, shape, address)
        .map_err(|e| TileCacheError::Generation(e.to_string().into()))?;
    TileBody::from_json(json)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TileKey {
    seed: GameSeed,
    shape: GalaxyShape,
    level: u32,
    hilbert: u64,
}

impl TileKey {
    fn new(seed: GameSeed, shape: GalaxyShape, address: TileAddress) -> Self {
        Self {
            seed,
            shape,
            level: address.level(),
            hilbert: address.hilbert_index(),
        }
    }
}

struct Slot {
    key: TileKey,
    body: Arc<TileBody>,
    /// Set by a hit, cleared by the clock hand: one second chance per sweep.
    referenced: AtomicBool,
}

/// One CLOCK ring.
struct Shard {
    capacity: usize,
    index: HashMap<TileKey, usize>,
    slots: Vec<Slot>,
    hand: usize,
}

impl Shard {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            index: HashMap::with_capacity(capacity.min(1024)),
            slots: Vec::with_capacity(capacity.min(1024)),
            hand: 0,
        }
    }

    fn get(&self, key: &TileKey) -> Option<Arc<TileBody>> {
        let slot = self.slots.get(*self.index.get(key)?)?;
        slot.referenced.store(true, Ordering::Relaxed);
        Some(slot.body.clone())
    }

    /// Inserts (or replaces) an entry; returns whether another entry was evicted for it.
    fn insert(&mut self, key: TileKey, body: Arc<TileBody>) -> bool {
        let slot = Slot {
            key,
            body,
            referenced: AtomicBool::new(false),
        };
        if let Some(&at) = self.index.get(&key) {
            self.slots[at] = slot;
            return false;
        }
        if self.slots.len() < self.capacity {
            self.index.insert(key, self.slots.len());
            self.slots.push(slot);
            return false;
        }
        // Full: advance the hand to the first slot without a second chance left. Terminates
        // within two sweeps because every slot passed over loses its chance.
        loop {
            let at = self.hand;
            self.hand = (self.hand + 1) % self.slots.len();
            if self.slots[at].referenced.swap(false, Ordering::Relaxed) {
                continue;
            }
            self.index.remove(&self.slots[at].key);
            self.index.insert(key, at);
            self.slots[at] = slot;
            return true;
        }
    }
}

type Flight = Shared<BoxFuture<'static, Result<Arc<TileBody>, TileCacheError>>>;

/// A pending generation and the number of callers currently waiting for it.
struct Boarding {
    flight: Flight,
    waiters: Arc<AtomicUsize>,
}

/// One caller waiting on a flight. Counted under the `flights` lock, released on drop.
struct Waiter(Arc<AtomicUsize>);

impl Drop for Waiter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Inner {
    capacity: usize,
    shards: Box<[RwLock<Shard>]>,
    hasher: RandomState,
    /// Generations in progress, by key. An entry lives from just before its task is spawned
    /// until just after the task has inserted the result into its shard.
    flights: Mutex<HashMap<TileKey, Boarding>>,
    /// Most generations that may be pending (queued or running) at once; a miss beyond it is
    /// refused with [`TileCacheError::Busy`] instead of queueing without bound.
    max_pending: usize,
    /// Bounds concurrent generations to the machine's parallelism.
    permits: Arc<Semaphore>,
    source: Box<TileSource>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock cannot leave these maps logically inconsistent.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn shard(&self, key: &TileKey) -> &RwLock<Shard> {
        // `shards` is never empty; the modulo keeps the index in range.
        &self.shards[(self.hasher.hash_one(key) % self.shards.len() as u64) as usize]
    }

    fn lookup(&self, key: &TileKey) -> Option<Arc<TileBody>> {
        self.shard(key)
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
    }

    fn contains(&self, key: &TileKey) -> bool {
        self.shard(key)
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .index
            .contains_key(key)
    }

    fn insert(&self, key: TileKey, body: Arc<TileBody>) {
        let evicted = self
            .shard(&key)
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, body);
        if evicted {
            metrics::counter!("tile_cache_evictions_total").increment(1);
        }
    }

    fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|shard| {
                shard
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .slots
                    .len()
            })
            .sum()
    }
}

/// Removes a key's flight when dropped — on success (after the insert), on failure and on
/// panic alike, so a flight can never outlive its task.
struct Landing {
    inner: Arc<Inner>,
    key: TileKey,
    /// Cleared when the flight was already unregistered (an abandoned, never-started one).
    armed: bool,
}

impl Drop for Landing {
    fn drop(&mut self) {
        if self.armed {
            lock(&self.inner.flights).remove(&self.key);
        }
    }
}

/// The tile cache. Cloning is cheap and shares the same cache.
#[derive(Clone)]
pub struct TileCache {
    inner: Arc<Inner>,
}

impl fmt::Debug for TileCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TileCache")
            .field("capacity", &self.inner.capacity)
            .field("shards", &self.inner.shards.len())
            .field("len", &self.len())
            .finish()
    }
}

impl TileCache {
    /// A cache of at most `capacity` procedural tiles (a zero capacity is raised to one).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self::with_source(capacity, procedural)
    }

    /// A cache over a custom [`TileSource`] (tests, instrumentation).
    #[must_use]
    pub fn with_source(
        capacity: usize,
        source: impl Fn(GameSeed, GalaxyShape, TileAddress) -> Result<TileBody, TileCacheError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let capacity = capacity.max(1);
        let shard_count = (capacity / MIN_ENTRIES_PER_SHARD).clamp(1, MAX_SHARDS);
        let shards = (0..shard_count)
            .map(|i| {
                // Spread the remainder so the shard capacities sum to exactly `capacity`.
                let share = capacity / shard_count + usize::from(i < capacity % shard_count);
                RwLock::new(Shard::new(share))
            })
            .collect();
        let parallelism = std::thread::available_parallelism().map_or(2, usize::from);
        Self {
            inner: Arc::new(Inner {
                capacity,
                shards,
                hasher: RandomState::new(),
                flights: Mutex::new(HashMap::new()),
                max_pending: usize::MAX,
                permits: Arc::new(Semaphore::new(parallelism)),
                source: Box::new(source),
            }),
        }
    }

    /// Bounds the generations that may be pending at once (`tiles.max_pending_generations`);
    /// zero is raised to one. Call before the cache is shared.
    #[must_use]
    pub fn with_max_pending(mut self, max_pending: usize) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.max_pending = max_pending.max(1);
        }
        self
    }

    /// The pending-generation bound.
    #[must_use]
    pub fn max_pending(&self) -> usize {
        self.inner.max_pending
    }

    /// Generations pending right now (queued for a core or running).
    #[must_use]
    pub fn pending(&self) -> usize {
        lock(&self.inner.flights).len()
    }

    /// The encoded small-galaxy tile at `(seed, address)`; see [`Self::get_in`].
    ///
    /// # Errors
    /// [`TileCacheError`] if generation failed; nothing is cached and a later call retries.
    pub async fn get(
        &self,
        seed: GameSeed,
        address: TileAddress,
    ) -> Result<Arc<TileBody>, TileCacheError> {
        self.get_in(seed, GalaxyShape::SMALL, address).await
    }

    /// The encoded tile at `(seed, shape, address)`: from the cache, or generated once
    /// (however many callers are waiting for it) and retained. The shape is part of the key:
    /// the same address in two shapes is two unrelated tiles.
    ///
    /// Must be called within a tokio runtime.
    ///
    /// # Errors
    /// [`TileCacheError`] if generation failed; nothing is cached and a later call retries.
    /// [`TileCacheError::Busy`] if the tile is not cached and the pending-generation bound is
    /// reached.
    pub async fn get_in(
        &self,
        seed: GameSeed,
        shape: GalaxyShape,
        address: TileAddress,
    ) -> Result<Arc<TileBody>, TileCacheError> {
        let key = TileKey::new(seed, shape, address);
        if let Some(hit) = self.inner.lookup(&key) {
            metrics::counter!("tile_cache_hits_total").increment(1);
            return Ok(hit);
        }
        let (flight, _waiter) = {
            let mut flights = lock(&self.inner.flights);
            if let Some(boarding) = flights.get(&key) {
                boarding.waiters.fetch_add(1, Ordering::SeqCst);
                (boarding.flight.clone(), Waiter(boarding.waiters.clone()))
            } else if let Some(hit) = self.inner.lookup(&key) {
                // A flight landed between the first lookup and taking the lock: it inserts
                // into the shard *before* it leaves `flights`, so this re-check is exact.
                metrics::counter!("tile_cache_hits_total").increment(1);
                return Ok(hit);
            } else if flights.len() >= self.inner.max_pending {
                metrics::counter!("tile_cache_busy_total").increment(1);
                return Err(TileCacheError::Busy);
            } else {
                // Spawned and registered under the lock, so the task cannot land (and try to
                // unregister) before it is registered.
                let waiters = Arc::new(AtomicUsize::new(1));
                let flight = self.take_off(key, seed, shape, address, waiters.clone());
                flights.insert(
                    key,
                    Boarding {
                        flight: flight.clone(),
                        waiters: waiters.clone(),
                    },
                );
                (flight, Waiter(waiters))
            }
        };
        metrics::counter!("tile_cache_misses_total").increment(1);
        flight.await
    }

    fn take_off(
        &self,
        key: TileKey,
        seed: GameSeed,
        shape: GalaxyShape,
        address: TileAddress,
        waiters: Arc<AtomicUsize>,
    ) -> Flight {
        let inner = self.inner.clone();
        let task = tokio::spawn(async move {
            let mut landing = Landing {
                inner: inner.clone(),
                key,
                armed: true,
            };
            let permit = inner
                .permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| TileCacheError::Interrupted)?;
            {
                // Every caller left while this flight queued for a core: abandon it before
                // paying for the generation. Waiters join under this lock, so the check and
                // the unregistration are atomic and nobody can be waiting on the result.
                let mut flights = lock(&inner.flights);
                if waiters.load(Ordering::SeqCst) == 0 {
                    flights.remove(&key);
                    landing.armed = false;
                    metrics::counter!("tile_generations_abandoned_total").increment(1);
                    return Err(TileCacheError::Interrupted);
                }
            }
            tokio::task::spawn_blocking(move || {
                // Declared first, so dropped last: the flight ends only after the insert.
                let _landing = landing;
                let _permit = permit;
                let started = Instant::now();
                let body = Arc::new((inner.source)(seed, shape, address)?);
                metrics::histogram!("tile_generation_duration_seconds")
                    .record(started.elapsed().as_secs_f64());
                inner.insert(key, body.clone());
                Ok(body)
            })
            .await
            .unwrap_or(Err(TileCacheError::Interrupted))
        });
        async move { task.await.unwrap_or(Err(TileCacheError::Interrupted)) }
            .boxed()
            .shared()
    }

    /// Whether the tile is cached right now. Does not count as a use.
    #[must_use]
    pub fn contains(&self, seed: GameSeed, address: TileAddress) -> bool {
        self.contains_in(seed, GalaxyShape::SMALL, address)
    }

    /// Whether the tile of the given shape is cached right now. Does not count as a use.
    #[must_use]
    pub fn contains_in(&self, seed: GameSeed, shape: GalaxyShape, address: TileAddress) -> bool {
        self.inner.contains(&TileKey::new(seed, shape, address))
    }

    /// Number of cached tiles (never more than [`Self::capacity`]).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The maximum number of cached tiles.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::*;

    fn address(level: u32, x: u64, y: u64) -> TileAddress {
        TileAddress::new(level, x, y).expect("valid test address")
    }

    fn seed(value: i64) -> GameSeed {
        GameSeed::new(value)
    }

    /// A cache whose source counts its calls (and optionally dawdles).
    fn counting(capacity: usize, delay: Duration) -> (TileCache, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let cache = TileCache::with_source(capacity, move |seed, shape, address| {
            counter.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(delay);
            procedural(seed, shape, address)
        });
        (cache, calls)
    }

    #[tokio::test]
    async fn miss_generates_then_hit_returns_the_same_entry() {
        let (cache, calls) = counting(16, Duration::ZERO);
        assert!(!cache.contains(seed(42), address(4, 8, 8)));
        assert!(cache.is_empty());

        let first = cache.get(seed(42), address(4, 8, 8)).await.expect("tile");
        assert!(cache.contains(seed(42), address(4, 8, 8)));
        let second = cache.get(seed(42), address(4, 8, 8)).await.expect("tile");

        assert!(Arc::ptr_eq(&first, &second), "a hit is the cached entry");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(cache.len(), 1);
    }

    #[tokio::test]
    async fn a_hit_is_byte_identical_to_cold_generation() {
        let cache = TileCache::new(16);
        let cold = procedural(seed(777), GalaxyShape::SMALL, address(4, 8, 8)).expect("tile");
        let miss = cache.get(seed(777), address(4, 8, 8)).await.expect("tile");
        let hit = cache.get(seed(777), address(4, 8, 8)).await.expect("tile");
        let other_cache = TileCache::new(16)
            .get(seed(777), address(4, 8, 8))
            .await
            .expect("tile");
        for body in [&miss, &hit, &other_cache] {
            assert_eq!(**body, cold);
        }
        assert_eq!(
            cold.json(),
            generator::generate_json(seed(777), address(4, 8, 8)).expect("json")
        );
        assert_ne!(cold.bytes(Encoding::Gzip), cold.bytes(Encoding::Identity));
        assert_ne!(cold.bytes(Encoding::Brotli), cold.bytes(Encoding::Gzip));
    }

    #[tokio::test]
    async fn bounded_and_evicts_beyond_capacity() {
        let (cache, calls) = counting(4, Duration::ZERO);
        assert_eq!(cache.capacity(), 4);
        for x in 0..10 {
            cache.get(seed(1), address(4, x, 0)).await.expect("tile");
            assert!(cache.len() <= 4);
        }
        assert_eq!(cache.len(), 4);
        assert_eq!(calls.load(Ordering::SeqCst), 10);
        // The newest entry is always resident; an evicted one regenerates on demand.
        assert!(cache.contains(seed(1), address(4, 9, 0)));
        assert!(!cache.contains(seed(1), address(4, 0, 0)));
        cache.get(seed(1), address(4, 0, 0)).await.expect("tile");
        assert_eq!(calls.load(Ordering::SeqCst), 11);
        assert_eq!(cache.len(), 4);
    }

    #[tokio::test]
    async fn eviction_spares_recently_used_entries() {
        let (cache, _) = counting(3, Duration::ZERO);
        for x in 0..3 {
            cache.get(seed(1), address(4, x, 0)).await.expect("tile");
        }
        // Touch the oldest; the next insert must take an untouched entry instead.
        cache.get(seed(1), address(4, 0, 0)).await.expect("tile");
        cache.get(seed(1), address(4, 3, 0)).await.expect("tile");
        assert!(cache.contains(seed(1), address(4, 0, 0)));
        assert!(!cache.contains(seed(1), address(4, 1, 0)));
        assert!(cache.contains(seed(1), address(4, 2, 0)));
        assert!(cache.contains(seed(1), address(4, 3, 0)));
    }

    #[tokio::test]
    async fn large_caches_shard_but_keep_the_exact_bound() {
        let cache = TileCache::new(1000);
        assert_eq!(cache.inner.shards.len(), 15);
        let total: usize = cache
            .inner
            .shards
            .iter()
            .map(|s| s.read().expect("lock").capacity)
            .sum();
        assert_eq!(total, 1000);
        assert_eq!(TileCache::new(0).capacity(), 1);
        assert_eq!(TileCache::new(100_000).inner.shards.len(), MAX_SHARDS);
    }

    #[tokio::test]
    async fn distinct_addresses_seeds_and_levels_are_distinct_entries() {
        let cache = TileCache::new(64);
        for (s, addr) in [
            (1, address(4, 0, 0)),
            (1, address(4, 1, 0)),
            (1, address(4, 0, 1)),
            (2, address(4, 0, 0)),
            (1, address(5, 0, 0)),
        ] {
            cache.get(seed(s), addr).await.expect("tile");
            assert!(cache.contains(seed(s), addr));
        }
        assert_eq!(cache.len(), 5);
    }

    #[test]
    fn hilbert_keys_of_distinct_tiles_do_not_collide() {
        let level = 4;
        let keys: HashSet<TileKey> = (0..16)
            .flat_map(|y| {
                (0..16)
                    .map(move |x| TileKey::new(seed(1), GalaxyShape::SMALL, address(level, x, y)))
            })
            .collect();
        assert_eq!(keys.len(), 256);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_misses_for_one_tile_generate_once() {
        let (cache, calls) = counting(16, Duration::from_millis(50));
        let tasks: Vec<_> = (0..32)
            .map(|_| {
                let cache = cache.clone();
                tokio::spawn(async move { cache.get(seed(9), address(5, 16, 16)).await })
            })
            .collect();
        let mut bodies = Vec::new();
        for task in tasks {
            bodies.push(task.await.expect("task").expect("tile"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "single flight");
        assert!(bodies.iter().all(|b| Arc::ptr_eq(b, &bodies[0])));
        assert!(lock(&cache.inner.flights).is_empty());
        assert_eq!(cache.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_abandoned_miss_still_lands_in_the_cache() {
        let (cache, calls) = counting(16, Duration::from_millis(50));
        let impatient = tokio::time::timeout(
            Duration::from_millis(5),
            cache.get(seed(9), address(5, 1, 1)),
        )
        .await;
        assert!(impatient.is_err(), "the caller gave up");

        // The flight carries on without its caller; a later caller joins or hits it.
        cache.get(seed(9), address(5, 1, 1)).await.expect("tile");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(cache.contains(seed(9), address(5, 1, 1)));
        assert!(lock(&cache.inner.flights).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn misses_beyond_the_pending_bound_are_refused_not_queued() {
        let (cache, calls) = counting(64, Duration::from_millis(200));
        let cache = cache.with_max_pending(2);
        let first = tokio::spawn({
            let cache = cache.clone();
            async move { cache.get(seed(9), address(5, 1, 1)).await }
        });
        let second = tokio::spawn({
            let cache = cache.clone();
            async move { cache.get(seed(9), address(5, 2, 2)).await }
        });
        while cache.pending() < 2 {
            tokio::task::yield_now().await;
        }
        // A third distinct miss is refused; joining a pending flight is still allowed.
        assert_eq!(
            cache.get(seed(9), address(5, 3, 3)).await,
            Err(TileCacheError::Busy)
        );
        cache.get(seed(9), address(5, 1, 1)).await.expect("joined");
        first.await.expect("task").expect("tile");
        second.await.expect("task").expect("tile");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // Room again once the flights landed; hits never count against the bound.
        cache.get(seed(9), address(5, 3, 3)).await.expect("tile");
        assert_eq!(cache.pending(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_queued_flight_nobody_waits_for_is_never_generated() {
        let (cache, calls) = counting(64, Duration::from_millis(100));
        // Occupy every generation permit so further flights queue.
        let cores = cache.inner.permits.available_permits();
        let busy: Vec<_> = (0..cores as u64)
            .map(|i| {
                let cache = cache.clone();
                tokio::spawn(async move { cache.get(seed(9), address(8, i, 0)).await })
            })
            .collect();
        while cache.inner.permits.available_permits() > 0 {
            tokio::task::yield_now().await;
        }
        let gone = tokio::time::timeout(
            Duration::from_millis(5),
            cache.get(seed(9), address(8, 200, 200)),
        )
        .await;
        assert!(gone.is_err(), "the only caller gave up while queued");
        for task in busy {
            task.await.expect("task").expect("tile");
        }
        while cache.pending() > 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            cores,
            "abandoned flight skipped"
        );
        assert!(!cache.contains(seed(9), address(8, 200, 200)));
        cache
            .get(seed(9), address(8, 200, 200))
            .await
            .expect("retried");
    }

    #[tokio::test]
    async fn failures_are_shared_not_cached_and_retried() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let cache = TileCache::with_source(8, move |seed, shape, address| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(TileCacheError::Generation("boom".into()))
            } else {
                procedural(seed, shape, address)
            }
        });
        assert_eq!(
            cache.get(seed(1), address(3, 0, 0)).await,
            Err(TileCacheError::Generation("boom".into()))
        );
        assert!(cache.is_empty());
        assert!(lock(&cache.inner.flights).is_empty());
        cache.get(seed(1), address(3, 0, 0)).await.expect("retried");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_panicking_source_does_not_strand_the_flight() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let cache = TileCache::with_source(8, move |seed, shape, address| {
            assert!(
                counter.fetch_add(1, Ordering::SeqCst) > 0,
                "first call panics"
            );
            procedural(seed, shape, address)
        });
        assert_eq!(
            cache.get(seed(1), address(3, 0, 0)).await,
            Err(TileCacheError::Interrupted)
        );
        assert!(lock(&cache.inner.flights).is_empty());
        cache.get(seed(1), address(3, 0, 0)).await.expect("retried");
    }

    #[tokio::test]
    async fn shapes_are_separate_cache_entries() {
        let (cache, calls) = counting(16, Duration::ZERO);
        let addr = address(2, 1, 1);
        let small = cache.get(seed(5), addr).await.expect("tile");
        assert!(cache.contains(seed(5), addr));
        assert!(!cache.contains_in(seed(5), GalaxyShape::COLOSSAL, addr));
        let big = cache
            .get_in(seed(5), GalaxyShape::COLOSSAL, addr)
            .await
            .expect("tile");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one generation per shape");
        assert_ne!(small.json(), big.json());
        assert!(cache.contains_in(seed(5), GalaxyShape::COLOSSAL, addr));
        // `get` is `get_in` for the default shape: a hit, not a third generation.
        cache
            .get_in(seed(5), GalaxyShape::SMALL, addr)
            .await
            .expect("tile");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(cache.len(), 2);
    }
}
