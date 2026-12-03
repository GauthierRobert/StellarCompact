import { computed, effect, inject, Injectable, signal, untracked } from '@angular/core';
import { AuthService } from '../services/auth.service';
import {
  MatchRestClientService,
  type FactionRow,
  type MatchAccess,
} from '../services/match-rest-client.service';
import { MeRestClientService } from '../services/me-rest-client.service';
import { ReplayClientService } from '../services/replay-client.service';
import {
  mapResyncDtoToOverlayDelta,
  StompClientService,
} from '../services/stomp-client.service';
import { EventsStore, normalizePublicEvent, type PublicEvent } from './events.store';
import { FactionStore } from './faction.store';
import { OverlayStore, type SystemOverlay } from './overlay.store';
import { OwnerViewStore } from './owner-view.store';
import { SelectionStore } from './selection.store';
import { VictoryStore } from './victory.store';

/** Poll cadence for the public roster / summary (scores move every tick). */
export const SESSION_POLL_MS = 4000;
/** Hard cap on the replay event log held in memory. */
export const REPLAY_LOG_MAX = 5000;

const LAST_MATCH_KEY = 'sc.lastMatch';
const CREATED_KEY = 'sc.createdMatches';

/**
 * The one live "match session" of the app: which match is open, in which mode
 * (live / replay), its public roster, and — when the signed-in user owns a seat
 * in it — that seat and its owner WorldView.
 *
 * It orchestrates the existing transport services (STOMP, REST, replay) and
 * feeds the shared display stores; components only read signals. Everything
 * here is either public data or the caller's own fog-filtered view: the
 * server decides what a client may see, this store never widens it.
 */
@Injectable({ providedIn: 'root' })
export class MatchSessionStore {
  private readonly auth = inject(AuthService);
  private readonly rest = inject(MatchRestClientService);
  private readonly me = inject(MeRestClientService);
  private readonly stomp = inject(StompClientService);
  private readonly replay = inject(ReplayClientService);
  private readonly events = inject(EventsStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly ownerView = inject(OwnerViewStore);
  private readonly selection = inject(SelectionStore);
  private readonly victory = inject(VictoryStore);

  private readonly _gameId = signal<string>('');
  private readonly _mode = signal<'live' | 'replay' | null>(null);
  private readonly _roster = signal<readonly FactionRow[]>([]);
  private readonly _mySeat = signal<string | null>(null);
  /** The server's answer to "what may I do here?" (null until known / signed out). */
  private readonly _access = signal<MatchAccess | null>(null);
  private readonly _lastMatch = signal<string>(readStored(LAST_MATCH_KEY));
  private readonly _replayLog = signal<readonly PublicEvent[]>([]);
  private readonly _replayBase = signal<readonly SystemOverlay[]>([]);
  private readonly _tickSeenAt = signal<number>(0);
  private readonly _tickLagMs = signal<number | null>(null);
  private readonly _controlError = signal<string | null>(null);

  private pollTimer: ReturnType<typeof setInterval> | null = null;
  private epoch = 0;

  /** The open match id ('' when none). */
  readonly gameId = this._gameId.asReadonly();
  readonly mode = this._mode.asReadonly();
  readonly isReplay = computed(() => this._mode() === 'replay');
  /** Public seat roster (names, tints, seat types, scores). */
  readonly roster = this._roster.asReadonly();
  /** Seat id (e.g. `faction-2`) the signed-in user owns in the open match. */
  readonly mySeat = this._mySeat.asReadonly();
  readonly isOwner = computed(() => this._mySeat() !== null);
  /** Most recently opened match (persists across reloads) — the "Spectate" nav target. */
  readonly lastMatchId = this._lastMatch.asReadonly();
  /** Full public event log, loaded once in replay mode (ascending). */
  readonly replayLog = this._replayLog.asReadonly();
  /** Last error from a start/pause/resume call, already human-readable. */
  readonly controlError = this._controlError.asReadonly();
  /** `performance.now()` when the latest tick heartbeat arrived (0 = none yet). */
  readonly tickSeenAt = this._tickSeenAt.asReadonly();
  /** ms from the server starting the latest tick to this client receiving it. */
  readonly tickLagMs = this._tickLagMs.asReadonly();

  readonly summary = this.rest.gameSummary;
  readonly loadError = this.rest.loadError;
  readonly connectionState = this.stomp.connectionState;

  /** Seed of the open match as a string (never a JS number: it is 64-bit). */
  readonly seed = computed<string>(() => {
    const s = this.isReplay()
      ? (this.replay.manifest()?.gameSeed ?? this.rest.gameSummary()?.gameSeed)
      : this.rest.gameSummary()?.gameSeed;
    return s === undefined || s === null || s === '' ? '1' : String(s);
  });

  /** Lifecycle status — the freshest of the tick heartbeat and the REST summary. */
  readonly status = computed<string>(() => {
    if (this.isReplay()) return this.replay.status();
    const s = this.rest.gameSummary();
    const t = this.events.latestTick();
    if (t && t.status && (!s || t.tick >= s.tick)) return t.status;
    return s?.status ?? '';
  });

  /** Current tick (replay cursor in replay mode). */
  readonly tick = computed<number>(() => {
    if (this.isReplay()) return this.replay.currentTick();
    return Math.max(this.events.latestTick()?.tick ?? 0, this.rest.gameSummary()?.tick ?? 0);
  });

  /**
   * May the signed-in user start/pause/resume this match? Only its creator (or
   * an operator) may — owning a seat is not enough. The server is the authority
   * (403 otherwise); this only decides whether to OFFER the control: the
   * server's `/access` answer when known, else the "created in this browser" hint.
   */
  readonly canControl = computed<boolean>(() => {
    if (!this.auth.isAuthenticated() || !this._gameId()) return false;
    const access = this._access();
    if (access && access.gameId === this._gameId()) return access.canControl;
    return readCreated().includes(this._gameId());
  });
  /** What the server lets the signed-in user do with the open match (null if unknown). */
  readonly access = this._access.asReadonly();

  /** Winner of a concluded match (rank 1), from the public roster. */
  readonly winner = computed<FactionRow | null>(() => {
    const st = this.status();
    if (st !== 'CONCLUDED' && st !== 'ARCHIVED') return null;
    return this._roster().find((r) => r.rank === 1) ?? null;
  });

  constructor() {
    // Owner WorldView frames from the socket → the typed owner store.
    effect(() => {
      const raw = this.stomp.ownerWorldView();
      if (raw && this._mySeat()) untracked(() => this.ownerView.apply(raw));
    });
    // Stamp tick arrival (drives the "last tick N s ago" freshness indicator).
    effect(() => {
      const t = this.events.latestTick();
      if (!t || typeof performance === 'undefined') return;
      this._tickSeenAt.set(performance.now());
      // `startedAt` is the server's epoch-ms tick start. Only a plausible value
      // (within a minute of our clock) is shown as a latency; never a guess.
      const lag = Date.now() - t.startedAt;
      this._tickLagMs.set(t.startedAt > 0 && lag >= 0 && lag < 60_000 ? lag : null);
    });
    // Replay: scores/ranks come from the frame, not the live roster.
    effect(() => {
      const lb = this.replay.leaderboard();
      if (!lb || !this.isReplay()) return;
      untracked(() => {
        for (const e of lb.entries) {
          this.factions.patchFaction({ factionId: e.factionId, score: e.score, rank: e.rank });
        }
      });
    });
    // Replay map: ownership at the cursor, reconstructed from the public log.
    effect(() => {
      if (!this.isReplay()) return;
      const base = this._replayBase();
      const log = this._replayLog();
      const tick = this.replay.currentTick();
      if (base.length === 0) return;
      untracked(() => {
        const systems = ownershipAt(base, log, tick);
        this.overlay.replaceAll(systems, [], tick);
        const counts = new Map<string, number>();
        for (const sys of systems) {
          if (sys.ownerFactionId) {
            counts.set(sys.ownerFactionId, (counts.get(sys.ownerFactionId) ?? 0) + 1);
          }
        }
        for (const f of this.factions.factions()) {
          const n = counts.get(f.factionId) ?? 0;
          if (f.systemCount !== n) {
            this.factions.patchFaction({ factionId: f.factionId, systemCount: n });
          }
        }
      });
    });
    // Signing out drops the owner view immediately.
    effect(() => {
      if (!this.auth.isAuthenticated() && untracked(() => this._mySeat()) !== null) {
        untracked(() => {
          this._mySeat.set(null);
          this._access.set(null);
          this.ownerView.reset();
        });
      }
    });
  }

  /** Open a match. Idempotent for the same (gameId, mode). */
  open(gameId: string, replay = false): void {
    const mode = replay ? 'replay' : 'live';
    if (this._gameId() === gameId && this._mode() === mode) return;
    this.close();
    if (!gameId) return;
    const epoch = ++this.epoch;
    this._gameId.set(gameId);
    this._mode.set(mode);
    this._lastMatch.set(gameId);
    writeStored(LAST_MATCH_KEY, gameId);

    void this.refreshPublic(gameId, epoch);
    if (replay) {
      void this.replay.load(gameId);
      void this.loadReplayLog(gameId, epoch);
      void this.loadOverlayOnce(gameId, epoch);
      return;
    }
    void this.connectLive(gameId, epoch);
    this.pollTimer = setInterval(() => void this.refreshPublic(gameId, epoch), SESSION_POLL_MS);
  }

  /** Leave the match: stop the socket + polling and clear every display store. */
  close(): void {
    this.epoch++;
    if (this.pollTimer !== null) {
      clearInterval(this.pollTimer);
      this.pollTimer = null;
    }
    this.stomp.disconnect();
    this.stomp.ownerWorldView.set(null);
    this.replay.reset();
    this.rest.reset();
    this.events.reset();
    this.factions.reset();
    this.overlay.reset();
    this.ownerView.reset();
    this.victory.reset();
    this.selection.clearSelection();
    this._gameId.set('');
    this._mode.set(null);
    this._roster.set([]);
    this._mySeat.set(null);
    this._access.set(null);
    this._replayLog.set([]);
    this._replayBase.set([]);
    this._tickSeenAt.set(0);
    this._tickLagMs.set(null);
    this._controlError.set(null);
  }

  /** Remember that this browser's user created `gameId` (enables its controls). */
  noteCreated(gameId: string): void {
    const ids = readCreated().filter((id) => id !== gameId);
    ids.unshift(gameId);
    writeStored(CREATED_KEY, JSON.stringify(ids.slice(0, 50)));
  }

  /** Did this browser's user create the match? (display hint only) */
  createdHere(gameId: string): boolean {
    return readCreated().includes(gameId);
  }

  async start(): Promise<void> {
    await this.control(() => this.rest.startGame(this._gameId()));
  }
  async pause(): Promise<void> {
    await this.control(() => this.rest.pauseGame(this._gameId()));
  }
  async resume(): Promise<void> {
    await this.control(() => this.rest.resumeGame(this._gameId()));
  }

  private async control(call: () => Promise<{ status: string }>): Promise<void> {
    const epoch = this.epoch;
    const gameId = this._gameId();
    this._controlError.set(null);
    try {
      await call();
      if (epoch === this.epoch) await this.refreshPublic(gameId, epoch);
    } catch (err) {
      if (epoch === this.epoch) this._controlError.set(controlMessage(err));
    }
  }

  // ---- internals ----

  /** Resolve the user's seat first so ONE socket carries public + owner streams. */
  private async connectLive(gameId: string, epoch: number): Promise<void> {
    let seat: string | null = null;
    if (this.auth.isAuthenticated()) {
      try {
        const mine = await this.me.fetchMyGames();
        seat = mine.games.find((g) => g.gameId === gameId)?.seatId ?? null;
      } catch {
        seat = null; // not an owner as far as we can tell; spectate publicly
      }
    }
    if (epoch !== this.epoch) return;
    this._mySeat.set(seat);
    if (this.auth.isAuthenticated()) {
      // Which controls to offer (creator/operator only). Never blocks the stream.
      void this.rest
        .fetchAccess(gameId)
        .then((access) => epoch === this.epoch && this._access.set(access))
        .catch(() => undefined);
    }
    this.stomp.connect(seat ? { gameId, factionId: seat } : { gameId });
    if (seat) {
      try {
        const raw = await this.rest.fetchOwnerView(gameId, seat);
        if (epoch === this.epoch) this.ownerView.apply(raw);
      } catch {
        // The socket delivers the next tick's view; nothing to show until then.
      }
    }
  }

  /** Summary + roster (+ leaderboard for legacy readers). Feeds the FactionStore. */
  private async refreshPublic(gameId: string, epoch: number): Promise<void> {
    void this.rest.fetchGameSummary(gameId);
    void this.refreshVictory(gameId, epoch);
    try {
      const rows = await this.rest.fetchFactions(gameId);
      if (epoch !== this.epoch) return;
      this._roster.set(rows);
      const replay = this.isReplay();
      for (const r of rows) {
        this.factions.patchFaction({
          factionId: r.factionId,
          name: r.name,
          colour: r.tint,
          seatType: r.seatType,
          configured: r.configured,
          // In replay the frame owns score/rank/eliminated-at-that-tick.
          ...(replay
            ? {}
            : {
                score: r.score,
                rank: r.rank,
                systemCount: r.systems,
                eliminated: r.status === 'ELIMINATED',
              }),
        });
      }
    } catch {
      // loadError is raised by fetchGameSummary; keep the last known roster.
    }
  }

  /**
   * The public victory rule and its running hold timers (`GET …/state`). In
   * replay only the rule is kept: the timers describe the live head, not the
   * replay cursor.
   */
  private async refreshVictory(gameId: string, epoch: number): Promise<void> {
    try {
      const state = await this.rest.fetchSpectatorState(gameId);
      if (epoch === this.epoch) this.victory.apply(state['victory'], !this.isReplay());
    } catch {
      // Keep the last known rule; the summary poll surfaces an unreachable server.
    }
  }

  /**
   * Replay has no socket and replay frames carry no map state. Load the
   * match's current public overlay ONCE for the immutable facts (which systems
   * are active and where they are); ownership at the replay cursor is then
   * reconstructed from the public event log by {@link ownershipAt}.
   */
  private async loadOverlayOnce(gameId: string, epoch: number): Promise<void> {
    try {
      const dto = await this.rest.fetchOverlay(gameId);
      if (epoch !== this.epoch) return;
      this._replayBase.set(mapResyncDtoToOverlayDelta(dto).changedSystems);
    } catch {
      // Without the base overlay the replay map simply shows the galaxy.
    }
  }

  /** Page the whole public event log once (bounded) for the replay timeline. */
  private async loadReplayLog(gameId: string, epoch: number): Promise<void> {
    const out: PublicEvent[] = [];
    let fromTick = 0;
    for (let page = 0; page < 10 && out.length < REPLAY_LOG_MAX; page++) {
      let dto;
      try {
        dto = await this.rest.fetchEvents(gameId, fromTick, 1000);
      } catch {
        break;
      }
      if (epoch !== this.epoch) return;
      for (const raw of dto.events ?? []) {
        const e = normalizePublicEvent(raw);
        if (e) out.push(e);
      }
      if (typeof dto.nextFromTick !== 'number' || dto.nextFromTick < 0) break;
      fromTick = dto.nextFromTick;
    }
    if (epoch === this.epoch) this._replayLog.set(out.slice(0, REPLAY_LOG_MAX));
  }
}

/**
 * Public ownership of each active system at replay tick `tick`, folded from the
 * append-only public event log (`ColonyFounded` / `SystemCaptured`).
 *
 * A system whose ownership NEVER appears in the log has had its current owner
 * since the match was seeded (home systems); one that does appear is unowned
 * until its first ownership event. Fleet presence, contested and blockade
 * state are not part of the public history, so they are cleared — the replay
 * map shows territory only.
 */
export function ownershipAt(
  base: readonly SystemOverlay[],
  log: readonly PublicEvent[],
  tick: number,
): SystemOverlay[] {
  const everChanged = new Set<string>();
  const ownerNow = new Map<string, string>();
  for (const e of log) {
    if ((e.type !== 'ColonyFounded' && e.type !== 'SystemCaptured') || !e.systemId) continue;
    everChanged.add(e.systemId);
    if (e.tick <= tick && e.parties[0]) ownerNow.set(e.systemId, e.parties[0]);
  }
  return base.map((sys) => ({
    ...sys,
    ownerFactionId: everChanged.has(sys.systemId)
      ? (ownerNow.get(sys.systemId) ?? null)
      : sys.ownerFactionId,
    activityLevel: 0,
    battle: false,
    blockaded: false,
    fleets: [],
    asOfTick: tick,
  }));
}

function controlMessage(err: unknown): string {
  const status = (err as { status?: number } | null)?.status;
  switch (status) {
    case 401:
      return 'Sign in to control this match.';
    case 403:
      return 'Only the creator of this match can start, pause or resume it.';
    case 409:
      return 'The match is not in a state that allows that.';
    case 429:
      return 'You (or the server) have too many matches running. Pause or finish one, then try again.';
    default:
      return 'The server did not accept the request.';
  }
}

function readStored(key: string): string {
  try {
    return localStorage.getItem(key) ?? '';
  } catch {
    return '';
  }
}
function writeStored(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // storage unavailable (private mode): the feature degrades to per-tab memory
  }
}
function readCreated(): string[] {
  try {
    const v: unknown = JSON.parse(readStored(CREATED_KEY) || '[]');
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}
