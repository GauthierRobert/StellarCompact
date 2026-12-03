import { Injectable, InjectionToken, inject } from '@angular/core';
import { HttpClient, HttpHeaders, HttpErrorResponse } from '@angular/common/http';
import { firstValueFrom } from 'rxjs';
import { displayNameMessage, displayNameProblem, type DisplayNameCode } from '../util/display-name';

// ---------------------------------------------------------------------------
// Dev owner-token injection token — stand-in until session auth lands.
// Override in tests or app config with a real token value.
// ---------------------------------------------------------------------------

export const OWNER_TOKEN = new InjectionToken<string>('OWNER_TOKEN', {
  providedIn: 'root',
  factory: () => '',
});

// ---------------------------------------------------------------------------
// Contract types — mirror the E6-02 backend DTOs exactly
// ---------------------------------------------------------------------------

/** Model tier enum — orchestration routing only, never a vendor name. */
export type ModelTier = 'SMALL' | 'MEDIUM' | 'LARGE';

/** Body for POST /api/games/{gameId}/factions */
export interface CreateFactionRequest {
  /** One of personaPreset or customPersona must be provided. */
  personaPreset?: string;
  customPersona?: string;
  goals: string[];
  hardConstraints: string[];
  modelTier: ModelTier;
  /**
   * The Sovereign's display name: a string sets it, `null` clears it (back to
   * `Sovereign-N`), absent leaves it alone. Only writable before the match
   * first starts.
   */
  displayName?: string | null;
}

/** Response from POST /api/games/{gameId}/factions */
export interface AttachFactionResponse {
  factionId: string;
  gameId: string;
  seatId: string;
  /** The name the seat is shown under (display name, else `Sovereign-N`). */
  name?: string;
  /** The owner's display name as stored (normalised); `null` when unset. */
  displayName?: string | null;
}

/** Full / redacted view from GET /api/factions/{factionId} */
export interface FactionConfigView {
  factionId: string;
  gameId: string;
  seatId: string;
  configured: boolean;
  /** true when the requester is the registered owner. */
  owner: boolean;
  /** Public: the name the seat is shown under. Untrusted text — render as text only. */
  name?: string;
  /** Public: the owner's display name; `null` while the seat uses its default. */
  displayName?: string | null;
  /** null when redacted */
  persona: string | null;
  goals: string[];
  hardConstraints: string[];
  /** null when redacted */
  modelTier: ModelTier | null;
}

/** Body for PATCH /api/factions/{factionId} */
export interface UpdateDirectivesRequest {
  goals?: string[];
  hardConstraints?: string[];
  modelTier?: ModelTier;
  customPersona?: string;
  /** A string sets the display name, `null` clears it; only before the first start. */
  displayName?: string | null;
}

/** The server refused a display name (`400`/`409` with a `displayName:` detail). */
export class DisplayNameException extends Error {
  constructor(readonly code: DisplayNameCode) {
    super(displayNameMessage(code));
    this.name = 'DisplayNameException';
  }
}

/** Structured error for the lifecycle gate (409): frozen from first start to conclusion. */
export class DirectivesLockedException extends Error {
  constructor() {
    super('Faction directives are locked from the first start until the match concludes.');
    this.name = 'DirectivesLockedException';
  }
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/**
 * Faction config service — thin HTTP wrapper around the E6-02 faction config
 * REST surface.
 *
 *   POST /api/games/{gameId}/factions   → attach/create Sovereign config
 *   GET  /api/factions/{factionId}      → read config view (owner-sensitive)
 *   PATCH /api/factions/{factionId}     → update standing directives
 *
 * The `X-Owner-Token` dev header is injected from the OWNER_TOKEN token so it
 * can be overridden per-environment without code changes (principle 4).
 * Owner identity is resolved server-side from this header (or real auth later).
 */
@Injectable({ providedIn: 'root' })
export class FactionConfigService {
  private readonly http = inject(HttpClient);
  private readonly ownerToken = inject(OWNER_TOKEN);

  private get headers(): HttpHeaders {
    let h = new HttpHeaders({ 'Content-Type': 'application/json' });
    if (this.ownerToken) {
      h = h.set('X-Owner-Token', this.ownerToken);
    }
    return h;
  }

  /**
   * Attach a Sovereign config to the first free seat in the given game — only
   * possible before the match first starts. An `invite` match needs its
   * `joinCode` unless the caller created it (403 otherwise).
   * Returns 201 AttachFactionResponse on success.
   */
  async attach(
    gameId: string,
    body: CreateFactionRequest,
    joinCode?: string,
  ): Promise<AttachFactionResponse> {
    const code = joinCode?.trim();
    return firstValueFrom(
      this.http.post<AttachFactionResponse>(
        `/api/games/${encodePathSegment(gameId)}/factions`,
        code ? { ...body, joinCode: code } : body,
        { headers: this.headers },
      ),
    );
  }

  /**
   * Read the faction config view for a given factionId.
   * Returns the full view when the requester is the owner; otherwise returns
   * the public identity only (persona/goals/constraints/tier are redacted).
   */
  async getConfig(factionId: string): Promise<FactionConfigView> {
    return firstValueFrom(
      this.http.get<FactionConfigView>(`/api/factions/${encodePathSegment(factionId)}`, {
        headers: this.headers,
      }),
    );
  }

  /**
   * Update standing directives for a faction (before the first start, or once
   * the match has concluded). Throws DirectivesLockedException on 409, and
   * DisplayNameException when the server refuses the `displayName`.
   * Throws on 403 when the requester is not the owner.
   */
  async updateDirectives(
    factionId: string,
    body: UpdateDirectivesRequest,
  ): Promise<FactionConfigView> {
    try {
      return await firstValueFrom(
        this.http.patch<FactionConfigView>(`/api/factions/${encodePathSegment(factionId)}`, body, {
          headers: this.headers,
        }),
      );
    } catch (err) {
      const name = displayNameProblem(err);
      if (name) throw new DisplayNameException(name);
      if (err instanceof HttpErrorResponse && err.status === 409) {
        throw new DirectivesLockedException();
      }
      throw err;
    }
  }
}

/**
 * Percent-encode a value for use as ONE URL path segment (so a `/`, `?` or `#`
 * typed into a form cannot re-route the request), keeping `:` literal — it is
 * legal in a path segment and is the documented `gameId:seatId` handle form.
 */
export function encodePathSegment(value: string): string {
  return encodeURIComponent(value).replace(/%3A/gi, ':');
}
