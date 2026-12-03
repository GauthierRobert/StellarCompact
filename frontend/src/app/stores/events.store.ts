import { computed, Injectable, signal } from '@angular/core';

/**
 * Events store — append-only list of PublicEvents received over the STOMP socket.
 *
 * Wire shape matches `/topic/games/{gameId}/events` in websocket-protocol.md.
 * The store is display-only; it never mutates game state.
 * Transport (E7-03) will call appendEvents() per STOMP message.
 */

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * The closed set of public event types — wire discriminator from the backend
 * (websocket-protocol.md "Public event kinds"; 17 kinds: 13 since E12-04 plus the
 * four that came with routes, trade, terraforming and victory holds).
 */
export type PublicEventType =
  | 'WarDeclared'
  | 'TreatySigned'
  | 'TreatyBroken'
  | 'AllianceFormed'
  | 'SystemCaptured'
  | 'BattleResolved'
  | 'RouteEstablished'
  | 'RouteRaided'
  | 'FactionEliminated'
  | 'VictoryAchieved'
  | 'ColonyFounded'
  | 'FirstContact'
  | 'TechUnlocked'
  | 'RouteBlockaded'
  | 'TradeCompleted'
  | 'PlanetTerraformed'
  | 'VictoryImminent';

/**
 * Public event as held by the store. The wire payload is
 * `{ type, parties[], systemId?, tick }` (+ `seq` on the REST log/replay);
 * `systemId` is a JSON number on the wire and is normalised to a string here.
 */
export interface PublicEvent {
  /** Wire discriminator. */
  readonly type: PublicEventType;
  /** Faction IDs involved. */
  readonly parties: readonly string[];
  /** System ID the event concerns, or undefined for faction-scoped events. */
  readonly systemId?: string;
  /** Tick number on which the event occurred. */
  readonly tick: number;
  /** Position within the tick (REST event log / replay only; absent on the socket). */
  readonly seq?: number;
}

/**
 * Tick heartbeat from `/topic/games/{gameId}/ticks`:
 * `{ tick, status, startedAt }` where `status` is the match lifecycle status and
 * `startedAt` a server wall-clock millis stamp (latency display only).
 */
export interface TickEvent {
  readonly tick: number;
  readonly status: string;
  readonly startedAt: number;
}

/** Longest identifier we will keep from an (untrusted) wire payload. */
const MAX_ID_LENGTH = 96;
/** Most parties we will keep from a single (untrusted) event. */
const MAX_PARTIES = 16;

function boundedId(v: unknown): string | null {
  if (typeof v === 'number' && Number.isFinite(v)) {
    return String(v);
  }
  if (typeof v === 'string' && v.length > 0) {
    return v.length > MAX_ID_LENGTH ? v.slice(0, MAX_ID_LENGTH) : v;
  }
  return null;
}

/**
 * Validate + normalise an untrusted event payload (socket frame, REST log row or
 * replay frame row). Returns null when it is not a usable event. Identifier
 * strings are length-bounded: this text ends up in the DOM (always through
 * Angular interpolation, never innerHTML) and in @for track keys.
 */
export function normalizePublicEvent(raw: unknown): PublicEvent | null {
  if (typeof raw !== 'object' || raw === null) {
    return null;
  }
  const r = raw as Record<string, unknown>;
  const type = boundedId(r['type']);
  const tick = r['tick'];
  if (type === null || typeof tick !== 'number' || !Number.isFinite(tick)) {
    return null;
  }
  const parties: string[] = [];
  if (Array.isArray(r['parties'])) {
    for (const p of r['parties']) {
      const id = boundedId(p);
      if (id !== null && parties.length < MAX_PARTIES) {
        parties.push(id);
      }
    }
  }
  const systemId = boundedId(r['systemId']);
  const seq = r['seq'];
  return {
    // Unknown kinds are kept (rendered with a generic label), never dropped:
    // events are the public record.
    type: type as PublicEventType,
    parties,
    tick,
    ...(systemId !== null ? { systemId } : {}),
    ...(typeof seq === 'number' && Number.isFinite(seq) ? { seq } : {}),
  };
}

/** Validate + normalise an untrusted tick heartbeat. Null when unusable. */
export function normalizeTickEvent(raw: unknown): TickEvent | null {
  if (typeof raw !== 'object' || raw === null) {
    return null;
  }
  const r = raw as Record<string, unknown>;
  const tick = r['tick'];
  if (typeof tick !== 'number' || !Number.isFinite(tick)) {
    return null;
  }
  const status = r['status'];
  const startedAt = Number(r['startedAt']);
  return {
    tick,
    status: typeof status === 'string' ? status.slice(0, 32) : '',
    startedAt: Number.isFinite(startedAt) ? startedAt : 0,
  };
}

/**
 * Stable identity of an event for de-duplication and `@for` tracking. Built
 * from every wire field except `seq` (the socket payload has none, the REST log
 * does — the same event must collapse across both sources).
 */
export function eventKey(e: PublicEvent): string {
  return `${e.tick}:${e.type}:${e.parties.join(',')}:${e.systemId ?? ''}`;
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

/** Maximum number of events kept in memory (ring-buffer eviction). */
const MAX_EVENTS = 500;

@Injectable({ providedIn: 'root' })
export class EventsStore {
  private readonly _events = signal<readonly PublicEvent[]>([]);
  private readonly _latestTick = signal<TickEvent | null>(null);
  /** Keys of the events currently held — O(1) de-duplication per append. */
  private keys = new Set<string>();

  // ---- public read-only ----

  /** Full ordered event log (oldest first). */
  readonly events = this._events.asReadonly();

  /** Most-recently received tick event. */
  readonly latestTick = this._latestTick.asReadonly();

  /** The 20 most recent events (newest first) — for the HUD event feed panel. */
  readonly recentEvents = computed<readonly PublicEvent[]>(() =>
    this._events().slice(-20).reverse(),
  );

  /** The newest `limit` events, newest first (bounded DOM for timelines). */
  newest(limit: number): readonly PublicEvent[] {
    return this._events().slice(-limit).reverse();
  }

  /** Events involving a specific faction, newest first. */
  eventsForFaction(factionId: string): readonly PublicEvent[] {
    return [...this._events()].filter((e) => e.parties.includes(factionId)).reverse();
  }

  /** Events of a specific type (newest first). */
  eventsOfType(type: PublicEventType): readonly PublicEvent[] {
    return [...this._events()].filter((e) => e.type === type).reverse();
  }

  /** Count of events per type — useful for stats panels. */
  readonly eventCounts = computed<Readonly<Record<PublicEventType, number>>>(() => {
    const counts: Record<string, number> = {};
    for (const e of this._events()) {
      counts[e.type] = (counts[e.type] ?? 0) + 1;
    }
    return counts as Readonly<Record<PublicEventType, number>>;
  });

  // ---- mutators ----

  /**
   * Append one or more public events received from the STOMP socket.
   * Events are deduplicated by (tick, type, parties[0]) to guard against
   * reconnect-resync double-delivery. Oldest events are evicted past MAX_EVENTS.
   */
  appendEvents(incoming: readonly PublicEvent[]): void {
    if (incoming.length === 0) return;
    const current = this._events();
    // Dedup against existing events AND within the incoming batch itself —
    // duplicate keys would break @for tracking (NG0955) downstream.
    const toAdd: PublicEvent[] = [];
    for (const e of incoming) {
      const k = eventKey(e);
      if (this.keys.has(k)) continue;
      this.keys.add(k);
      toAdd.push(e);
    }
    if (toAdd.length === 0) return;

    const merged = [...current, ...toAdd];
    // Live events arrive in tick order, so the common case is a pure append.
    // Only a back-fill (REST resync after reconnect) needs the (stable) sort.
    let ordered = true;
    for (let i = Math.max(1, current.length); i < merged.length; i++) {
      if (compareEvents(merged[i - 1], merged[i]) > 0) {
        ordered = false;
        break;
      }
    }
    if (!ordered) {
      merged.sort(compareEvents);
    }
    if (merged.length > MAX_EVENTS) {
      const evicted = merged.splice(0, merged.length - MAX_EVENTS);
      for (const e of evicted) {
        this.keys.delete(eventKey(e));
      }
    }
    this._events.set(merged);
  }

  /**
   * Update the latest tick event (from `/topic/games/{gameId}/ticks`).
   */
  applyTick(tick: TickEvent): void {
    this._latestTick.set(tick);
  }

  /** Clear all events (used in tests / game-reset). */
  reset(): void {
    this._events.set([]);
    this._latestTick.set(null);
    this.keys = new Set();
  }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Chronological order: tick, then in-tick sequence when both carry one. */
function compareEvents(a: PublicEvent, b: PublicEvent): number {
  if (a.tick !== b.tick) return a.tick - b.tick;
  if (a.seq !== undefined && b.seq !== undefined) return a.seq - b.seq;
  return 0;
}
