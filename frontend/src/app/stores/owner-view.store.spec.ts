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
    });
  });

  it('keeps a bounded newest-first inbox history', () => {
    for (let t = 1; t <= INBOX_HISTORY_MAX + 10; t++) {
      store.apply(view(t, 0, { inbox: [{ from: 'faction-2', text: `m${t}`, tick: t }] }));
    }
    expect(store.inboxHistory().length).toBe(INBOX_HISTORY_MAX);
    expect(store.inboxHistory()[0].text).toBe(`m${INBOX_HISTORY_MAX + 10}`);
  });
});
