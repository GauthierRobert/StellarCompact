//! Integration tests against a real PostgreSQL.
//!
//! Run with `STELLAR_TEST_DATABASE_URL=postgres://… cargo test -p stellar-persistence`.
//! Without the variable (or `DATABASE_URL`) every test here skips and passes.

mod common;

use std::collections::BTreeSet;

use common::{TestDb, actions_for, events_for, state_at};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use stellar_engine::hash::sha256_hex;
use stellar_engine::state::{GameState, GameStatus};
use stellar_engine::testkit::samples;
use stellar_persistence::{
    Conflict, CorruptReason, Entity, Error, EventRecord, FactionConfigUpsert, GameRepository,
    Invalid, ListGames, MAX_EVENTS_PAGE, NewGame, SQLSTATE_APPEND_ONLY, SQLSTATE_TICK_ORDER,
    SnapshotKind, StateSnapshot, StoredEvent, TickCommit,
};
use uuid::Uuid;

macro_rules! test_db {
    () => {
        match TestDb::try_new().await {
            Some(db) => db,
            None => return,
        }
    };
}

fn sqlstate(result: Result<u64, sqlx::Error>) -> String {
    let error = result.expect_err("statement should have been rejected");
    error
        .as_database_error()
        .and_then(|db| db.code().map(|code| code.into_owned()))
        .unwrap_or_else(|| panic!("not a database error: {error}"))
}

// ---- migrations ---------------------------------------------------------------

#[tokio::test]
async fn migration_applies_cleanly_and_is_idempotent() {
    let t = test_db!();
    // try_new() already migrated once; again must be a no-op, also from another pool.
    t.db.migrate().await.expect("second migrate");
    let other = t.another_pool().await;
    other.migrate().await.expect("migrate from another pool");
    other.ping().await.expect("ping");
    // Session tuning from DatabaseConfig reaches the server.
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(other.pool())
        .await
        .unwrap();
    assert_eq!(timeout, "30s");
    let lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(other.pool())
        .await
        .unwrap();
    assert_eq!(lock_timeout, "10s");
    other.close().await;

    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(t.db.pool())
        .await
        .unwrap();
    // 0001 (the schema) and 0002 (Sovereign display names).
    assert_eq!(applied, 2);
    let name_columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'faction_config' \
           AND column_name LIKE 'display_name%' ORDER BY 1",
    )
    .fetch_all(t.db.pool())
    .await
    .unwrap();
    assert_eq!(name_columns, ["display_name", "display_name_key"]);

    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = current_schema() ORDER BY 1",
    )
    .fetch_all(t.db.pool())
    .await
    .unwrap();
    assert_eq!(
        tables,
        [
            "_sqlx_migrations",
            "event_log",
            "faction_config",
            "game",
            "game_snapshot",
            "tick_log"
        ]
    );
    // The two replay-critical documents are text-exact `json`, the rest `jsonb`.
    let types: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() AND data_type IN ('json', 'jsonb') ORDER BY 1, 2",
    )
    .fetch_all(t.db.pool())
    .await
    .unwrap();
    let json_cols: Vec<_> = types
        .iter()
        .filter(|(_, _, ty)| ty == "json")
        .map(|(table, column, _)| format!("{table}.{column}"))
        .collect();
    assert_eq!(json_cols, ["game_snapshot.state", "tick_log.actions"]);
    t.finish().await;
}

// ---- create / load --------------------------------------------------------------

#[tokio::test]
async fn create_then_load_round_trips_hash_exact() {
    let t = test_db!();
    let state = samples::game_state();
    let expected_hash = sha256_hex(&state);
    let game = t.create_game(&state).await;

    assert_eq!(game.seed, state.game_seed);
    assert_eq!(game.status, GameStatus::Running);
    assert_eq!(game.tick, 7);
    assert_eq!(game.first_tick, 7);
    assert_eq!(game.committed_ticks, 0);
    assert_eq!(game.next_tick(), 7);
    assert_eq!(game.balance_profile, "small-default");
    assert_eq!(game.version, 0);
    assert_eq!(game.params["factionCount"], 2);
    assert_eq!(t.games.get(game.id).await.unwrap(), game);

    for (loaded, kind) in [
        (
            t.games.load_latest(game.id).await.unwrap(),
            SnapshotKind::Latest,
        ),
        (
            t.games.load_initial(game.id).await.unwrap(),
            SnapshotKind::Initial,
        ),
    ] {
        assert_eq!(loaded.state, state);
        assert_eq!(loaded.tick, 7);
        assert_eq!(loaded.kind, kind);
        assert_eq!(loaded.state_hash, expected_hash);
        assert_eq!(sha256_hex(&loaded.state), expected_hash);
    }
    assert_eq!(t.count("game_snapshot").await, 2);
    assert!(
        t.games
            .load_keyframe_at_or_before(game.id, i64::MAX)
            .await
            .unwrap()
            .is_none()
    );
    t.finish().await;
}

#[tokio::test]
async fn awkward_floats_survive_storage_bit_for_bit() {
    let t = test_db!();
    // -0.0 is the value jsonb would silently turn into 0.0; the rest stress
    // shortest-round-trip formatting and the numeric range.
    let awkward = [
        -0.0,
        0.1 + 0.2,
        1.5e26,
        5e-324,
        f64::MAX,
        f64::MIN_POSITIVE,
        -1.0e-7,
        9_007_199_254_740_993.0,
        1.0 / 3.0,
    ];
    let mut state = samples::game_state();
    let template = state.factions.values().next().unwrap().clone();
    for (i, value) in awkward.iter().enumerate() {
        let mut faction = template.clone();
        faction.id = stellar_engine::state::FactionId::new(format!("faction-x{i}"));
        faction.reputation = *value;
        faction.stockpiles.energy = *value;
        state.put_faction(faction);
    }
    let game = t.create_game(&state).await;
    let loaded = t.games.load_latest(game.id).await.unwrap();
    for (i, value) in awkward.iter().enumerate() {
        let id = stellar_engine::state::FactionId::new(format!("faction-x{i}"));
        let got = loaded.state.factions[&id].reputation;
        assert_eq!(
            got.to_bits(),
            value.to_bits(),
            "{value:e} came back as {got:e}"
        );
    }
    assert_eq!(loaded.state_hash, sha256_hex(&state));

    // The action log is the replay input: it must be exact too.
    let next = state_at(&state, 7);
    let snapshot = StateSnapshot::encode(&next).unwrap();
    let actions = json!({ "faction-A": [{ "type": "PLACE_ORDER", "price": -0.0, "quantity": 0.1 + 0.2, "big": u64::MAX }] });
    t.games
        .commit_tick(TickCommit {
            game_id: game.id,
            tick: 7,
            state: &snapshot,
            status: GameStatus::Running,
            expected_version: None,
            actions: &actions,
            messages: &json!([]),
            events: &[],
        })
        .await
        .unwrap();
    let log = t
        .games
        .tick_log_range(game.id, 0, i64::MAX, 10)
        .await
        .unwrap();
    assert_eq!(log.len(), 1);
    let stored = &log[0].actions["faction-A"][0];
    assert_eq!(
        stored["price"].as_f64().unwrap().to_bits(),
        (-0.0f64).to_bits()
    );
    assert_eq!(
        stored["quantity"].as_f64().unwrap().to_bits(),
        (0.1f64 + 0.2).to_bits()
    );
    assert_eq!(stored["big"].as_u64(), Some(u64::MAX));
    t.finish().await;
}

#[tokio::test]
async fn create_is_retry_safe_and_unknown_games_are_not_found() {
    let t = test_db!();
    let state = samples::game_state();
    let initial = StateSnapshot::encode(&state).unwrap();
    let id = Uuid::new_v4();
    let new = NewGame {
        id,
        initial: &initial,
        params: &json!({}),
    };
    t.games.create(new).await.unwrap();
    let again = t.games.create(new).await.unwrap_err();
    assert!(
        matches!(again, Error::Conflict(Conflict::GameExists(g)) if g == id),
        "{again}"
    );
    assert_eq!(t.count("game").await, 1);
    assert_eq!(t.count("game_snapshot").await, 2);

    let missing = Uuid::new_v4();
    let not_found = |e: Error| matches!(e, Error::NotFound(Entity::Game(g)) if g == missing);
    assert!(not_found(t.games.get(missing).await.unwrap_err()));
    assert!(not_found(t.games.load_latest(missing).await.unwrap_err()));
    assert!(not_found(t.games.load_initial(missing).await.unwrap_err()));
    assert!(not_found(
        t.games.replay_manifest(missing).await.unwrap_err()
    ));
    assert!(not_found(t.games.delete(missing).await.unwrap_err()));
    assert!(not_found(
        t.games
            .update_status(missing, GameStatus::Paused, 0)
            .await
            .unwrap_err()
    ));
    assert!(not_found(
        t.commit(&t.games, missing, &state, 7, 1).await.unwrap_err()
    ));
    t.finish().await;
}

// ---- tick commit ----------------------------------------------------------------

#[tokio::test]
async fn commit_advances_state_logs_and_keyframes() {
    let t = test_db!();
    let games = t.games.clone().with_keyframe_interval(5);
    let (game, base) = t.running_game().await;
    let initial_hash = sha256_hex(&base);

    // Ticks 7..=16; keyframes are due at 10 and 15.
    let mut version = game.version;
    for tick in 7..=16 {
        let outcome = t
            .commit(&games, game.id, &base, tick, (tick % 3) as usize)
            .await
            .unwrap();
        version += 1;
        assert_eq!(outcome.tick, tick);
        assert_eq!(outcome.version, version);
        assert_eq!(outcome.status, GameStatus::Running);
        assert_eq!(outcome.events_inserted, (tick % 3) as u64);
        assert_eq!(
            outcome.keyframe_written,
            tick == 10 || tick == 15,
            "tick {tick}"
        );
        assert!(outcome.state_bytes > 0);
    }

    let summary = games.get(game.id).await.unwrap();
    assert_eq!(summary.tick, 16);
    assert_eq!(summary.committed_ticks, 10);
    assert_eq!(summary.next_tick(), 17);
    assert_eq!(summary.version, 10);
    assert!(summary.updated_at >= summary.created_at);

    // LATEST is the last committed state; INITIAL never moved.
    let latest = games.load_latest(game.id).await.unwrap();
    assert_eq!(latest.state, state_at(&base, 16));
    assert_eq!(latest.tick, 16);
    let initial = games.load_initial(game.id).await.unwrap();
    assert_eq!(initial.state, base);
    assert_eq!(initial.state_hash, initial_hash);

    // Keyframe seek.
    let at = |tick| games.load_keyframe_at_or_before(game.id, tick);
    assert!(at(9).await.unwrap().is_none());
    assert_eq!(at(10).await.unwrap().unwrap().tick, 10);
    assert_eq!(at(14).await.unwrap().unwrap().state, state_at(&base, 10));
    let kf = at(i64::MAX).await.unwrap().unwrap();
    assert_eq!((kf.tick, kf.kind), (15, SnapshotKind::Keyframe));

    // Replay base: INITIAL (pre-resolution, replay from its own tick) before the
    // first keyframe, else the keyframe (post-resolution, replay from the next).
    let early = games.load_replay_base(game.id, 9).await.unwrap();
    assert_eq!(
        (early.snapshot.kind, early.replay_from_tick),
        (SnapshotKind::Initial, 7)
    );
    let mid = games.load_replay_base(game.id, 13).await.unwrap();
    assert_eq!(
        (mid.snapshot.kind, mid.snapshot.tick, mid.replay_from_tick),
        (SnapshotKind::Keyframe, 10, 11)
    );
    let exact = games.load_replay_base(game.id, 15).await.unwrap();
    assert_eq!((exact.snapshot.tick, exact.replay_from_tick), (15, 16));

    // The tick log: consecutive, with the hash witness of each resolved state.
    let log = games.tick_log_range(game.id, 0, i64::MAX, 0).await.unwrap();
    assert_eq!(
        log.iter().map(|e| e.tick).collect::<Vec<_>>(),
        (7..=16).collect::<Vec<_>>()
    );
    for entry in &log {
        assert_eq!(entry.state_hash, sha256_hex(&state_at(&base, entry.tick)));
        assert_eq!(entry.actions, actions_for(entry.tick));
        assert_eq!(entry.messages[0]["text"], format!("tick {}", entry.tick));
        assert_eq!(i64::from(entry.event_count), entry.tick % 3);
    }
    let window = games.tick_log_range(game.id, 9, 12, 2).await.unwrap();
    assert_eq!(window.iter().map(|e| e.tick).collect::<Vec<_>>(), [9, 10]);

    let manifest = games.replay_manifest(game.id).await.unwrap();
    assert_eq!(
        (
            manifest.game_seed,
            manifest.first_tick,
            manifest.last_tick,
            manifest.tick_count
        ),
        (base.game_seed, 7, 16, 10)
    );
    assert_eq!(manifest.balance_profile, "small-default");

    let tick8 = games.events_for_tick(game.id, 8).await.unwrap();
    assert_eq!(tick8.iter().map(|e| e.seq).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(tick8[1].event_type, "TREATY_SIGNED");
    assert_eq!(tick8[1].payload["tick"], 8);

    assert_eq!(t.count("tick_log").await, 10);
    assert_eq!(t.count("game_snapshot").await, 4); // INITIAL, LATEST, 2 KEYFRAMEs
    t.finish().await;
}

#[tokio::test]
async fn keyframes_can_be_disabled_and_a_concluding_tick_ends_the_match() {
    let t = test_db!();
    let games = t.games.clone().with_keyframe_interval(0);
    assert_eq!(games.keyframe_interval(), 0);
    let (game, base) = t.running_game().await;
    for tick in 7..=10 {
        assert!(
            !t.commit(&games, game.id, &base, tick, 0)
                .await
                .unwrap()
                .keyframe_written
        );
    }
    // The resolver concluded the match on tick 11.
    let last = state_at(&base, 11).with_status(GameStatus::Concluded);
    let snapshot = StateSnapshot::encode(&last).unwrap();
    let commit = TickCommit {
        game_id: game.id,
        tick: 11,
        state: &snapshot,
        status: GameStatus::Concluded,
        expected_version: Some(4),
        actions: &json!({}),
        messages: &json!([]),
        events: &events_for(11, 1),
    };
    let outcome = games.commit_tick(commit).await.unwrap();
    assert_eq!(outcome.status, GameStatus::Concluded);
    assert_eq!(
        games.get(game.id).await.unwrap().status,
        GameStatus::Concluded
    );
    assert_eq!(
        games.load_latest(game.id).await.unwrap().state.status,
        GameStatus::Concluded
    );

    // No further ticks, and the game left the resume scan.
    let after = t.commit(&games, game.id, &base, 12, 0).await.unwrap_err();
    assert!(
        matches!(
            after,
            Error::Conflict(Conflict::NotRunning {
                status: GameStatus::Concluded,
                ..
            })
        ),
        "{after}"
    );
    assert!(games.list_resumable(None, 0).await.unwrap().is_empty());
    assert_eq!(t.count("game_snapshot").await, 2);
    t.finish().await;
}

#[tokio::test]
async fn failure_mid_commit_persists_nothing() {
    let t = test_db!();
    let games = t.games.clone().with_keyframe_interval(1);
    let (game, base) = t.running_game().await;
    t.commit(&games, game.id, &base, 7, 2).await.unwrap();
    let before = games.get(game.id).await.unwrap();
    let latest_before = games.load_latest(game.id).await.unwrap();

    // Inject a failure into the LAST statement of the commit (advancing the game
    // row): by then the tick-log row, the events, the LATEST update and the
    // keyframe have all been written inside the transaction.
    t.sql(
        "CREATE FUNCTION test_inject_failure() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected mid-commit failure'; END $$; \
         CREATE TRIGGER test_inject BEFORE UPDATE ON game \
         FOR EACH ROW EXECUTE FUNCTION test_inject_failure();",
    )
    .await
    .unwrap();

    let failed = t.commit(&games, game.id, &base, 8, 5).await.unwrap_err();
    assert!(matches!(failed, Error::Database(_)), "{failed}");
    assert!(
        failed.to_string().contains("injected mid-commit failure"),
        "{failed}"
    );
    assert!(!failed.is_transient());

    assert_eq!(t.count("tick_log").await, 1);
    assert_eq!(t.count("event_log").await, 2);
    assert_eq!(
        t.count("game_snapshot").await,
        2,
        "no keyframe for tick 8 may survive"
    );
    assert_eq!(games.get(game.id).await.unwrap(), before);
    assert_eq!(games.load_latest(game.id).await.unwrap(), latest_before);
    assert!(games.events_for_tick(game.id, 8).await.unwrap().is_empty());

    // With the fault gone the very same commit goes through: a retry is safe.
    t.sql("DROP TRIGGER test_inject ON game").await.unwrap();
    let outcome = t.commit(&games, game.id, &base, 8, 5).await.unwrap();
    assert_eq!(
        (
            outcome.tick,
            outcome.events_inserted,
            outcome.keyframe_written
        ),
        (8, 5, true)
    );
    assert_eq!(t.count("tick_log").await, 2);
    assert_eq!(t.count("event_log").await, 7);
    t.finish().await;
}

#[tokio::test]
async fn duplicate_and_gap_ticks_are_rejected_without_side_effects() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    for tick in 7..=9 {
        t.commit(&t.games, game.id, &base, tick, 1).await.unwrap();
    }
    let before = t.games.get(game.id).await.unwrap();
    let latest_before = t.games.load_latest(game.id).await.unwrap();

    // Re-committing the last tick (a retry after a lost acknowledgement).
    let dup = t.commit(&t.games, game.id, &base, 9, 3).await.unwrap_err();
    assert!(
        matches!(
            dup,
            Error::Conflict(Conflict::TickAlreadyCommitted {
                tick: 9,
                expected: 10,
                ..
            })
        ),
        "{dup}"
    );
    // An older tick.
    let old = t.commit(&t.games, game.id, &base, 7, 0).await.unwrap_err();
    assert!(
        matches!(
            old,
            Error::Conflict(Conflict::TickAlreadyCommitted { tick: 7, .. })
        ),
        "{old}"
    );
    // Skipping ahead.
    let gap = t.commit(&t.games, game.id, &base, 11, 1).await.unwrap_err();
    assert!(
        matches!(
            gap,
            Error::Conflict(Conflict::TickGap {
                tick: 11,
                expected: 10,
                ..
            })
        ),
        "{gap}"
    );
    assert!(!dup.is_transient() && !gap.is_transient());

    assert_eq!(t.games.get(game.id).await.unwrap(), before);
    assert_eq!(t.games.load_latest(game.id).await.unwrap(), latest_before);
    assert_eq!(t.count("tick_log").await, 3);
    assert_eq!(t.count("event_log").await, 3);

    // The first tick of a game must be its initial tick, not 0 and not later.
    let (fresh, base) = t.running_game().await;
    let gap = t.commit(&t.games, fresh.id, &base, 8, 0).await.unwrap_err();
    assert!(
        matches!(gap, Error::Conflict(Conflict::TickGap { expected: 7, .. })),
        "{gap}"
    );
    let early = t.commit(&t.games, fresh.id, &base, 0, 0).await.unwrap_err();
    assert!(
        matches!(
            early,
            Error::Conflict(Conflict::TickAlreadyCommitted { expected: 7, .. })
        ),
        "{early}"
    );
    t.commit(&t.games, fresh.id, &base, 7, 0).await.unwrap();
    t.finish().await;
}

#[tokio::test]
async fn malformed_commits_are_rejected_before_touching_the_database() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    let snapshot = StateSnapshot::encode(&state_at(&base, 7)).unwrap();
    let event = |seq: i32, ty: &str| EventRecord::new(seq, ty, &json!({ "n": seq })).unwrap();
    let commit = |tick, events: Vec<EventRecord>| {
        let games = t.games.clone();
        let snapshot = snapshot.clone();
        async move {
            games
                .commit_tick(TickCommit {
                    game_id: game.id,
                    tick,
                    state: &snapshot,
                    status: GameStatus::Running,
                    expected_version: None,
                    actions: &json!([]),
                    messages: &json!([]),
                    events: &events,
                })
                .await
        }
    };

    let e = commit(8, vec![]).await.unwrap_err();
    assert!(
        matches!(
            e,
            Error::Invalid(Invalid::StateTickMismatch {
                commit_tick: 8,
                state_tick: 7
            })
        ),
        "{e}"
    );
    let e = commit(7, vec![event(0, "A"), event(0, "B")])
        .await
        .unwrap_err();
    assert!(
        matches!(e, Error::Invalid(Invalid::EventSeq { index: 1, seq: 0 })),
        "{e}"
    );
    let e = commit(7, vec![event(2, "A"), event(1, "B")])
        .await
        .unwrap_err();
    assert!(
        matches!(e, Error::Invalid(Invalid::EventSeq { index: 1, seq: 1 })),
        "{e}"
    );
    let e = commit(7, vec![event(-1, "A")]).await.unwrap_err();
    assert!(
        matches!(e, Error::Invalid(Invalid::EventSeq { index: 0, seq: -1 })),
        "{e}"
    );
    let e = commit(7, vec![event(0, "  ")]).await.unwrap_err();
    assert!(
        matches!(e, Error::Invalid(Invalid::Blank("event type"))),
        "{e}"
    );
    let too_many = events_for(7, stellar_persistence::MAX_EVENTS_PER_TICK + 1);
    let e = commit(7, too_many).await.unwrap_err();
    assert!(
        matches!(e, Error::Invalid(Invalid::TooManyEvents { .. })),
        "{e}"
    );

    assert_eq!(t.count("tick_log").await, 0);
    assert_eq!(t.games.get(game.id).await.unwrap(), game);
    // Sparse but increasing seqs are fine, as is a tick at the event maximum.
    commit(7, vec![event(3, "A"), event(9, "B")]).await.unwrap();
    assert_eq!(
        t.games
            .events_for_tick(game.id, 7)
            .await
            .unwrap()
            .iter()
            .map(|e| e.seq)
            .collect::<Vec<_>>(),
        [3, 9]
    );
    t.finish().await;
}

// ---- append-only guards -----------------------------------------------------------

#[tokio::test]
async fn logs_are_append_only_at_the_database_boundary() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    for tick in 7..=8 {
        t.commit(&t.games, game.id, &base, tick, 2).await.unwrap();
    }
    let id = game.id;
    let hash = "a".repeat(64);

    for statement in [
        "UPDATE tick_log SET state_hash = repeat('b', 64)".to_owned(),
        "UPDATE tick_log SET actions = '[]'".to_owned(),
        "DELETE FROM tick_log".to_owned(),
        format!("DELETE FROM tick_log WHERE game_id = '{id}' AND tick = 8"),
        "TRUNCATE tick_log CASCADE".to_owned(),
        "UPDATE event_log SET payload = '{}'".to_owned(),
        "UPDATE event_log SET tick = tick + 1".to_owned(),
        "DELETE FROM event_log".to_owned(),
        "TRUNCATE event_log".to_owned(),
        "UPDATE game_snapshot SET state_hash = repeat('b', 64) WHERE kind = 'INITIAL'".to_owned(),
        "DELETE FROM game_snapshot WHERE kind = 'INITIAL'".to_owned(),
        // A LATEST row may not be relabelled into (or out of) another kind.
        "UPDATE game_snapshot SET kind = 'KEYFRAME' WHERE kind = 'LATEST'".to_owned(),
    ] {
        assert_eq!(
            sqlstate(t.sql(&statement).await),
            SQLSTATE_APPEND_ONLY,
            "{statement}"
        );
    }

    // Raw inserts cannot rewrite or skip history either.
    let insert = |tick: i64| {
        format!(
            "INSERT INTO tick_log (game_id, tick, actions, state_hash) \
             VALUES ('{id}', {tick}, '[]', '{hash}')"
        )
    };
    assert_eq!(sqlstate(t.sql(&insert(11)).await), SQLSTATE_TICK_ORDER);
    assert_eq!(sqlstate(t.sql(&insert(8)).await), SQLSTATE_TICK_ORDER);
    assert_eq!(sqlstate(t.sql(&insert(3)).await), SQLSTATE_TICK_ORDER);
    // An event cannot be logged for a tick that was never committed.
    let orphan = format!(
        "INSERT INTO event_log (game_id, tick, seq, event_type) VALUES ('{id}', 42, 0, 'X')"
    );
    assert_eq!(sqlstate(t.sql(&orphan).await), "23503");
    // Constraint checks: lifecycle vocabulary, hash shape, snapshot kinds.
    assert_eq!(
        sqlstate(t.sql("UPDATE game SET status = 'BOGUS'").await),
        "23514"
    );
    assert_eq!(
        sqlstate(t.sql("UPDATE game SET tick = tick + 5").await),
        "23514"
    );
    assert_eq!(
        sqlstate(
            t.sql("UPDATE game_snapshot SET state_hash = 'nope' WHERE kind = 'LATEST'")
                .await
        ),
        "23514"
    );
    // A second LATEST for the same game is impossible.
    let second_latest = format!(
        "INSERT INTO game_snapshot (game_id, kind, tick, state, state_hash) \
         VALUES ('{id}', 'LATEST', 99, '{{}}', '{hash}')"
    );
    assert_eq!(sqlstate(t.sql(&second_latest).await), "23505");

    // Nothing above changed anything.
    assert_eq!(t.count("tick_log").await, 2);
    assert_eq!(t.count("event_log").await, 4);
    assert_eq!(
        t.games.load_latest(id).await.unwrap().state,
        state_at(&base, 8)
    );
    assert_eq!(t.games.load_initial(id).await.unwrap().state, base);

    // Deleting the match is the one sanctioned way history disappears, and it
    // takes everything with it — but only that match's rows.
    let (other, other_base) = t.running_game().await;
    t.commit(&t.games, other.id, &other_base, 7, 3)
        .await
        .unwrap();
    t.seats
        .upsert(FactionConfigUpsert {
            game_id: id,
            seat_id: "faction-1",
            persona: "p",
            goals: &json!([]),
            hard_constraints: &json!([]),
            model_tier: "SMALL",
            seat_type: "LLM",
        })
        .await
        .unwrap();
    t.games.delete(id).await.unwrap();
    assert_eq!(t.count("game").await, 1);
    assert_eq!(t.count("tick_log").await, 1);
    assert_eq!(t.count("event_log").await, 3);
    assert_eq!(t.count("game_snapshot").await, 2);
    assert_eq!(t.count("faction_config").await, 0);
    assert!(matches!(
        t.games.delete(id).await.unwrap_err(),
        Error::NotFound(_)
    ));
    t.finish().await;
}

// ---- events paging ----------------------------------------------------------------

/// Follows `next_from_tick` from `from` until `-1`, checking the page invariants.
async fn drain_events(
    games: &GameRepository,
    game_id: Uuid,
    from: i64,
    limit: u32,
) -> (Vec<StoredEvent>, usize) {
    let mut all = Vec::new();
    let mut pages = 0;
    let mut cursor = from;
    loop {
        let page = games.events_page(game_id, cursor, limit).await.unwrap();
        pages += 1;
        assert!(pages < 10_000, "paging does not terminate");
        for event in &page.events {
            assert!(event.tick >= cursor, "event before the cursor");
        }
        if page.next_from_tick == -1 {
            all.extend(page.events);
            return (all, pages);
        }
        // The cursor always moves forward and never lands inside a returned tick.
        let last = page.events.last().expect("a non-final page is never empty");
        assert!(page.next_from_tick > cursor, "cursor did not advance");
        assert!(
            page.next_from_tick > last.tick,
            "a tick was split across pages"
        );
        cursor = page.next_from_tick;
        all.extend(page.events);
    }
}

#[tokio::test]
async fn events_paging_honours_the_tick_cursor_contract() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    let id = game.id;

    // An empty log, and an unknown game, are a final empty page.
    for game_id in [id, Uuid::new_v4()] {
        let page = t.games.events_page(game_id, 0, 10).await.unwrap();
        assert!(page.events.is_empty());
        assert_eq!(page.next_from_tick, -1);
    }

    // Events per tick, ticks 7..=16:  3 0 2 5 0 0 1 4 12 2  (29 in total).
    let per_tick = [3usize, 0, 2, 5, 0, 0, 1, 4, 12, 2];
    for (i, count) in per_tick.iter().enumerate() {
        t.commit(&t.games, id, &base, 7 + i as i64, *count)
            .await
            .unwrap();
    }
    let total: usize = per_tick.iter().sum();
    let expected: Vec<(i64, i32)> = per_tick
        .iter()
        .enumerate()
        .flat_map(|(i, n)| (0..*n).map(move |seq| (7 + i as i64, seq as i32)))
        .collect();
    let keys = |events: &[StoredEvent]| events.iter().map(|e| (e.tick, e.seq)).collect::<Vec<_>>();

    // Whatever the limit, following the cursor yields every event exactly once,
    // in (tick, seq) order — including limits smaller than the biggest tick.
    for limit in [1, 2, 3, 4, 5, 7, 11, 12, 13, 28, 29, 30, 1000] {
        let (all, _) = drain_events(&t.games, id, 0, limit).await;
        assert_eq!(keys(&all), expected, "limit {limit}");
    }

    // limit == total: one page, and it knows it is the last.
    let page = t.games.events_page(id, 0, total as u32).await.unwrap();
    assert_eq!((page.events.len(), page.next_from_tick), (total, -1));

    // limit 4 from the start: tick 7 (3 events) fits, tick 9's 2 events would be
    // cut after 1 -> tick 9 is left whole for the next page.
    let page = t.games.events_page(id, 0, 4).await.unwrap();
    assert_eq!(keys(&page.events), [(7, 0), (7, 1), (7, 2)]);
    assert_eq!(page.next_from_tick, 9);

    // limit 3: the page ends exactly on a tick boundary -> the tick after it,
    // even though that tick (8) happens to be empty.
    let page = t.games.events_page(id, 0, 3).await.unwrap();
    assert_eq!(page.events.len(), 3);
    assert_eq!(page.next_from_tick, 8);
    let page = t.games.events_page(id, 8, 3).await.unwrap();
    assert_eq!(keys(&page.events), [(9, 0), (9, 1)]);
    assert_eq!(page.next_from_tick, 10);

    // A first tick bigger than the limit is returned whole (the only way a
    // tick-granular cursor can pass it); here more events follow.
    let page = t.games.events_page(id, 15, 5).await.unwrap();
    assert_eq!(page.events.len(), 12);
    assert!(page.events.iter().all(|e| e.tick == 15));
    assert_eq!(page.next_from_tick, 16);
    // ... and when it is also the last tick with events, the log ends.
    let page = t.games.events_page(id, 10, 2).await.unwrap();
    assert_eq!(page.events.len(), 5);
    assert_eq!(page.next_from_tick, 11);
    let page = t.games.events_page(id, 16, 1).await.unwrap();
    assert_eq!(keys(&page.events), [(16, 0), (16, 1)]);
    assert_eq!(page.next_from_tick, -1);

    // fromTick is inclusive; starting mid-log or past the end.
    let page = t.games.events_page(id, 14, 100).await.unwrap();
    assert_eq!(page.events.first().map(|e| (e.tick, e.seq)), Some((14, 0)));
    assert_eq!(page.events.len(), 4 + 12 + 2);
    let page = t.games.events_page(id, 17, 100).await.unwrap();
    assert!(page.events.is_empty());
    assert_eq!(page.next_from_tick, -1);
    // A negative cursor means "from the start"; limit 0 and oversized limits clamp.
    assert_eq!(
        t.games.events_page(id, -5, 0).await.unwrap().events.len(),
        total
    );
    assert_eq!(
        t.games
            .events_page(id, i64::MIN, u32::MAX)
            .await
            .unwrap()
            .events
            .len(),
        total
    );
    assert_eq!(MAX_EVENTS_PAGE, 1000);

    // Ticks committed after a reader reached the end show up from its cursor on.
    t.commit(&t.games, id, &base, 17, 2).await.unwrap();
    let page = t.games.events_page(id, 17, 100).await.unwrap();
    assert_eq!(keys(&page.events), [(17, 0), (17, 1)]);

    // Events of one game never leak into another game's pages.
    let (other, other_base) = t.running_game().await;
    t.commit(&t.games, other.id, &other_base, 7, 1)
        .await
        .unwrap();
    assert_eq!(drain_events(&t.games, id, 0, 6).await.0.len(), total + 2);
    assert_eq!(drain_events(&t.games, other.id, 0, 6).await.0.len(), 1);
    t.finish().await;
}

#[tokio::test]
async fn events_paging_clamps_to_the_rest_maximum() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    // 3 ticks x 600 events: a page may hold at most 1000, so only whole ticks fit.
    for tick in 7..=9 {
        t.commit(&t.games, game.id, &base, tick, 600).await.unwrap();
    }
    let page = t.games.events_page(game.id, 0, 5000).await.unwrap();
    assert_eq!(page.events.len(), 600);
    assert_eq!(page.next_from_tick, 8);
    let (all, pages) = drain_events(&t.games, game.id, 0, 5000).await;
    assert_eq!((all.len(), pages), (1800, 3));
    t.finish().await;
}

// ---- tick log streaming -----------------------------------------------------------

#[tokio::test]
async fn tick_log_stream_pages_through_a_long_match_in_order() {
    let t = test_db!();
    // A small state keeps 150 commits quick.
    let base = GameState::new(42, 0, GameStatus::Running, "small-default", 1);
    let game = t.create_game(&base).await;
    for tick in 0..150 {
        t.commit(&t.games, game.id, &base, tick, 0).await.unwrap();
    }
    let ticks: Vec<i64> = t
        .games
        .tick_log_stream(game.id, 0, i64::MAX)
        .map_ok(|entry| entry.tick)
        .try_collect()
        .await
        .unwrap();
    assert_eq!(ticks, (0..150).collect::<Vec<_>>());

    let window: Vec<i64> = t
        .games
        .tick_log_stream(game.id, 60, 131)
        .map_ok(|entry| entry.tick)
        .try_collect()
        .await
        .unwrap();
    assert_eq!(window, (60..=131).collect::<Vec<_>>());
    // Exactly one internal page (64 rows), an empty range, an unknown game.
    let count = |from, to| {
        let stream = t.games.tick_log_stream(game.id, from, to);
        async move { stream.try_collect::<Vec<_>>().await.unwrap().len() }
    };
    assert_eq!(count(0, 63).await, 64);
    assert_eq!(count(200, 300).await, 0);
    assert_eq!(count(10, 5).await, 0);
    let none: Vec<_> = t
        .games
        .tick_log_stream(Uuid::new_v4(), 0, 10)
        .try_collect()
        .await
        .unwrap();
    assert!(none.is_empty());
    // The page-size clamp of the range read.
    assert_eq!(
        t.games
            .tick_log_range(game.id, 0, i64::MAX, 100_000)
            .await
            .unwrap()
            .len(),
        150
    );
    assert_eq!(
        t.games
            .tick_log_range(game.id, 0, i64::MAX, 0)
            .await
            .unwrap()
            .len(),
        150.min(stellar_persistence::MAX_TICK_LOG_PAGE as usize)
    );
    t.finish().await;
}

// ---- lifecycle, optimistic locking, resume ------------------------------------------

#[tokio::test]
async fn status_changes_are_optimistic_and_follow_the_lifecycle() {
    let t = test_db!();
    let created = t
        .create_game(&samples::game_state().with_status(GameStatus::Created))
        .await;
    assert_eq!((created.status, created.version), (GameStatus::Created, 0));
    let id = created.id;

    // Two actors read version 0; the first write wins, the second is refused.
    let lobby = t
        .games
        .update_status(id, GameStatus::Lobby, 0)
        .await
        .unwrap();
    assert_eq!((lobby.status, lobby.version), (GameStatus::Lobby, 1));
    assert!(lobby.updated_at >= created.updated_at);
    let stale = t
        .games
        .update_status(id, GameStatus::Running, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(
            stale,
            Error::Conflict(Conflict::VersionMismatch {
                expected: 0,
                actual: 1,
                ..
            })
        ),
        "{stale}"
    );
    assert_eq!(t.games.get(id).await.unwrap(), lobby);

    // The engine's lifecycle state machine is enforced.
    let illegal = t
        .games
        .update_status(id, GameStatus::Paused, 1)
        .await
        .unwrap_err();
    assert!(
        matches!(
            illegal,
            Error::Conflict(Conflict::IllegalTransition {
                from: GameStatus::Lobby,
                to: GameStatus::Paused,
                ..
            })
        ),
        "{illegal}"
    );
    let noop = t
        .games
        .update_status(id, GameStatus::Lobby, 1)
        .await
        .unwrap_err();
    assert!(
        matches!(noop, Error::Conflict(Conflict::IllegalTransition { .. })),
        "{noop}"
    );

    // Ticks are only accepted while RUNNING.
    let base = samples::game_state();
    let early = t.commit(&t.games, id, &base, 7, 0).await.unwrap_err();
    assert!(
        matches!(
            early,
            Error::Conflict(Conflict::NotRunning {
                status: GameStatus::Lobby,
                ..
            })
        ),
        "{early}"
    );

    let running = t
        .games
        .update_status(id, GameStatus::Running, 1)
        .await
        .unwrap();
    let outcome = t.commit(&t.games, id, &base, 7, 0).await.unwrap();
    assert_eq!(outcome.version, running.version + 1);

    // A commit fenced on a stale version (another instance drove the match on).
    let snapshot = StateSnapshot::encode(&state_at(&base, 8)).unwrap();
    let fenced = |expected_version| {
        let games = t.games.clone();
        let snapshot = snapshot.clone();
        async move {
            games
                .commit_tick(TickCommit {
                    game_id: id,
                    tick: 8,
                    state: &snapshot,
                    status: GameStatus::Running,
                    expected_version,
                    actions: &json!({}),
                    messages: &json!([]),
                    events: &[],
                })
                .await
        }
    };
    let stale = fenced(Some(running.version)).await.unwrap_err();
    assert!(
        matches!(
            stale,
            Error::Conflict(Conflict::VersionMismatch {
                expected: 2,
                actual: 3,
                ..
            })
        ),
        "{stale}"
    );
    assert_eq!(t.count("tick_log").await, 1);
    assert_eq!(fenced(Some(3)).await.unwrap().version, 4);

    // A commit may not smuggle in an illegal status.
    let snapshot9 = StateSnapshot::encode(&state_at(&base, 9)).unwrap();
    let illegal = t
        .games
        .commit_tick(TickCommit {
            game_id: id,
            tick: 9,
            state: &snapshot9,
            status: GameStatus::Archived,
            expected_version: None,
            actions: &json!({}),
            messages: &json!([]),
            events: &[],
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            illegal,
            Error::Conflict(Conflict::IllegalTransition {
                to: GameStatus::Archived,
                ..
            })
        ),
        "{illegal}"
    );

    // Pause -> no ticks -> resume -> conclude -> archive.
    let paused = t
        .games
        .update_status(id, GameStatus::Paused, 4)
        .await
        .unwrap();
    let while_paused = t.commit(&t.games, id, &base, 9, 0).await.unwrap_err();
    assert!(matches!(
        while_paused,
        Error::Conflict(Conflict::NotRunning {
            status: GameStatus::Paused,
            ..
        })
    ));
    // Pausing touched only the game row: the resume point is still tick 8.
    let latest = t.games.load_latest(id).await.unwrap();
    assert_eq!((latest.tick, latest.state.status), (8, GameStatus::Running));
    let resumed = t
        .games
        .update_status(id, GameStatus::Running, paused.version)
        .await
        .unwrap();
    t.commit(&t.games, id, &base, 9, 0).await.unwrap();
    let concluded = t
        .games
        .update_status(id, GameStatus::Concluded, resumed.version + 1)
        .await
        .unwrap();
    let archived = t
        .games
        .update_status(id, GameStatus::Archived, concluded.version)
        .await
        .unwrap();
    assert_eq!(archived.status, GameStatus::Archived);
    assert_eq!(archived.tick, 9);
    t.finish().await;
}

#[tokio::test]
async fn concurrent_status_writers_have_exactly_one_winner() {
    let t = test_db!();
    let (game, _) = t.running_game().await;
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let games = t.games.clone();
        tasks.push(tokio::spawn(async move {
            games.update_status(game.id, GameStatus::Paused, 0).await
        }));
    }
    let mut won = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(summary) => {
                won += 1;
                assert_eq!((summary.status, summary.version), (GameStatus::Paused, 1));
            }
            Err(Error::Conflict(Conflict::VersionMismatch {
                expected: 0,
                actual: 1,
                ..
            })) => {}
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
    assert_eq!(won, 1);
    t.finish().await;
}

#[tokio::test]
async fn resume_scan_finds_running_and_paused_games_only() {
    let t = test_db!();
    let base = samples::game_state();
    let mut expected = BTreeSet::new();
    for status in GameStatus::ALL {
        for _ in 0..3 {
            let game = t.create_game(&base.clone().with_status(*status)).await;
            if matches!(status, GameStatus::Running | GameStatus::Paused) {
                expected.insert(game.id);
            }
        }
    }
    let all = t.games.list_resumable(None, 0).await.unwrap();
    assert_eq!(all.iter().map(|g| g.id).collect::<BTreeSet<_>>(), expected);
    assert!(all.windows(2).all(|w| w[0].id < w[1].id), "ordered by id");

    // Paged, two at a time.
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = t.games.list_resumable(after, 2).await.unwrap();
        after = page.last().map(|g| g.id);
        let short = page.len() < 2;
        seen.extend(page.into_iter().map(|g| g.id));
        if short {
            break;
        }
    }
    assert_eq!(seen, expected.iter().copied().collect::<Vec<_>>());

    // A crash is survivable: a fresh pool resumes each match from its last commit.
    let running = all
        .iter()
        .find(|g| g.status == GameStatus::Running)
        .unwrap();
    for tick in 7..=9 {
        t.commit(&t.games, running.id, &base, tick, 1)
            .await
            .unwrap();
    }
    let rebooted = t.another_pool().await;
    let games = GameRepository::new(&rebooted);
    let resumable = games.list_resumable(None, 0).await.unwrap();
    assert_eq!(resumable.len(), 6);
    let summary = resumable.iter().find(|g| g.id == running.id).unwrap();
    assert_eq!((summary.tick, summary.next_tick()), (9, 10));
    let resume_point = games.load_latest(running.id).await.unwrap();
    assert_eq!(resume_point.state, state_at(&base, 9));
    // ...and carries on from the next tick.
    t.commit(&games, running.id, &base, 10, 0).await.unwrap();
    rebooted.close().await;

    // Leaving RUNNING/PAUSED removes a game from the scan.
    t.games
        .update_status(running.id, GameStatus::Concluded, 4)
        .await
        .unwrap();
    assert_eq!(t.games.list_resumable(None, 0).await.unwrap().len(), 5);
    t.finish().await;
}

#[tokio::test]
async fn game_listing_is_keyset_paged_newest_first() {
    let t = test_db!();
    let base = samples::game_state();
    let mut ids = Vec::new();
    for i in 0..7 {
        let status = if i % 2 == 0 {
            GameStatus::Running
        } else {
            GameStatus::Created
        };
        ids.push(t.create_game(&base.clone().with_status(status)).await.id);
    }
    let mut seen = Vec::new();
    let mut after = None;
    let mut pages = 0;
    loop {
        let page = t
            .games
            .list(ListGames {
                status: None,
                limit: 3,
                after,
            })
            .await
            .unwrap();
        pages += 1;
        assert!(page.games.len() <= 3);
        seen.extend(page.games.iter().map(|g| (g.created_at, g.id)));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen.len(), 7);
    assert!(
        seen.windows(2).all(|w| w[0] > w[1]),
        "strictly newest first"
    );
    assert_eq!(
        seen.iter().map(|s| s.1).collect::<BTreeSet<_>>(),
        ids.iter().copied().collect()
    );

    let running = t
        .games
        .list(ListGames {
            status: Some(GameStatus::Running),
            ..ListGames::default()
        })
        .await
        .unwrap();
    assert_eq!(running.games.len(), 4);
    assert!(running.next.is_none());
    assert!(
        running
            .games
            .iter()
            .all(|g| g.status == GameStatus::Running)
    );
    let none = t
        .games
        .list(ListGames {
            status: Some(GameStatus::Archived),
            ..ListGames::default()
        })
        .await
        .unwrap();
    assert!(none.games.is_empty() && none.next.is_none());
    t.finish().await;
}

// ---- concurrency ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_commits_to_different_games_do_not_interfere() {
    let t = test_db!();
    let base = samples::game_state();
    const GAMES: usize = 12;
    const TICKS: i64 = 15;
    let mut tasks = Vec::new();
    for g in 0..GAMES {
        // Each game gets its own seed so their states (and hashes) differ.
        let mut own = base.clone();
        own.game_seed = 1000 + g as i64;
        let game = t.create_game(&own).await;
        let games = t.games.clone().with_keyframe_interval(4);
        tasks.push(tokio::spawn(async move {
            for tick in 7..7 + TICKS {
                let state = state_at(&own, tick);
                let snapshot = StateSnapshot::encode(&state).unwrap();
                games
                    .commit_tick(TickCommit {
                        game_id: game.id,
                        tick,
                        state: &snapshot,
                        status: GameStatus::Running,
                        expected_version: Some(tick - 7),
                        actions: &actions_for(tick),
                        messages: &json!([]),
                        events: &events_for(tick, g % 4),
                    })
                    .await
                    .unwrap();
            }
            (game.id, own)
        }));
    }
    for (g, task) in tasks.into_iter().enumerate() {
        let (id, own) = task.await.unwrap();
        let summary = t.games.get(id).await.unwrap();
        assert_eq!(
            (summary.tick, summary.committed_ticks, summary.version),
            (7 + TICKS - 1, TICKS, TICKS)
        );
        let latest = t.games.load_latest(id).await.unwrap();
        assert_eq!(latest.state, state_at(&own, 7 + TICKS - 1));
        assert_eq!(latest.state.game_seed, 1000 + g as i64);
        let log = t.games.tick_log_range(id, 0, i64::MAX, 0).await.unwrap();
        assert_eq!(log.len(), TICKS as usize);
        for entry in &log {
            assert_eq!(entry.state_hash, sha256_hex(&state_at(&own, entry.tick)));
        }
        let events = t.games.events_page(id, 0, 1000).await.unwrap().events;
        assert_eq!(events.len(), (g % 4) * TICKS as usize);
    }
    assert_eq!(t.count("tick_log").await, GAMES as i64 * TICKS);
    t.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_commits_of_the_same_tick_have_exactly_one_winner() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    for round in 0..5 {
        let tick = 7 + round;
        let mut tasks = Vec::new();
        for racer in 0..6usize {
            let games = t.games.clone();
            let base = base.clone();
            tasks.push(tokio::spawn(async move {
                let snapshot = StateSnapshot::encode(&state_at(&base, tick)).unwrap();
                games
                    .commit_tick(TickCommit {
                        game_id: game.id,
                        tick,
                        state: &snapshot,
                        status: GameStatus::Running,
                        expected_version: None,
                        actions: &json!({ "racer": racer }),
                        messages: &json!([]),
                        events: &events_for(tick, 3),
                    })
                    .await
            }));
        }
        let mut winners = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => winners += 1,
                Err(Error::Conflict(Conflict::TickAlreadyCommitted { tick: got, .. })) => {
                    assert_eq!(got, tick);
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert_eq!(winners, 1, "tick {tick}");
    }
    assert_eq!(t.count("tick_log").await, 5);
    assert_eq!(t.count("event_log").await, 15);
    assert_eq!(t.games.get(game.id).await.unwrap().version, 5);
    t.finish().await;
}

// ---- corruption -----------------------------------------------------------------------

#[tokio::test]
async fn tampered_snapshots_are_reported_as_corrupt() {
    let t = test_db!();
    let (game, base) = t.running_game().await;
    t.commit(
        &t.games.clone().with_keyframe_interval(1),
        game.id,
        &base,
        7,
        0,
    )
    .await
    .unwrap();
    t.commit(
        &t.games.clone().with_keyframe_interval(1),
        game.id,
        &base,
        8,
        0,
    )
    .await
    .unwrap();
    let id = game.id;
    let corrupt = |e: Error| match e {
        Error::Corrupt {
            game_id,
            kind,
            tick,
            reason,
        } => {
            assert_eq!(game_id, id);
            (kind, tick, reason)
        }
        other => panic!("expected Corrupt, got {other}"),
    };

    // 1. A value inside the state changed (bit rot / manual edit): hash mismatch.
    let good = t.games.load_latest(id).await.unwrap();
    let mut doc: Value = serde_json::to_value(&good.state).unwrap();
    doc["gameSeed"] = json!(1);
    let set_latest = |state: String| {
        let pool = t.db.pool().clone();
        async move {
            sqlx::query("UPDATE game_snapshot SET state = $1::json WHERE kind = 'LATEST'")
                .bind(state)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_latest(doc.to_string()).await;
    let (kind, tick, reason) = corrupt(t.games.load_latest(id).await.unwrap_err());
    assert_eq!((kind, tick), (SnapshotKind::Latest, 8));
    match reason {
        CorruptReason::HashMismatch { stored, computed } => {
            assert_eq!(stored, good.state_hash);
            assert_ne!(computed, stored);
        }
        other => panic!("{other}"),
    }

    // 2. The stored tick column disagrees with the state.
    doc["gameSeed"] = serde_json::to_value(good.state.game_seed).unwrap();
    doc["tick"] = json!(3);
    set_latest(doc.to_string()).await;
    let (_, _, reason) = corrupt(t.games.load_latest(id).await.unwrap_err());
    assert_eq!(reason, CorruptReason::TickMismatch { state_tick: 3 });

    // 3. Not a GameState at all (unknown field; then an engine invariant).
    set_latest(r#"{"hello":"world"}"#.to_owned()).await;
    let (_, _, reason) = corrupt(t.games.load_latest(id).await.unwrap_err());
    assert!(matches!(reason, CorruptReason::Undecodable(_)), "{reason}");
    doc["tick"] = json!(8);
    doc["balanceProfileVersion"] = json!(0);
    set_latest(doc.to_string()).await;
    let (_, _, reason) = corrupt(t.games.load_latest(id).await.unwrap_err());
    assert!(
        matches!(&reason, CorruptReason::Undecodable(m) if m.contains("balanceProfileVersion")),
        "{reason}"
    );

    // 4. The wrong hash next to an intact state.
    set_latest(serde_json::to_string(&good.state).unwrap()).await;
    assert_eq!(t.games.load_latest(id).await.unwrap(), good);
    t.sql("UPDATE game_snapshot SET state_hash = repeat('0', 64) WHERE kind = 'LATEST'")
        .await
        .unwrap();
    let (_, _, reason) = corrupt(t.games.load_latest(id).await.unwrap_err());
    assert!(matches!(reason, CorruptReason::HashMismatch { .. }));

    // The other snapshots are independent and still verify; a missing LATEST row
    // is NotFound(Snapshot), not NotFound(Game).
    assert_eq!(t.games.load_initial(id).await.unwrap().state, base);
    assert_eq!(
        t.games
            .load_keyframe_at_or_before(id, 8)
            .await
            .unwrap()
            .unwrap()
            .tick,
        8
    );
    t.sql("DELETE FROM game_snapshot WHERE kind = 'LATEST'")
        .await
        .unwrap();
    let missing = t.games.load_latest(id).await.unwrap_err();
    assert!(
        matches!(
            missing,
            Error::NotFound(Entity::Snapshot {
                kind: SnapshotKind::Latest,
                ..
            })
        ),
        "{missing}"
    );
    // The next commit re-creates the resume point.
    t.commit(&t.games, id, &base, 9, 0).await.unwrap();
    assert_eq!(t.games.load_latest(id).await.unwrap().tick, 9);
    t.finish().await;
}

// ---- faction configuration --------------------------------------------------------------

#[tokio::test]
async fn faction_config_crud_and_ownership() {
    let t = test_db!();
    let (game, _) = t.running_game().await;
    let (other_game, _) = t.running_game().await;
    let goals = json!(["expand", "trade"]);
    let constraints = json!(["never betray an ally"]);
    let upsert = |game_id: Uuid, seat_id: &'static str, seat_type: &'static str| {
        let seats = t.seats.clone();
        let (goals, constraints) = (goals.clone(), constraints.clone());
        async move {
            seats
                .upsert(FactionConfigUpsert {
                    game_id,
                    seat_id,
                    persona: "A cautious merchant republic.",
                    goals: &goals,
                    hard_constraints: &constraints,
                    model_tier: "SMALL",
                    seat_type,
                })
                .await
        }
    };

    let seat = upsert(game.id, "faction-1", "LLM").await.unwrap();
    assert_eq!(seat.seat_id, "faction-1");
    assert_eq!(seat.owner_principal, None);
    assert_eq!(seat.goals, goals);
    assert_eq!(seat.hard_constraints, constraints);
    assert_eq!(
        (seat.model_tier.as_str(), seat.seat_type.as_str()),
        ("SMALL", "LLM")
    );
    upsert(game.id, "faction-2", "SCRIPTED").await.unwrap();
    upsert(other_game.id, "faction-1", "LLM").await.unwrap();

    assert_eq!(
        t.seats.get(game.id, "faction-1").await.unwrap(),
        Some(seat.clone())
    );
    assert_eq!(t.seats.get(game.id, "faction-9").await.unwrap(), None);
    let listed = t.seats.list_by_game(game.id).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|s| s.seat_id.as_str())
            .collect::<Vec<_>>(),
        ["faction-1", "faction-2"]
    );

    // Validation and unknown game.
    let unknown = upsert(Uuid::new_v4(), "faction-1", "LLM")
        .await
        .unwrap_err();
    assert!(
        matches!(unknown, Error::NotFound(Entity::Game(_))),
        "{unknown}"
    );
    let blank = upsert(game.id, " ", "LLM").await.unwrap_err();
    assert!(
        matches!(blank, Error::Invalid(Invalid::Blank("seat id"))),
        "{blank}"
    );
    let blank = upsert(game.id, "faction-1", "").await.unwrap_err();
    assert!(
        matches!(blank, Error::Invalid(Invalid::Blank("seat type"))),
        "{blank}"
    );

    // Ownership: bind is idempotent for the owner and never steals.
    assert!(
        !t.seats
            .is_owner(game.id, "faction-1", "alice")
            .await
            .unwrap()
    );
    let bound = t
        .seats
        .bind_owner(game.id, "faction-1", "alice")
        .await
        .unwrap();
    assert_eq!(bound.owner_principal.as_deref(), Some("alice"));
    t.seats
        .bind_owner(game.id, "faction-1", "alice")
        .await
        .unwrap();
    let stolen = t
        .seats
        .bind_owner(game.id, "faction-1", "mallory")
        .await
        .unwrap_err();
    assert!(
        matches!(&stolen, Error::Conflict(Conflict::SeatOwned { seat_id, .. }) if seat_id == "faction-1"),
        "{stolen}"
    );
    let missing = t
        .seats
        .bind_owner(game.id, "faction-9", "alice")
        .await
        .unwrap_err();
    assert!(
        matches!(missing, Error::NotFound(Entity::Seat { .. })),
        "{missing}"
    );
    let blank = t
        .seats
        .bind_owner(game.id, "faction-1", "")
        .await
        .unwrap_err();
    assert!(matches!(
        blank,
        Error::Invalid(Invalid::Blank("owner principal"))
    ));
    assert!(
        t.seats
            .is_owner(game.id, "faction-1", "alice")
            .await
            .unwrap()
    );
    assert!(
        !t.seats
            .is_owner(game.id, "faction-1", "mallory")
            .await
            .unwrap()
    );
    assert!(
        !t.seats
            .is_owner(game.id, "faction-2", "alice")
            .await
            .unwrap()
    );
    assert!(
        !t.seats
            .is_owner(other_game.id, "faction-1", "alice")
            .await
            .unwrap()
    );

    // Re-configuring a seat keeps its owner.
    let reconfigured = t
        .seats
        .upsert(FactionConfigUpsert {
            game_id: game.id,
            seat_id: "faction-1",
            persona: "Now a warlord.",
            goals: &json!([]),
            hard_constraints: &json!([]),
            model_tier: "LARGE",
            seat_type: "LLM",
        })
        .await
        .unwrap();
    assert_eq!(reconfigured.owner_principal.as_deref(), Some("alice"));
    assert_eq!(
        (
            reconfigured.persona.as_str(),
            reconfigured.model_tier.as_str()
        ),
        ("Now a warlord.", "LARGE")
    );
    assert!(reconfigured.updated_at >= seat.updated_at);

    t.seats
        .bind_owner(other_game.id, "faction-1", "alice")
        .await
        .unwrap();
    let owned = t.seats.seats_owned_by("alice", 0).await.unwrap();
    let mut expected = vec![(game.id, "faction-1"), (other_game.id, "faction-1")];
    expected.sort();
    assert_eq!(
        owned
            .iter()
            .map(|s| (s.game_id, s.seat_id.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(t.seats.seats_owned_by("alice", 1).await.unwrap().len(), 1);
    assert!(
        t.seats
            .seats_owned_by("nobody", 0)
            .await
            .unwrap()
            .is_empty()
    );

    // Unbind is idempotent; the seat is then free for someone else.
    assert_eq!(
        t.seats
            .unbind_owner(game.id, "faction-1")
            .await
            .unwrap()
            .owner_principal,
        None
    );
    t.seats.unbind_owner(game.id, "faction-1").await.unwrap();
    assert!(matches!(
        t.seats.unbind_owner(game.id, "nope").await.unwrap_err(),
        Error::NotFound(Entity::Seat { .. })
    ));
    t.seats
        .bind_owner(game.id, "faction-1", "mallory")
        .await
        .unwrap();
    assert_eq!(t.seats.seats_owned_by("alice", 0).await.unwrap().len(), 1);

    // Seat configuration goes with its game.
    t.games.delete(game.id).await.unwrap();
    assert!(t.seats.list_by_game(game.id).await.unwrap().is_empty());
    assert_eq!(t.seats.list_by_game(other_game.id).await.unwrap().len(), 1);
    t.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seat_claims_are_atomic_and_sticky() {
    let t = test_db!();
    let (game, _) = t.running_game().await;
    // Seat ids order numerically-aware: faction-2 before faction-10.
    for (seat_id, seat_type) in [
        ("faction-10", "LLM"),
        ("faction-1", "SCRIPTED"),
        ("faction-2", "LLM"),
        ("faction-3", "LLM"),
    ] {
        t.seats
            .upsert(FactionConfigUpsert {
                game_id: game.id,
                seat_id,
                persona: "",
                goals: &json!([]),
                hard_constraints: &json!([]),
                model_tier: "SMALL",
                seat_type,
            })
            .await
            .unwrap();
    }
    // Eight principals race for three LLM seats; each of them asks twice.
    let mut tasks = Vec::new();
    for p in 0..8 {
        for _ in 0..2 {
            let seats = t.seats.clone();
            tasks.push(tokio::spawn(async move {
                let principal = format!("user-{p}");
                let claimed = seats
                    .claim_free_seat(game.id, &principal, Some("LLM"))
                    .await
                    .unwrap();
                (principal, claimed.map(|s| s.seat_id))
            }));
        }
    }
    let mut by_principal = std::collections::BTreeMap::<String, BTreeSet<Option<String>>>::new();
    for task in tasks {
        let (principal, seat) = task.await.unwrap();
        by_principal.entry(principal).or_default().insert(seat);
    }
    let winners: Vec<_> = by_principal
        .iter()
        .filter_map(|(principal, seats)| {
            // Both attempts of one principal agree: same seat, or none at all.
            assert_eq!(seats.len(), 1, "{principal} got {seats:?}");
            seats.iter().next().unwrap().clone()
        })
        .collect();
    assert_eq!(
        winners.iter().collect::<BTreeSet<_>>().len(),
        3,
        "three distinct seats: {winners:?}"
    );
    assert_eq!(
        winners.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        BTreeSet::from(["faction-2", "faction-3", "faction-10"])
    );
    let listed = t.seats.list_by_game(game.id).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .filter(|s| s.owner_principal.is_some())
            .count(),
        3
    );
    assert!(
        listed
            .iter()
            .find(|s| s.seat_id == "faction-1")
            .unwrap()
            .owner_principal
            .is_none()
    );

    // Any seat type: the lowest free seat. Full game: None. Unknown game: NotFound.
    let any = t
        .seats
        .claim_free_seat(game.id, "late", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(any.seat_id, "faction-1");
    assert_eq!(
        t.seats
            .claim_free_seat(game.id, "later", None)
            .await
            .unwrap(),
        None
    );
    let unknown = t
        .seats
        .claim_free_seat(Uuid::new_v4(), "x", None)
        .await
        .unwrap_err();
    assert!(matches!(unknown, Error::NotFound(Entity::Game(_))));
    t.finish().await;
}

// ---- display names ----------------------------------------------------------------------

#[tokio::test]
async fn display_names_are_unique_per_game_and_survive_config_upserts() {
    let t = test_db!();
    let (game, _) = t.running_game().await;
    let (other_game, _) = t.running_game().await;
    let empty = json!([]);
    let upsert = |game_id: Uuid, seat_id: &'static str, persona: &'static str| {
        let seats = t.seats.clone();
        let empty = empty.clone();
        async move {
            seats
                .upsert(FactionConfigUpsert {
                    game_id,
                    seat_id,
                    persona,
                    goals: &empty,
                    hard_constraints: &empty,
                    model_tier: "SMALL",
                    seat_type: "SCRIPTED",
                })
                .await
                .unwrap()
        }
    };
    let seat = upsert(game.id, "faction-1", "first").await;
    assert_eq!(seat.display_name, None, "a new seat has no display name");
    upsert(game.id, "faction-2", "second").await;
    upsert(other_game.id, "faction-1", "elsewhere").await;

    // Set: the name as shown, the key decides uniqueness.
    let named = t
        .seats
        .set_display_name(game.id, "faction-1", Some(("Red Fleet", "redfleet")))
        .await
        .unwrap();
    assert_eq!(named.display_name.as_deref(), Some("Red Fleet"));
    assert_eq!(named.persona, "first", "the configuration is untouched");
    let taken = t
        .seats
        .set_display_name(game.id, "faction-2", Some(("RED-FLEET", "redfleet")))
        .await
        .unwrap_err();
    assert!(
        matches!(&taken, Error::Conflict(Conflict::DisplayNameTaken { game_id }) if *game_id == game.id),
        "{taken:?}"
    );
    assert_eq!(
        t.seats
            .get(game.id, "faction-2")
            .await
            .unwrap()
            .unwrap()
            .display_name,
        None
    );
    // The same key is free in another game, and for the seat that holds it.
    t.seats
        .set_display_name(other_game.id, "faction-1", Some(("Red Fleet", "redfleet")))
        .await
        .unwrap();
    t.seats
        .set_display_name(game.id, "faction-1", Some(("red fleet", "redfleet")))
        .await
        .unwrap();

    // A configuration upsert and an ownership bind keep the name.
    let rewritten = upsert(game.id, "faction-1", "rewritten").await;
    assert_eq!(rewritten.persona, "rewritten");
    assert_eq!(rewritten.display_name.as_deref(), Some("red fleet"));
    let listed = t.seats.list_by_game(game.id).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|s| s.display_name.as_deref())
            .collect::<Vec<_>>(),
        [Some("red fleet"), None]
    );

    // Clear: the key is free again.
    let cleared = t
        .seats
        .set_display_name(game.id, "faction-1", None)
        .await
        .unwrap();
    assert_eq!(cleared.display_name, None);
    t.seats
        .set_display_name(game.id, "faction-2", Some(("Red Fleet", "redfleet")))
        .await
        .unwrap();

    // Unknown seat, blank values, and the database's own guards.
    let missing = t
        .seats
        .set_display_name(game.id, "faction-9", Some(("Nobody", "nobody")))
        .await
        .unwrap_err();
    assert!(matches!(missing, Error::NotFound(_)), "{missing:?}");
    for blank in [("", "key"), ("Name", " ")] {
        let error = t
            .seats
            .set_display_name(game.id, "faction-1", Some(blank))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Invalid(_)), "{error:?}");
    }
    let half = sqlx::query(
        "UPDATE faction_config SET display_name = 'Half' WHERE game_id = $1 AND seat_id = 'faction-1'",
    )
    .bind(game.id)
    .execute(t.db.pool())
    .await
    .map(|done| done.rows_affected());
    assert_eq!(sqlstate(half), "23514", "name and key are set together");
    let long = sqlx::query(
        "UPDATE faction_config SET display_name = repeat('x', 500), display_name_key = 'x' \
         WHERE game_id = $1 AND seat_id = 'faction-1'",
    )
    .bind(game.id)
    .execute(t.db.pool())
    .await
    .map(|done| done.rows_affected());
    assert_eq!(
        sqlstate(long),
        "23514",
        "the length is bounded in the schema"
    );

    // Two writers racing for one key: exactly one wins.
    let (a, b) = tokio::join!(
        t.seats
            .set_display_name(other_game.id, "faction-1", Some(("Polaris", "polaris"))),
        async {
            upsert(other_game.id, "faction-2", "rival").await;
            t.seats
                .set_display_name(other_game.id, "faction-2", Some(("polaris", "polaris")))
                .await
        }
    );
    assert_eq!(
        [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
        1,
        "one winner"
    );
}
