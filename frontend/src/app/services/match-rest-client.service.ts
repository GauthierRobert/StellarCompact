import { Injectable, inject, signal } from '@angular/core';
import { HttpClient, HttpErrorResponse } from '@angular/common/http';
import { firstValueFrom } from 'rxjs';
import type { OverlayResyncDto } from './stomp-client.service';

/**
 * REST client for match-level public endpoints (E6-01, E11-07).
 *
 * Covers:
 *   GET /api/games                        -> GameSummary[] (list all matches, E11-07)
 *   GET /api/games/{gameId}               -> GameSummary
 *   GET /api/games/{gameId}/leaderboard   -> LeaderboardResponse
 *   GET /api/games/{gameId}/events        -> EventsPage (paged replay/spectate)
 *   GET /api/games/{gameId}/state         -> SpectatorView (public; carries `victory`)
 *
 * Display-only: never mutates game state.  Fog-of-war is enforced server-side;
 * this client only fetches and caches public data.
 */

// ---------------------------------------------------------------------------
// Types matching the REST API spec (docs/specs/rest-api.md)
// ---------------------------------------------------------------------------

/**
 * Half-extent of the default overlay bbox: the radius of the largest galaxy
 * shape, so the snapshot covers the whole galaxy whatever its size. The overlay
 * is bounded by the match's active systems, never by the bbox.
 */
export const OVERLAY_WHOLE_GALAXY = 2_048_000;

export interface GameSummary {
  readonly gameId: string;
  /** Galaxy seed. A JSON number on the wire (a 64-bit long server-side). */
  readonly gameSeed: number | string;
  readonly status: 'CREATED' | 'LOBBY' | 'RUNNING' | 'PAUSED' | 'CONCLUDED' | 'ARCHIVED';
  readonly tick: number;
  readonly balanceProfile: string;
  /** Seat ids in faction order, e.g. `["faction-1", "faction-2"]`. */
  readonly factions: readonly string[];
  /** Neutral-space size (`SMALL` | `MEDIUM` | `LARGE`). */
  readonly size?: string;
  /** Galaxy shape name — the `shape` of this match's tile URLs. */
  readonly galaxyShape?: string;
  /** The galaxy's geometry (absent from servers that predate galaxy shapes). */
  readonly galaxy?: GalaxyGeometry;
  /** Who may take a seat: anyone signed in (`open`) or holders of the join code (`invite`). */
  readonly joinPolicy?: JoinPolicy;
  /** The signed-in caller created this match (absent from older servers). */
  readonly isCreator?: boolean;
  /** The caller may start/pause/resume it: its creator or an operator. */
  readonly canControl?: boolean;
  /**
   * Ticks by which everything public about this match lags its authoritative
   * state (server `spectator.delay_ticks`); `0`/absent when it is live or over.
   */
  readonly spectatorDelayTicks?: number;
}

/** Per-match seat policy, fixed at creation. */
export type JoinPolicy = 'open' | 'invite';

/**
 * `201` body of `POST /api/games`: the summary plus — for an `invite` match —
 * the join code the creator hands to the people they invite.
 */
export interface CreatedGame extends GameSummary {
  readonly joinCode?: string;
}

/**
 * `GET /api/games/{id}/access` — what the CALLER may do with a match. The
 * server stays the authority; this only decides which controls to offer.
 */
export interface MatchAccess {
  readonly gameId: string;
  readonly joinPolicy: JoinPolicy;
  /** A first-time seat claim is still possible (the match has never started). */
  readonly joinable: boolean;
  /** Briefs are frozen: from the first start until the match concludes. */
  readonly directivesLocked: boolean;
  readonly isCreator: boolean;
  /** The caller may start / pause / resume (creator or operator). */
  readonly canControl: boolean;
  /** Only present for the creator (or an operator) of an `invite` match. */
  readonly joinCode?: string;
}

/** `GameSummary.galaxy`: everything a client needs to navigate the galaxy. */
export interface GalaxyGeometry {
  /** `small` | `medium` | `large` | `colossal`. */
  readonly shape: string;
  /** Galactic radius in world units; the galaxy square is `[-rMax, rMax]²`. */
  readonly rMax: number;
  /** First tile level served as a star list (coarser levels are aggregates). */
  readonly starListMinLevel: number;
  readonly maxLevel: number;
  /** Expected number of stars in the whole galaxy. */
  readonly expectedStars: number;
}

export interface LeaderboardEntry {
  readonly rank: number;
  readonly factionId: string;
  readonly score: number;
}

export interface LeaderboardResponse {
  readonly gameId: string;
  readonly tick: number;
  readonly entries: readonly LeaderboardEntry[];
}

export interface EventsPageEvent {
  readonly type: string;
  readonly parties: readonly string[];
  /** A JSON number on the wire; absent/null for faction-scoped events. */
  readonly systemId?: string | number | null;
  readonly tick: number;
  readonly seq?: number;
}

export interface EventsPage {
  readonly events: readonly EventsPageEvent[];
  readonly nextFromTick: number;
}

/**
 * Body for POST /api/games (rest-api spec, Match lifecycle, E6-01).
 * All fields are optional; omitting them lets the backend apply defaults.
 * `seats` is a per-seat agent-type token list from the closed whitelist
 * SCRIPTED | AGGRESSIVE | LLM; length must equal factionCount when provided.
 */
/** One seat of a match (`GET /api/games/{id}/factions`). Public by construction. */
export interface FactionRow {
  readonly factionId: string;
  readonly name: string;
  readonly tint: string;
  readonly seatType: string;
  readonly status: string;
  readonly score: number;
  readonly rank: number;
  readonly systems: number;
  readonly configured: boolean;
}

/** `GET /api/system/llm` — informational provider reachability. */
export interface LlmStatus {
  readonly provider: string;
  readonly reachable: boolean;
  readonly defaultTier: string;
}

/** `GET /api/galaxy/{seed}/system/{starId}` — immutable procedural detail. */
export interface SystemDetailPlanet {
  readonly orbitIndex: number;
  readonly biome: string;
  readonly size: string;
  readonly groundSlots: number;
  readonly orbitalSlots: number;
  readonly baseYields: Readonly<Record<string, number>>;
}
export interface SystemDetail {
  readonly systemId: string;
  readonly spectral: string;
  readonly brightness: number;
  readonly size: number;
  readonly planets: readonly SystemDetailPlanet[];
}

/** RFC 9457 problem detail → a sentence fit for the UI. */
export function problemMessage(err: unknown, fallback = 'The server could not be reached.'): string {
  if (err instanceof HttpErrorResponse) {
    const body = err.error as { detail?: unknown; title?: unknown } | null;
    if (body && typeof body.detail === 'string' && body.detail.length > 0) {
      return body.detail.slice(0, 300);
    }
    if (body && typeof body.title === 'string' && body.title.length > 0) {
      return `${body.title} (${err.status})`;
    }
    if (err.status === 0) return fallback;
    return `Request failed (${err.status}).`;
  }
  return fallback;
}

export interface CreateGameRequest {
  readonly seed?: number;
  readonly size?: string;
  readonly factionCount?: number;
  readonly tickIntervalMs?: number;
  readonly victoryCondition?: string;
  readonly balanceProfile?: string;
  readonly seats?: readonly string[];
  /** Defaults to `invite` server-side. */
  readonly joinPolicy?: JoinPolicy;
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

@Injectable({ providedIn: 'root' })
export class MatchRestClientService {
  private readonly http = inject(HttpClient);

  /** Reactive leaderboard signal. Null until first fetch. */
  readonly leaderboard = signal<LeaderboardResponse | null>(null);

  /** Reactive game summary signal. Null until first fetch. */
  readonly gameSummary = signal<GameSummary | null>(null);

  /**
   * Why the most recent summary/leaderboard read failed, or null when the last
   * read succeeded. `not-found` = the match does not exist (HTTP 404);
   * `unreachable` = network error / 5xx. The previous data is retained either
   * way; this lets the view tell the user instead of silently going stale.
   */
  readonly loadError = signal<'not-found' | 'unreachable' | null>(null);

  /** Bumped by reset() so a response for a match we left is discarded. */
  private epoch = 0;

  private noteFailure(err: unknown): void {
    const status = err instanceof HttpErrorResponse ? err.status : 0;
    this.loadError.set(status === 404 ? 'not-found' : 'unreachable');
  }

  /**
   * Fetch the game summary and update the signal.
   * Safe to call periodically; result replaces the previous value.
   */
  async fetchGameSummary(gameId: string): Promise<void> {
    const epoch = this.epoch;
    try {
      const summary = await firstValueFrom(
        this.http.get<GameSummary>(`/api/games/${encodeURIComponent(gameId)}`),
      );
      if (epoch !== this.epoch) return;
      this.gameSummary.set(summary);
      this.loadError.set(null);
    } catch (err) {
      // Previous value retained; the failure is surfaced through loadError.
      if (epoch === this.epoch) this.noteFailure(err);
    }
  }

  /**
   * Fetch the leaderboard for a game and update the signal.
   * Safe to call after every tick heartbeat.
   */
  async fetchLeaderboard(gameId: string): Promise<void> {
    const epoch = this.epoch;
    try {
      const lb = await firstValueFrom(
        this.http.get<LeaderboardResponse>(`/api/games/${encodeURIComponent(gameId)}/leaderboard`),
      );
      if (epoch !== this.epoch) return;
      if (lb && Array.isArray(lb.entries)) {
        this.leaderboard.set(lb);
      }
    } catch (err) {
      if (epoch === this.epoch) this.noteFailure(err);
    }
  }

  /**
   * Fetch a page of public events for replay/back-fill.
   * Does NOT update a store signal; returns the page for the caller to handle.
   */
  async fetchEvents(gameId: string, fromTick = 0, limit = 200): Promise<EventsPage> {
    const url =
      `/api/games/${encodeURIComponent(gameId)}/events` + `?fromTick=${fromTick}&limit=${limit}`;
    return firstValueFrom(this.http.get<EventsPage>(url));
  }

  /**
   * Fetch the list of all known matches (E11-07 — demo discovery).
   * Returns the raw array for the caller to inspect; throws on network error so the
   * caller can show a retry UI.
   */
  async fetchGameList(): Promise<readonly GameSummary[]> {
    const list = await firstValueFrom(this.http.get<GameSummary[]>('/api/games'));
    return Array.isArray(list) ? list : [];
  }

  /**
   * Create a new match (POST /api/games, E6-01).
   * All fields are optional; omitting them lets the backend apply sensible defaults
   * (2 scripted factions, small-default balance profile, service-derived seed).
   * Returns the created match (status: CREATED) — with its `joinCode` when the
   * policy is `invite`; the code is shown to the creator, never stored client-side.
   */
  async createGame(request: CreateGameRequest = {}): Promise<CreatedGame> {
    return firstValueFrom(this.http.post<CreatedGame>('/api/games', request));
  }

  /** GET /api/games/{id}/access — what the caller may do with this match. */
  async fetchAccess(gameId: string): Promise<MatchAccess> {
    return firstValueFrom(
      this.http.get<MatchAccess>(`/api/games/${encodeURIComponent(gameId)}/access`),
    );
  }

  /**
   * Start a CREATED match (POST /api/games/{gameId}/start, E6-01). Creator or
   * operator only (401/403 otherwise), like pause and resume.
   * Drives CREATED→LOBBY→RUNNING; an illegal transition (e.g. already running) throws
   * an HTTP 409 which the caller should surface.
   */
  async startGame(gameId: string): Promise<GameSummary> {
    return firstValueFrom(
      this.http.post<GameSummary>(`/api/games/${encodeURIComponent(gameId)}/start`, null),
    );
  }

  /** POST /api/games/{id}/pause — creator or operator only (401/403 otherwise). */
  async pauseGame(gameId: string): Promise<GameSummary> {
    return firstValueFrom(
      this.http.post<GameSummary>(`/api/games/${encodeURIComponent(gameId)}/pause`, null),
    );
  }

  /** POST /api/games/{id}/resume — creator or operator only. */
  async resumeGame(gameId: string): Promise<GameSummary> {
    return firstValueFrom(
      this.http.post<GameSummary>(`/api/games/${encodeURIComponent(gameId)}/resume`, null),
    );
  }

  /** GET /api/games/{id}/factions — the public seat roster (names, tints, scores). */
  async fetchFactions(gameId: string): Promise<readonly FactionRow[]> {
    const rows = await firstValueFrom(
      this.http.get<FactionRow[]>(`/api/games/${encodeURIComponent(gameId)}/factions`),
    );
    return Array.isArray(rows) ? rows : [];
  }

  /**
   * GET /api/galaxy/{gameId}/overlay — full public snapshot of the bounded
   * active-system set over the whole galaxy square (never the catalog).
   */
  async fetchOverlay(gameId: string, rMax = OVERLAY_WHOLE_GALAXY): Promise<OverlayResyncDto> {
    const bbox = encodeURIComponent(`${-rMax},${-rMax},${rMax},${rMax}`);
    return firstValueFrom(
      this.http.get<OverlayResyncDto>(
        `/api/galaxy/${encodeURIComponent(gameId)}/overlay?bbox=${bbox}&sinceTick=0`,
      ),
    );
  }

  /**
   * GET /api/games/{id}/state — the strictly public SpectatorView (reputations,
   * faction identities and the `victory` block). Returned untyped: the
   * VictoryStore parses the part the UI uses.
   */
  async fetchSpectatorState(gameId: string): Promise<Record<string, unknown>> {
    const dto = await firstValueFrom(
      this.http.get<unknown>(`/api/games/${encodeURIComponent(gameId)}/state`),
    );
    return typeof dto === 'object' && dto !== null ? (dto as Record<string, unknown>) : {};
  }

  /** GET /api/system/llm — is the configured LLM provider reachable? */
  async fetchLlmStatus(): Promise<LlmStatus> {
    return firstValueFrom(this.http.get<LlmStatus>('/api/system/llm'));
  }

  /**
   * GET /api/games/{id}/state?requester={seatId} — the caller's own fog-filtered
   * WorldView (401/403 unless the caller owns that seat). Returned raw; the
   * OwnerViewStore parses it.
   */
  async fetchOwnerView(gameId: string, seatId: string): Promise<unknown> {
    return firstValueFrom(
      this.http.get<unknown>(
        `/api/games/${encodeURIComponent(gameId)}/state?requester=${encodeURIComponent(seatId)}`,
      ),
    );
  }

  /** GET /api/galaxy/{seed}/system/{starId} — immutable, cacheable detail. */
  async fetchSystemDetail(gameSeed: string | number, starId: string): Promise<SystemDetail> {
    return firstValueFrom(
      this.http.get<SystemDetail>(
        `/api/galaxy/${encodeURIComponent(String(gameSeed))}/system/${encodeURIComponent(starId)}`,
      ),
    );
  }

  /** Reset signals (used in tests / when navigating away). */
  reset(): void {
    this.epoch++;
    this.loadError.set(null);
    this.leaderboard.set(null);
    this.gameSummary.set(null);
  }
}
