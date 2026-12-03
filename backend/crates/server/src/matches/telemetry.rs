//! Metric names of the match service.

/// Gauge: matches with a running tick loop on this instance.
pub const MATCHES_RUNNING: &str = "matches_running";
/// Gauge: matches held in memory (running or not).
pub const MATCHES_LOADED: &str = "matches_loaded";
/// Histogram: wall time of one whole tick (gather, resolve, encode, commit, publish).
pub const TICK_DURATION_SECONDS: &str = "tick_duration_seconds";
/// Histogram: wall time of the tick commit (including retries).
pub const TICK_COMMIT_DURATION_SECONDS: &str = "tick_commit_duration_seconds";
/// Counter: ticks that could not be committed (each stops its match).
pub const TICK_COMMIT_FAILURES_TOTAL: &str = "tick_commit_failures_total";
/// Counter: ticks committed and published.
pub const TICKS_TOTAL: &str = "ticks_total";
/// Counter: public events published to the live stream.
pub const EVENTS_PUBLISHED_TOTAL: &str = "events_published_total";
/// Counter: replay frames folded (cache misses).
pub const REPLAY_FOLDS_TOTAL: &str = "replay_folds_total";
/// Counter: idle matches deleted or archived by the janitor.
pub const MATCHES_RETIRED_TOTAL: &str = "matches_retired_total";
