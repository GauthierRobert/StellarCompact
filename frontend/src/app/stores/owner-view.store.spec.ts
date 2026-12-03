import { TestBed } from '@angular/core/testing';
import { INBOX_HISTORY_MAX, OwnerViewStore, normalizeOwnerView } from './owner-view.store';

function view(tick: number, energy: number, extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    tick,
    self: {
      id: 'faction-1',
      name: 'Sovereign-1',
      reputation: 0,
      stockpiles: { energy, minerals: 40, food: 10, tech: 0, influence: 1 },
      techKnown: [],
      techResearching: [],
    },
    ownSystems: [
      {
        id: 'sys-1',
        ownedPlanets: [
          { id: 'sys-1-p0', slotsTotal: 6, freeSlots: 4 },
          { id: 'sys-1-p1', slotsTotal: 3, freeSlots: 3 },
        ],
        hasShipyard: true,
        hasActiveShipyard: true,
        laneNeighbours: ['sys-2'],
      },
    ],
    ownFleets: [{ id: 'fleet-1', location: 'sys-1', enRoute: false, stance: 'BALANCED', totalShips: 3, idle: true }],
    ...extra,
  };
}

describe('OwnerViewStore', () => {
  let store: OwnerViewStore;
  beforeEach(() => {
    store = TestBed.inject(OwnerViewStore);
    store.reset();
  });

  it('rejects payloads that are not a WorldView', () => {
    expect(normalizeOwnerView(null)).toBeNull();
    expect(normalizeOwnerView({ tick: 'x' })).toBeNull();
    store.apply({ nope: true });
    expect(store.view()).toBeNull();
  });

  it('tolerates missing collections', () => {
    const v = normalizeOwnerView({ tick: 3, self: { id: 'faction-2' } });
    expect(v?.self.name).toBe('faction-2');
    expect(v?.ownSystems).toEqual([]);
    expect(v?.self.stockpiles.energy).toBe(0);
  });

  it('derives per-tick deltas from consecutive views', () => {
    store.apply(view(5, 100));
    expect(store.deltas()).toBeNull();
    store.apply(view(6, 93.5));
    expect(store.deltas()?.energy).toBeCloseTo(-6.5);
    expect(store.deltas()?.minerals).toBe(0);
    // A gap of several ticks is averaged per tick.
    store.apply(view(10, 133.5));
    expect(store.deltas()?.energy).toBeCloseTo(10);
  });

  it('ignores out-of-order views and keeps deltas on a same-tick refresh', () => {
    store.apply(view(5, 100));
    store.apply(view(6, 110));
    store.apply(view(4, 1));
    expect(store.view()?.tick).toBe(6);
    store.apply(view(6, 112));
    expect(store.view()?.self.stockpiles.energy).toBe(112);
    expect(store.deltas()?.energy).toBeCloseTo(12);
  });

  it('totals holdings', () => {
    store.apply(view(1, 0));
    expect(store.totals()).toEqual({
      systems: 1, planets: 2, slotsTotal: 9, slotsUsed: 2, fleets: 1, ships: 3, shipyards: 1,
      shipsBuilding: 0, routes: 0,
    });
  });

  it('defaults every appended field for a view that predates the new mechanics', () => {
    const v = normalizeOwnerView(view(1, 0));
    expect(v?.shipBuilds).toEqual([]);
    expect(v?.routes).toEqual([]);
    expect(v?.sightedRoutes).toEqual([]);
    expect(v?.tradeOffers).toEqual([]);
    expect(v?.orders).toEqual([]);
    expect(v?.tradeHubs).toEqual([]);
    expect(v?.victoryHolds).toEqual([]);
    expect(v?.rules).toBeNull();
    expect(v?.ownSystems[0].buildings).toEqual([]);
    expect(v?.ownSystems[0].ownedPlanets[0]).toEqual({
      id: 'sys-1-p0', slotsTotal: 6, freeSlots: 4,
      biome: null, hasTerraformer: false, terraformReady: false, terraformsTo: null,
    });
    expect(v?.ownFleets[0].canCapture).toBe(false);
    expect(v?.ownFleets[0].strength).toBe(0);
  });

  it('parses the shipyard, route, trade, terraform and victory-hold fields', () => {
    const raw = view(7, 0, {
      ownSystems: [
        {
          id: 'sys-1',
          ownedPlanets: [
            { id: 'sys-1-p0', slotsTotal: 6, freeSlots: 4, biome: 'ARID', hasTerraformer: true, terraformReady: true, terraformsTo: 'TERRAN' },
          ],
          hasShipyard: true,
          hasActiveShipyard: true,
          laneNeighbours: [],
          buildings: { SHIPYARD: 1, MINE: 2, BOGUS: 'x', NONE: 0 },
        },
      ],
      ownFleets: [
        { id: 'fleet-1', location: 'sys-1', enRoute: false, stance: 'BALANCED', totalShips: 3, idle: true, canCapture: true, strength: 9 },
      ],
      neighbours: [{ systemId: 'sys-2', owner: null, roughStrength: 0, lastSeenTick: 7, surveyed: true }],
      shipBuilds: [{ id: 'build-1', system: 'sys-1', shipSpec: 'corvette', remainingTicks: 3 }, 'junk'],
      routes: [{ id: 'route-1', systemA: 'sys-1', systemB: 'sys-2', status: 'BLOCKADED', volume: 2.5 }],
      sightedRoutes: [
        { id: 'route-9', owner: 'faction-2', at: 'sys-2', status: 'ACTIVE', viaFleet: 'fleet-1' },
        { id: 'route-8', owner: 'faction-2', at: 'sys-2', status: 'ACTIVE', viaFleet: 'fleet-1', escorted: true },
      ],
      tradeOffers: [
        { id: 'offer-1', from: 'faction-1', to: 'faction-2', give: { minerals: 10 }, receive: { food: 5 }, expiresTick: 12 },
      ],
      orders: [{ id: 'order-1', hub: 'sys-1', side: 'SELL', resource: 'MINERALS', quantity: 4, price: 1.5, expiresTick: 20 }],
      tradeHubs: ['sys-1', 3],
      victoryHolds: [
        { kind: 'CONDITION', holders: ['faction-1'], sinceTick: 5 },
        { kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', holders: ['faction-2'], sinceTick: 6, requiredTicks: 40 },
      ],
      rules: {
        victoryCondition: 'DOMINATION',
        victoryHoldTicks: 20,
        victoryThresholds: { systemPct: 0.55, junk: 'x' },
        victoryAlternate: { condition: 'ECONOMIC', holdTicks: 0, thresholds: { influenceTarget: 700 } },
        hardTickLimit: 400,
        fleetSlotsFree: 2,
        marketCurrency: 'ENERGY',
      },
    });
    const v = normalizeOwnerView(raw);
    expect(v?.ownSystems[0].buildings).toEqual([
      { kind: 'MINE', count: 2 },
      { kind: 'SHIPYARD', count: 1 },
    ]);
    expect(v?.ownSystems[0].ownedPlanets[0].terraformsTo).toBe('TERRAN');
    expect(v?.ownFleets[0]).toEqual(expect.objectContaining({ canCapture: true, strength: 9 }));
    expect(v?.neighbours[0].surveyed).toBe(true);
    expect(v?.shipBuilds[0]).toEqual({ id: 'build-1', system: 'sys-1', shipSpec: 'corvette', remainingTicks: 3 });
    expect(v?.shipBuilds.length).toBe(2);
    expect(v?.routes[0].status).toBe('BLOCKADED');
    expect(v?.sightedRoutes[0].viaFleet).toBe('fleet-1');
    expect(v?.sightedRoutes.map((r) => r.escorted)).toEqual([false, true]);
    expect(v?.tradeOffers[0].give).toEqual({ energy: 0, minerals: 10, food: 0, tech: 0, influence: 0 });
    expect(v?.orders[0]).toEqual(expect.objectContaining({ side: 'SELL', quantity: 4, price: 1.5 }));
    expect(v?.tradeHubs).toEqual(['sys-1']);
    expect(v?.victoryHolds[0].holders).toEqual(['faction-1']);
    expect(v?.victoryHolds[1]).toEqual(expect.objectContaining({ kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', requiredTicks: 40 }));
    expect(v?.rules?.victoryThresholds).toEqual({ systemPct: 0.55 });
    expect(v?.rules?.victoryAlternate).toEqual({ condition: 'ECONOMIC', holdTicks: 0, thresholds: { influenceTarget: 700 } });
    expect(v?.rules?.hardTickLimit).toBe(400);
    expect(v?.rules).toEqual(expect.objectContaining({ victoryCondition: 'DOMINATION', victoryHoldTicks: 20, fleetSlotsFree: 2, offerSlotsFree: 0 }));
    store.apply(raw);
    expect(store.totals().shipsBuilding).toBe(2);
    expect(store.totals().routes).toBe(1);
  });

  it('keeps a bounded newest-first inbox history', () => {
    for (let t = 1; t <= INBOX_HISTORY_MAX + 10; t++) {
      store.apply(view(t, 0, { inbox: [{ from: 'faction-2', text: `m${t}`, tick: t }] }));
    }
    expect(store.inboxHistory().length).toBe(INBOX_HISTORY_MAX);
    expect(store.inboxHistory()[0].text).toBe(`m${INBOX_HISTORY_MAX + 10}`);
  });
});
