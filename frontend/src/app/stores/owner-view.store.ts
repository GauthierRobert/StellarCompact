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
  /** Biome name (`TERRAN`, `ARID`…); null from a server that predates it. */
  readonly biome: string | null;
  /** The planet carries a Terraformer (in any build status). */
  readonly hasTerraformer: boolean;
  /** A `Terraform` order would be accepted right now (cost aside). */
  readonly terraformReady: boolean;
  /** The biome the next terraform step yields; null at the top of the ladder. */
  readonly terraformsTo: string | null;
}
/** One building type of a system with how many it carries (any build status). */
export interface BuildingCount {
  readonly kind: string;
  readonly count: number;
}
export interface OwnSystemView {
  readonly id: string;
  readonly ownedPlanets: readonly OwnedPlanetView[];
  readonly hasShipyard: boolean;
  readonly hasActiveShipyard: boolean;
  readonly laneNeighbours: readonly string[];
  /** Buildings of the system by type, sorted by type name. Empty when none. */
  readonly buildings: readonly BuildingCount[];
}
export interface OwnFleetView {
  readonly id: string;
  readonly location: string | null;
  readonly enRoute: boolean;
  readonly stance: string;
  readonly totalShips: number;
  readonly idle: boolean;
  readonly laneNeighbours: readonly string[];
  /** The fleet has the striking power to capture a system. */
  readonly canCapture: boolean;
  /** The fleet's attack power (0 for unarmed hulls). */
  readonly strength: number;
}
/** A hull in one of the owner's shipyard queues. */
export interface ShipBuildView {
  readonly id: string;
  readonly system: string;
  readonly shipSpec: string;
  /** Ticks until it launches; 0 = docked, waiting for a fleet slot. */
  readonly remainingTicks: number;
}
/** One of the owner's own routes. */
export interface OwnRouteView {
  readonly id: string;
  readonly systemA: string;
  readonly systemB: string;
  /** `ACTIVE` | `BLOCKADED` | `SUSPENDED`. */
  readonly status: string;
  readonly volume: number;
}
/** An enemy route one of the owner's fleets can strike. */
export interface SightedRouteView {
  readonly id: string;
  readonly owner: string;
  readonly at: string;
  readonly status: string;
  readonly viaFleet: string;
  /** Raided recently: a raid ordered now would take nothing. */
  readonly escorted: boolean;
}
/** A directed trade offer the owner made or received, with both legs. */
export interface TradeOfferView {
  readonly id: string;
  readonly from: string;
  readonly to: string;
  readonly give: Stockpiles;
  readonly receive: Stockpiles;
  readonly expiresTick: number | null;
}
/** One of the owner's resting market orders. */
export interface MarketOrderView {
  readonly id: string;
  readonly hub: string;
  /** `BUY` | `SELL`. */
  readonly side: string;
  readonly resource: string;
  readonly quantity: number;
  readonly price: number;
  readonly expiresTick: number | null;
}
/** A running victory hold (public knowledge). */
export interface VictoryHoldView {
  /** `CONDITION` (primary) | `ALTERNATE` | `INFLUENCE_TOP` (the Influence lead). */
  readonly kind: string;
  readonly holders: readonly string[];
  readonly sinceTick: number;
  /** The condition the hold is about; '' when the server did not say. */
  readonly condition: string;
  /** Ticks the hold must reach to win; null when the server did not say. */
  readonly requiredTicks: number | null;
}
/** The alternate victory condition: a second way to win. */
export interface VictoryAlternateView {
  readonly condition: string;
  readonly holdTicks: number;
  readonly thresholds: Readonly<Record<string, number>>;
}
/** The part of the `rules` price list the UI shows; null without a profile. */
export interface RulesView {
  readonly victoryCondition: string;
  readonly victoryHoldTicks: number;
  readonly victoryThresholds: Readonly<Record<string, number>>;
  /** The second condition that also wins; null when the match has one way to win. */
  readonly victoryAlternate: VictoryAlternateView | null;
  readonly hardTickLimit: number;
  readonly shipQueuePerSystem: number;
  readonly fleetSlotsFree: number;
  readonly routeSlotsFree: number;
  readonly offerSlotsFree: number;
  readonly orderSlotsFree: number;
  readonly marketCurrency: string;
}
export interface NeighbourView {
  readonly systemId: string;
  readonly owner: string | null;
  readonly roughStrength: number;
  readonly lastSeenTick: number;
  readonly colonisable: boolean;
  /** The owner has surveyed the system itself (an `Explore` would be rejected). */
  readonly surveyed: boolean;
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
  readonly shipBuilds: readonly ShipBuildView[];
  readonly routes: readonly OwnRouteView[];
  readonly sightedRoutes: readonly SightedRouteView[];
  readonly tradeOffers: readonly TradeOfferView[];
  readonly orders: readonly MarketOrderView[];
  readonly tradeHubs: readonly string[];
  readonly victoryHolds: readonly VictoryHoldView[];
  readonly rules: RulesView | null;
}

export interface EmpireTotals {
  readonly systems: number;
  readonly planets: number;
  readonly slotsTotal: number;
  readonly slotsUsed: number;
  readonly fleets: number;
  readonly ships: number;
  readonly shipyards: number;
  /** Hulls in the shipyard queues. */
  readonly shipsBuilding: number;
  /** The owner's own routes. */
  readonly routes: number;
}

/** Terraform state of an owned planet in words; null when it has no Terraformer. */
export interface TerraformState {
  readonly label: string;
  /** A `Terraform` order would be accepted now. */
  readonly ready: boolean;
}

/** Title-case a wire enum constant for display: `TERRAN` → "Terran". */
const title = (token: string): string => {
  const words = token.replace(/[_-]+/g, ' ').trim().toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
};

/**
 * What the WorldView says about terraforming on a planet. It never guesses a
 * step in progress: the view only reports whether an order is legal now and
 * which biome the next step yields.
 */
export function terraformState(p: OwnedPlanetView): TerraformState | null {
  if (!p.hasTerraformer) return null;
  if (p.terraformsTo === null) return { label: 'Fully terraformed', ready: false };
  const next = title(p.terraformsTo);
  return p.terraformReady
    ? { label: `Ready · next ${next}`, ready: true }
    : { label: `Busy · next ${next}`, ready: false };
}

/** A system's buildings as "Mine ×2 · Shipyard"; '' when it has none. */
export function buildingsText(buildings: readonly BuildingCount[]): string {
  return buildings.map((b) => (b.count > 1 ? `${title(b.kind)} ×${b.count}` : title(b.kind))).join(' · ');
}

/** Bounded inbox history (messages are delivered exactly once per tick). */
export const INBOX_HISTORY_MAX = 50;

const num = (v: unknown, d = 0): number => (typeof v === 'number' && Number.isFinite(v) ? v : d);
const str = (v: unknown, d = ''): string => (typeof v === 'string' ? v.slice(0, 2000) : d);
const arr = (v: unknown): readonly unknown[] => (Array.isArray(v) ? v : []);
const obj = (v: unknown): Record<string, unknown> =>
  typeof v === 'object' && v !== null ? (v as Record<string, unknown>) : {};
const strs = (v: unknown): string[] => arr(v).filter((x): x is string => typeof x === 'string');
const strOrNull = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v.slice(0, 200) : null);
const numOrNull = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);
/** Most rows kept from any one appended list (the payload is untrusted). */
const LIST_MAX = 500;
const rows = (v: unknown): readonly unknown[] => arr(v).slice(0, LIST_MAX);
const bundle = (v: unknown): Stockpiles => {
  const o = obj(v);
  return {
    energy: num(o['energy']),
    minerals: num(o['minerals']),
    food: num(o['food']),
    tech: num(o['tech']),
    influence: num(o['influence']),
  };
};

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
            biome: strOrNull(q['biome']),
            hasTerraformer: q['hasTerraformer'] === true,
            terraformReady: q['terraformReady'] === true,
            terraformsTo: strOrNull(q['terraformsTo']),
          };
        }),
        hasShipyard: o['hasShipyard'] === true,
        hasActiveShipyard: o['hasActiveShipyard'] === true,
        laneNeighbours: strs(o['laneNeighbours']),
        buildings: Object.entries(obj(o['buildings']))
          .filter((e): e is [string, number] => typeof e[1] === 'number' && e[1] > 0)
          .slice(0, 64)
          .map(([kind, count]) => ({ kind: kind.slice(0, 64), count }))
          .sort((a, b) => a.kind.localeCompare(b.kind)),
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
        canCapture: o['canCapture'] === true,
        strength: num(o['strength']),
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
        surveyed: o['surveyed'] === true,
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
    shipBuilds: rows(r['shipBuilds']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        system: str(o['system']),
        shipSpec: str(o['shipSpec']),
        remainingTicks: Math.max(0, num(o['remainingTicks'])),
      };
    }),
    routes: rows(r['routes']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        systemA: str(o['systemA']),
        systemB: str(o['systemB']),
        status: str(o['status'], 'ACTIVE'),
        volume: num(o['volume']),
      };
    }),
    sightedRoutes: rows(r['sightedRoutes']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        owner: str(o['owner']),
        at: str(o['at']),
        status: str(o['status'], 'ACTIVE'),
        viaFleet: str(o['viaFleet']),
        escorted: o['escorted'] === true,
      };
    }),
    tradeOffers: rows(r['tradeOffers']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        from: str(o['from']),
        to: str(o['to']),
        give: bundle(o['give']),
        receive: bundle(o['receive']),
        expiresTick: numOrNull(o['expiresTick']),
      };
    }),
    orders: rows(r['orders']).map((e) => {
      const o = obj(e);
      return {
        id: str(o['id']),
        hub: str(o['hub']),
        side: str(o['side']),
        resource: str(o['resource']),
        quantity: num(o['quantity']),
        price: num(o['price']),
        expiresTick: numOrNull(o['expiresTick']),
      };
    }),
    tradeHubs: strs(r['tradeHubs']).slice(0, LIST_MAX),
    victoryHolds: rows(r['victoryHolds']).map((e) => {
      const o = obj(e);
      return {
        kind: str(o['kind']),
        holders: strs(o['holders']),
        sinceTick: num(o['sinceTick']),
        condition: str(o['condition']),
        requiredTicks: numOrNull(o['requiredTicks']),
      };
    }),
    rules: normalizeRules(r['rules']),
  };
}

function numberMap(raw: unknown): Record<string, number> {
  const out: Record<string, number> = {};
  if (typeof raw !== 'object' || raw === null) return out;
  for (const [k, v] of Object.entries(raw as Record<string, unknown>).slice(0, 16)) {
    if (typeof v === 'number' && Number.isFinite(v)) out[k.slice(0, 64)] = v;
  }
  return out;
}

function normalizeAlternate(raw: unknown): VictoryAlternateView | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const o = obj(raw);
  const condition = str(o['condition']);
  if (condition === '') return null;
  return {
    condition,
    holdTicks: num(o['holdTicks']),
    thresholds: numberMap(o['thresholds']),
  };
}

function normalizeRules(raw: unknown): RulesView | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const o = obj(raw);
  return {
    victoryCondition: str(o['victoryCondition']),
    victoryHoldTicks: num(o['victoryHoldTicks']),
    victoryThresholds: numberMap(o['victoryThresholds']),
    victoryAlternate: normalizeAlternate(o['victoryAlternate']),
    hardTickLimit: num(o['hardTickLimit']),
    shipQueuePerSystem: num(o['shipQueuePerSystem']),
    fleetSlotsFree: num(o['fleetSlotsFree']),
    routeSlotsFree: num(o['routeSlotsFree']),
    offerSlotsFree: num(o['offerSlotsFree']),
    orderSlotsFree: num(o['orderSlotsFree']),
    marketCurrency: str(o['marketCurrency']),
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
    const t = {
      systems: 0,
      planets: 0,
      slotsTotal: 0,
      slotsUsed: 0,
      fleets: 0,
      ships: 0,
      shipyards: 0,
      shipsBuilding: 0,
      routes: 0,
    };
    if (!v) return t;
    t.shipsBuilding = v.shipBuilds.length;
    t.routes = v.routes.length;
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
