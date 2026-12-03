import { computed, Injectable, signal } from '@angular/core';

/**
 * Owner-only WorldView (docs/specs/agent-io-schema.md §7a) — the fog-filtered
 * perception the server sends to the verified owner of a seat, over
 * `/user/queue/faction/{seatId}/view` and `GET /api/games/{id}/state?requester=`.
 *
 * This store is the single typed home of that payload for the UI. It parses
 * defensively (the client is untrusted AND the schema is additive), keeps the
 * previous tick's view so per-tick deltas are computed from two REAL
 * consecutive views (never invented), and accumulates the once-delivered inbox
 * into a bounded history. It never derives or guesses hidden state.
 */

export const RESOURCE_KEYS = ['energy', 'minerals', 'food', 'tech', 'influence'] as const;
export type ResourceKey = (typeof RESOURCE_KEYS)[number];
export type Stockpiles = Readonly<Record<ResourceKey, number>>;

export interface OwnedPlanetView {
  readonly id: string;
  readonly slotsTotal: number;
  readonly freeSlots: number;
}
export interface OwnSystemView {
  readonly id: string;
  readonly ownedPlanets: readonly OwnedPlanetView[];
  readonly hasShipyard: boolean;
  readonly hasActiveShipyard: boolean;
  readonly laneNeighbours: readonly string[];
}
export interface OwnFleetView {
  readonly id: string;
  readonly location: string | null;
  readonly enRoute: boolean;
  readonly stance: string;
  readonly totalShips: number;
  readonly idle: boolean;
  readonly laneNeighbours: readonly string[];
}
export interface NeighbourView {
  readonly systemId: string;
  readonly owner: string | null;
  readonly roughStrength: number;
  readonly lastSeenTick: number;
  readonly colonisable: boolean;
}
export interface TreatyView {
  readonly id: string;
  readonly type: string;
  readonly parties: readonly string[];
  readonly status: string;
}
export interface OfferView {
  readonly id: string;
  readonly from: string;
  readonly expiresTick: number | null;
}
export interface InboxMessage {
  readonly from: string;
  readonly text: string;
  readonly tick: number;
}
export interface ReputationEntry {
  readonly factionId: string;
  readonly reputation: number;
}
export interface OwnerView {
  readonly tick: number;
  readonly self: {
    readonly id: string;
    readonly name: string;
    readonly reputation: number;
    readonly stockpiles: Stockpiles;
    readonly techKnown: readonly string[];
    readonly techResearching: readonly string[];
  };
  readonly ownSystems: readonly OwnSystemView[];
  readonly ownFleets: readonly OwnFleetView[];
  readonly neighbours: readonly NeighbourView[];
  readonly treaties: readonly TreatyView[];
  readonly reputations: readonly ReputationEntry[];
  readonly pendingOffers: readonly OfferView[];
  readonly inbox: readonly InboxMessage[];
  readonly atWarWith: readonly string[];
}

export interface EmpireTotals {
  readonly systems: number;
  readonly planets: number;
  readonly slotsTotal: number;
  readonly slotsUsed: number;
  readonly fleets: number;
  readonly ships: number;
  readonly shipyards: number;
}

/** Bounded inbox history (messages are delivered exactly once per tick). */
export const INBOX_HISTORY_MAX = 50;

const num = (v: unknown, d = 0): number => (typeof v === 'number' && Number.isFinite(v) ? v : d);
const str = (v: unknown, d = ''): string => (typeof v === 'string' ? v.slice(0, 2000) : d);
const arr = (v: unknown): readonly unknown[] => (Array.isArray(v) ? v : []);
const obj = (v: unknown): Record<string, unknown> =>
  typeof v === 'object' && v !== null ? (v as Record<string, unknown>) : {};
const strs = (v: unknown): string[] => arr(v).filter((x): x is string => typeof x === 'string');

/** Parse an untrusted WorldView payload; null when it is not one. */
export function normalizeOwnerView(raw: unknown): OwnerView | null {
  const r = obj(raw);
  if (typeof r['tick'] !== 'number' || typeof r['self'] !== 'object' || r['self'] === null) {
    return null;
  }
  const self = obj(r['self']);
  const sp = obj(self['stockpiles']);
  return {
    tick: num(r['tick']),
    self: {
      id: str(self['id']),
      name: str(self['name'], str(self['id'])),
      reputation: num(self['reputation']),
      stockpiles: {
        energy: num(sp['energy']),
        minerals: num(sp['minerals']),
        food: num(sp['food']),
        tech: num(sp['tech']),
        influence: num(sp['influence']),
      },
      techKnown: strs(self['techKnown']),
      techResearching: strs(self['techResearching']),
    },
    ownSystems: arr(r['ownSystems']).map((s) => {
      const o = obj(s);
      return {
        id: str(o['id']),
        ownedPlanets: arr(o['ownedPlanets']).map((p) => {
          const q = obj(p);
          return {
            id: str(q['id']),
            slotsTotal: num(q['slotsTotal']),
            freeSlots: num(q['freeSlots']),
          };
        }),
        hasShipyard: o['hasShipyard'] === true,
        hasActiveShipyard: o['hasActiveShipyard'] === true,
        laneNeighbours: strs(o['laneNeighbours']),
      };
    }),
    ownFleets: arr(r['ownFleets']).map((f) => {
      const o = obj(f);
      return {
        id: str(o['id']),
        location: typeof o['location'] === 'string' ? o['location'] : null,
        enRoute: o['enRoute'] === true,
        stance: str(o['stance'], 'BALANCED'),
        totalShips: num(o['totalShips']),
        idle: o['idle'] === true,
        laneNeighbours: strs(o['laneNeighbours']),
      };
    }),
    neighbours: arr(r['neighbours']).map((n) => {
      const o = obj(n);
      return {
        systemId: str(o['systemId']),
        owner: typeof o['owner'] === 'string' ? o['owner'] : null,
        roughStrength: num(o['roughStrength']),
        lastSeenTick: num(o['lastSeenTick']),
        colonisable: o['colonisable'] === true,
      };
    }),
    treaties: arr(r['treaties']).map((t) => {
      const o = obj(t);
      return {
        id: str(o['id']),
        type: str(o['type']),
        parties: strs(o['parties']),
        status: str(o['status']),
      };
    }),
    reputations: arr(r['reputations']).map((e) => {
      const o = obj(e);
      return { factionId: str(o['factionId']), reputation: num(o['reputation']) };
    }),
    pendingOffers: arr(r['pendingOffers']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        from: str(o['from']),
        expiresTick: typeof o['expiresTick'] === 'number' ? o['expiresTick'] : null,
      };
    }),
    inbox: arr(r['inbox']).map((e) => {
      const o = obj(e);
      return { from: str(o['from']), text: str(o['text']), tick: num(o['tick'], num(r['tick'])) };
    }),
    atWarWith: strs(r['atWarWith']),
  };
}

@Injectable({ providedIn: 'root' })
export class OwnerViewStore {
  private readonly _view = signal<OwnerView | null>(null);
  private readonly _prev = signal<OwnerView | null>(null);
  private readonly _inbox = signal<readonly InboxMessage[]>([]);

  /** Latest owner view, or null when the user owns no seat / none arrived yet. */
  readonly view = this._view.asReadonly();
  /** Newest-first bounded history of every inbox message seen this session. */
  readonly inboxHistory = this._inbox.asReadonly();
  readonly hasView = computed(() => this._view() !== null);

  /**
   * Per-tick change of each stockpile, from the two most recent views.
   * Null until two views with different ticks have been seen.
   */
  readonly deltas = computed<Stockpiles | null>(() => {
    const cur = this._view();
    const prev = this._prev();
    if (!cur || !prev || cur.tick <= prev.tick) return null;
    const span = cur.tick - prev.tick;
    const out = {} as Record<ResourceKey, number>;
    for (const k of RESOURCE_KEYS) {
      out[k] = (cur.self.stockpiles[k] - prev.self.stockpiles[k]) / span;
    }
    return out;
  });

  readonly totals = computed<EmpireTotals>(() => {
    const v = this._view();
    const t = { systems: 0, planets: 0, slotsTotal: 0, slotsUsed: 0, fleets: 0, ships: 0, shipyards: 0 };
    if (!v) return t;
    t.systems = v.ownSystems.length;
    for (const s of v.ownSystems) {
      if (s.hasActiveShipyard) t.shipyards++;
      for (const p of s.ownedPlanets) {
        t.planets++;
        t.slotsTotal += p.slotsTotal;
        t.slotsUsed += Math.max(0, p.slotsTotal - p.freeSlots);
      }
    }
    t.fleets = v.ownFleets.length;
    for (const f of v.ownFleets) t.ships += f.totalShips;
    return t;
  });

  /** Apply a raw WorldView payload. Out-of-order (older) views are ignored. */
  apply(raw: unknown): void {
    const next = normalizeOwnerView(raw);
    if (!next) return;
    const cur = this._view();
    if (cur && next.tick < cur.tick) return;
    if (cur && next.tick === cur.tick) {
      this._view.set(next);
      return;
    }
    this._prev.set(cur);
    this._view.set(next);
    if (next.inbox.length > 0) {
      this._inbox.update((h) => [...next.inbox].reverse().concat(h).slice(0, INBOX_HISTORY_MAX));
    }
  }

  reset(): void {
    this._view.set(null);
    this._prev.set(null);
    this._inbox.set([]);
  }
}
