-- =============================================================================
-- 0001 - Event-sourced match store (docs/specs/data-model.md)
--
--   game            one row per match: lifecycle, tick cursor, optimistic version
--   game_snapshot   the authoritative GameState as JSON: INITIAL / LATEST / KEYFRAME
--   tick_log        append-only, strictly consecutive: the validated action batch
--                   per tick (the replay input) + the post-resolution hash witness
--   event_log       append-only public events, paged by (game_id, tick, seq)
--   faction_config  Sovereign configuration + seat ownership registry
--
-- Notes
--  * `json` (not `jsonb`) is used for the two replay-critical documents
--    (game_snapshot.state, tick_log.actions). `jsonb` normalises numbers through
--    `numeric`, which has no negative zero: `-0.0` comes back as `0.0`, and the
--    engine's canonical state hash distinguishes the two. `json` stores the text
--    verbatim, so what was hashed is exactly what is read back.
--  * All object names are unqualified: the store lives in whatever schema the
--    connection's search_path selects (tests migrate one schema per test).
--  * Custom SQLSTATEs raised by the guards below:
--      SC001  append-only / immutable row violation
--      SC002  tick_log insert is not the next consecutive tick
-- =============================================================================

-- ---------------------------------------------------------------------------
-- game
-- ---------------------------------------------------------------------------
CREATE TABLE game (
    id              uuid         PRIMARY KEY,
    seed            bigint       NOT NULL,
    status          text         NOT NULL
        CONSTRAINT game_status_chk
        CHECK (status IN ('CREATED', 'LOBBY', 'RUNNING', 'PAUSED', 'CONCLUDED', 'ARCHIVED')),
    -- Tick of the LATEST snapshot: `first_tick` until the first commit, then the
    -- last committed tick.
    tick            bigint       NOT NULL,
    -- Tick of the INITIAL snapshot = the first tick that will be / was resolved.
    first_tick      bigint       NOT NULL CONSTRAINT game_first_tick_chk CHECK (first_tick >= 0),
    -- Number of rows in tick_log for this game.
    committed_ticks bigint       NOT NULL DEFAULT 0
        CONSTRAINT game_committed_ticks_chk CHECK (committed_ticks >= 0),
    balance_profile text         NOT NULL
        CONSTRAINT game_balance_profile_chk CHECK (length(btrim(balance_profile)) > 0),
    -- Creation parameters (faction count, seat types, tick config, ...). Opaque here.
    params          jsonb        NOT NULL DEFAULT '{}'::jsonb,
    created_at      timestamptz  NOT NULL DEFAULT now(),
    updated_at      timestamptz  NOT NULL DEFAULT now(),
    -- Optimistic-concurrency counter: +1 on every status change and tick commit.
    version         bigint       NOT NULL DEFAULT 0,
    CONSTRAINT game_tick_cursor_chk
        CHECK (tick = first_tick + greatest(committed_ticks - 1, 0))
);

-- Listing, newest first (keyset on (created_at, id)), optionally by status.
CREATE INDEX game_created_idx ON game (created_at DESC, id DESC);
CREATE INDEX game_status_created_idx ON game (status, created_at DESC, id DESC);
-- Boot-time resume scan: only unfinished, started matches.
CREATE INDEX game_resumable_idx ON game (id) WHERE status IN ('RUNNING', 'PAUSED');

-- ---------------------------------------------------------------------------
-- shared guards
-- ---------------------------------------------------------------------------

-- Row guard for append-only tables. UPDATE is never permitted. DELETE is
-- permitted only when the owning game row is already gone, i.e. the delete is
-- the ON DELETE CASCADE of `DELETE FROM game` (deleting a whole match is a
-- supported operation; rewriting its history is not).
CREATE FUNCTION stellar_append_only_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $fn$
BEGIN
    IF TG_OP = 'DELETE' AND NOT EXISTS (SELECT 1 FROM game WHERE id = OLD.game_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION '% is append-only: % is not permitted', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'SC001';
END;
$fn$;

CREATE FUNCTION stellar_forbid_truncate()
RETURNS trigger
LANGUAGE plpgsql
AS $fn$
BEGIN
    RAISE EXCEPTION '% is append-only: TRUNCATE is not permitted', TG_TABLE_NAME
        USING ERRCODE = 'SC001';
END;
$fn$;

-- ---------------------------------------------------------------------------
-- game_snapshot
-- ---------------------------------------------------------------------------
CREATE TABLE game_snapshot (
    game_id     uuid         NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    kind        text         NOT NULL
        CONSTRAINT game_snapshot_kind_chk CHECK (kind IN ('INITIAL', 'LATEST', 'KEYFRAME')),
    -- state.tick of the stored snapshot.
    tick        bigint       NOT NULL CONSTRAINT game_snapshot_tick_chk CHECK (tick >= 0),
    -- The serialised stellar_engine::state::GameState, byte-for-byte as written.
    state       json         NOT NULL,
    -- sha256_hex of the engine's canonical form of `state`; verified on every load.
    state_hash  text         NOT NULL
        CONSTRAINT game_snapshot_hash_chk CHECK (state_hash ~ '^[0-9a-f]{64}$'),
    written_at  timestamptz  NOT NULL DEFAULT now(),
    -- Also the seek index for "newest KEYFRAME at or before tick T".
    PRIMARY KEY (game_id, kind, tick)
);

-- Exactly one INITIAL and one LATEST per game.
CREATE UNIQUE INDEX game_snapshot_singleton_uk
    ON game_snapshot (game_id, kind) WHERE kind IN ('INITIAL', 'LATEST');

-- INITIAL is the immutable replay base; a KEYFRAME, once written, is never
-- rewritten (it may be deleted: keyframes are a seek optimisation). LATEST is
-- the only mutable snapshot.
CREATE FUNCTION game_snapshot_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $fn$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.kind <> 'INITIAL'
           OR NOT EXISTS (SELECT 1 FROM game WHERE id = OLD.game_id) THEN
            RETURN OLD;
        END IF;
    ELSIF OLD.kind = 'LATEST' AND NEW.kind = 'LATEST' AND NEW.game_id = OLD.game_id THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'game_snapshot % is immutable: % is not permitted', OLD.kind, TG_OP
        USING ERRCODE = 'SC001';
END;
$fn$;

CREATE TRIGGER game_snapshot_immutable
    BEFORE UPDATE OR DELETE ON game_snapshot
    FOR EACH ROW EXECUTE FUNCTION game_snapshot_guard();

-- ---------------------------------------------------------------------------
-- tick_log
-- ---------------------------------------------------------------------------
CREATE TABLE tick_log (
    game_id       uuid         NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    tick          bigint       NOT NULL CONSTRAINT tick_log_tick_chk CHECK (tick >= 0),
    -- The validated action batch the resolver consumed: THE replay input.
    actions       json         NOT NULL,
    -- Negotiation-phase messages of the tick (audit; not a resolver input).
    messages      jsonb        NOT NULL DEFAULT '[]'::jsonb,
    -- Canonical hash of the post-resolution state: the replay witness.
    state_hash    text         NOT NULL
        CONSTRAINT tick_log_hash_chk CHECK (state_hash ~ '^[0-9a-f]{64}$'),
    event_count   integer      NOT NULL DEFAULT 0
        CONSTRAINT tick_log_event_count_chk CHECK (event_count >= 0),
    committed_at  timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, tick)
);

-- Strictly consecutive ticks: the only insertable tick is the one right after
-- the game's cursor. Locks the game row, so concurrent committers for the same
-- game serialise here even if a writer bypasses the repository.
CREATE FUNCTION tick_log_enforce_consecutive()
RETURNS trigger
LANGUAGE plpgsql
AS $fn$
DECLARE
    expected bigint;
BEGIN
    SELECT first_tick + committed_ticks INTO expected
      FROM game WHERE id = NEW.game_id FOR NO KEY UPDATE;
    -- Unknown game: let the foreign key report it.
    IF expected IS NOT NULL AND NEW.tick <> expected THEN
        RAISE EXCEPTION 'tick_log is consecutive: game % expects tick %, got %',
            NEW.game_id, expected, NEW.tick
            USING ERRCODE = 'SC002';
    END IF;
    RETURN NEW;
END;
$fn$;

CREATE TRIGGER tick_log_consecutive
    BEFORE INSERT ON tick_log
    FOR EACH ROW EXECUTE FUNCTION tick_log_enforce_consecutive();

CREATE TRIGGER tick_log_append_only
    BEFORE UPDATE OR DELETE ON tick_log
    FOR EACH ROW EXECUTE FUNCTION stellar_append_only_guard();

CREATE TRIGGER tick_log_no_truncate
    BEFORE TRUNCATE ON tick_log
    FOR EACH STATEMENT EXECUTE FUNCTION stellar_forbid_truncate();

-- ---------------------------------------------------------------------------
-- event_log
-- ---------------------------------------------------------------------------
CREATE TABLE event_log (
    game_id     uuid     NOT NULL,
    tick        bigint   NOT NULL,
    -- Resolver emission order within the tick.
    seq         integer  NOT NULL CONSTRAINT event_log_seq_chk CHECK (seq >= 0),
    -- Deliberately not a CHECK list: a new event kind must not need a migration.
    event_type  text     NOT NULL
        CONSTRAINT event_log_type_chk CHECK (length(btrim(event_type)) > 0),
    payload     jsonb    NOT NULL DEFAULT '{}'::jsonb,
    -- The primary key is the paging index: (game_id, tick, seq) is the total,
    -- replay-stable order of a game's events.
    PRIMARY KEY (game_id, tick, seq),
    -- Events exist only for a committed tick; cascades with the game via tick_log.
    CONSTRAINT event_log_tick_fk
        FOREIGN KEY (game_id, tick) REFERENCES tick_log (game_id, tick) ON DELETE CASCADE
);

CREATE TRIGGER event_log_append_only
    BEFORE UPDATE OR DELETE ON event_log
    FOR EACH ROW EXECUTE FUNCTION stellar_append_only_guard();

CREATE TRIGGER event_log_no_truncate
    BEFORE TRUNCATE ON event_log
    FOR EACH STATEMENT EXECUTE FUNCTION stellar_forbid_truncate();

-- ---------------------------------------------------------------------------
-- faction_config
-- ---------------------------------------------------------------------------
CREATE TABLE faction_config (
    game_id           uuid         NOT NULL REFERENCES game (id) ON DELETE CASCADE,
    -- The engine FactionId of the seat ("faction-1", ...); unique per game only.
    seat_id           text         NOT NULL
        CONSTRAINT faction_config_seat_chk CHECK (length(btrim(seat_id)) > 0),
    -- Verified principal that owns the seat; NULL = unclaimed / AI-only.
    owner_principal   text
        CONSTRAINT faction_config_owner_chk
        CHECK (owner_principal IS NULL OR length(btrim(owner_principal)) > 0),
    persona           text         NOT NULL DEFAULT '',
    goals             jsonb        NOT NULL DEFAULT '[]'::jsonb,
    hard_constraints  jsonb        NOT NULL DEFAULT '[]'::jsonb,
    -- Orchestration tier (SMALL/MEDIUM/LARGE ...), never a vendor or model name.
    model_tier        text         NOT NULL
        CONSTRAINT faction_config_tier_chk CHECK (length(btrim(model_tier)) > 0),
    -- Which Sovereign sits the seat (SCRIPTED/AGGRESSIVE/LLM ...).
    seat_type         text         NOT NULL
        CONSTRAINT faction_config_seat_type_chk CHECK (length(btrim(seat_type)) > 0),
    updated_at        timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (game_id, seat_id)
);

-- "Which seats does this principal own?" (owner-only views, WS subscribe gate).
CREATE INDEX faction_config_owner_idx
    ON faction_config (owner_principal, game_id, seat_id)
    WHERE owner_principal IS NOT NULL;
