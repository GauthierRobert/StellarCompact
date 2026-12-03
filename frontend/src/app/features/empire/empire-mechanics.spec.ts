import { provideZonelessChangeDetection, type Type } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { StandingsPanelComponent } from '../dashboard/standings-panel.component';
import { FactionStore, type FactionSnapshot } from '../../stores/faction.store';
import {
  OwnerViewStore,
  buildingsText,
  normalizeOwnerView,
  terraformState,
} from '../../stores/owner-view.store';
import { VictoryStore } from '../../stores/victory.store';
import { bundleText, inTicks } from '../../util/format';
import { EmpireDiplomacyComponent } from './empire-diplomacy.component';
import { EmpireFleetsComponent } from './empire-fleets.component';
import { EmpireWarsComponent } from './empire-wars.component';

/** A WorldView with nothing of the new mechanics in it (also an older server's). */
function bare(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    tick: 10,
    self: { id: 'faction-1', name: 'Sovereign-1', reputation: 0, stockpiles: {}, techKnown: [], techResearching: [] },
    ownSystems: [
      { id: 'sys-100200300', ownedPlanets: [{ id: 'sys-100200300-p0', slotsTotal: 4, freeSlots: 2 }], hasShipyard: true, hasActiveShipyard: true, laneNeighbours: [] },
    ],
    ownFleets: [{ id: 'fleet-1', location: 'sys-100200300', enRoute: false, stance: 'BALANCED', totalShips: 3, idle: true }],
    ...extra,
  };
}

const rules = {
  victoryCondition: 'DOMINATION',
  victoryHoldTicks: 20,
  shipQueuePerSystem: 2,
  fleetSlotsFree: 1,
  routeSlotsFree: 0,
  offerSlotsFree: 3,
  orderSlotsFree: 3,
  marketCurrency: 'ENERGY',
};

function render<T>(component: Type<T>, view: Record<string, unknown>): HTMLElement {
  TestBed.configureTestingModule({ imports: [component], providers: [provideZonelessChangeDetection()] });
  const store = TestBed.inject(OwnerViewStore);
  store.reset();
  store.apply(view);
  const fixture = TestBed.createComponent(component);
  fixture.detectChanges();
  return fixture.nativeElement as HTMLElement;
}

const text = (el: Element | null): string => (el?.textContent ?? '').replace(/\s+/g, ' ').trim();

describe('pure helpers for the new owner-view fields', () => {
  it('describes terraforming without inventing a step in progress', () => {
    const planet = (over: Record<string, unknown>) =>
      normalizeOwnerView(
        bare({ ownSystems: [{ id: 'sys-1', ownedPlanets: [{ id: 'sys-1-p0', slotsTotal: 1, freeSlots: 0, ...over }] }] }),
      )!.ownSystems[0].ownedPlanets[0];
    expect(terraformState(planet({}))).toBeNull();
    expect(terraformState(planet({ hasTerraformer: true, terraformReady: true, terraformsTo: 'TERRAN' }))).toEqual({
      label: 'Ready · next Terran',
      ready: true,
    });
    expect(terraformState(planet({ hasTerraformer: true, terraformsTo: 'ARID' }))).toEqual({
      label: 'Busy · next Arid',
      ready: false,
    });
    expect(terraformState(planet({ hasTerraformer: true }))?.label).toBe('Fully terraformed');
  });

  it('lists a system’s buildings and formats bundles and tick counts', () => {
    expect(buildingsText([])).toBe('');
    expect(buildingsText([{ kind: 'MARKET_HUB', count: 1 }, { kind: 'MINE', count: 2 }])).toBe('Market hub · Mine ×2');
    expect(bundleText({ energy: 0, minerals: 10, food: 2.54 })).toBe('10 Minerals · 2.5 Food');
    expect(bundleText({ energy: 0 })).toBe('Nothing');
    expect(bundleText(null)).toBe('Nothing');
    expect(inTicks(3)).toBe('in 3 ticks');
    expect(inTicks(1)).toBe('in 1 tick');
    expect(inTicks(0)).toBe('now');
  });
});

describe('EmpireFleetsComponent', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('shows a clean empty shipyard queue and no strength for unarmed fleets', () => {
    const el = render(EmpireFleetsComponent, bare());
    expect(text(el)).toContain('No hulls under construction.');
    expect(el.querySelector('.sc-tag')).toBeNull();
    expect(el.querySelector('.foot')).toBeNull();
    expect(text(el.querySelector('tbody tr'))).toContain('—');
  });

  it('lists strength, capture ability and the queue, soonest launch first', () => {
    const el = render(
      EmpireFleetsComponent,
      bare({
        ownFleets: [
          { id: 'fleet-1', location: 'sys-100200300', enRoute: false, stance: 'BALANCED', totalShips: 3, idle: true, canCapture: true, strength: 18 },
        ],
        shipBuilds: [
          { id: 'build-2', system: 'sys-100200300', shipSpec: 'cruiser', remainingTicks: 4 },
          { id: 'build-1', system: 'sys-100200300', shipSpec: 'corvette', remainingTicks: 0 },
        ],
        rules,
      }),
    );
    const panels = el.querySelectorAll('section');
    expect(text(panels[0])).toContain('18');
    expect(text(panels[0])).toContain('Can capture');
    const rows = Array.from(panels[1].querySelectorAll('tbody tr')).map(text);
    expect(rows[0]).toContain('Corvette');
    expect(rows[0]).toContain('Docked');
    expect(rows[1]).toContain('Cruiser');
    expect(rows[1]).toContain('in 4 ticks');
    expect(text(el.querySelector('.foot'))).toBe('Each shipyard queues up to 2 hulls · 1 more fleet can be founded');
  });
});

describe('EmpireDiplomacyComponent', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('has clean empty states for offers, orders and routes', () => {
    const el = text(render(EmpireDiplomacyComponent, bare()));
    expect(el).toContain('No open trade offers.');
    expect(el).toContain('Your Sovereign runs no trade routes.');
    expect(el).toContain('No market hub in reach');
  });

  it('falls back to the received-offer list of an older server', () => {
    const el = text(
      render(EmpireDiplomacyComponent, bare({ pendingOffers: [{ id: 'offer-1', from: 'faction-2', expiresTick: 12 }] })),
    );
    expect(el).toContain('From faction-2');
    expect(el).toContain('Expires in 2 ticks');
    expect(el).toContain('Received');
  });

  it('shows both legs from the owner’s side, orders and route status', () => {
    const root = render(
      EmpireDiplomacyComponent,
      bare({
        pendingOffers: [{ id: 'offer-2', from: 'faction-2', expiresTick: 11 }],
        tradeOffers: [
          { id: 'offer-1', from: 'faction-1', to: 'faction-2', give: { minerals: 10 }, receive: { food: 5 }, expiresTick: 15 },
          { id: 'offer-2', from: 'faction-2', to: 'faction-1', give: { tech: 3 }, receive: { energy: 8 }, expiresTick: 11 },
        ],
        orders: [{ id: 'order-1', hub: 'sys-100200300', side: 'SELL', resource: 'MINERALS', quantity: 40, price: 1.5, expiresTick: 30 }],
        tradeHubs: ['sys-100200300'],
        routes: [
          { id: 'route-1', systemA: 'sys-100200300', systemB: 'sys-400500600', status: 'BLOCKADED', volume: 2 },
          { id: 'route-2', systemA: 'sys-100200300', systemB: 'sys-700800900', status: 'ACTIVE', volume: 1.25 },
        ],
        rules,
      }),
    );
    const el = text(root);
    expect(el).toContain('To faction-2');
    expect(el).toContain('You give 10 Minerals · you get 5 Food');
    // The received offer is mirrored: what the proposer wants is what you give.
    expect(el).toContain('You give 8 Energy · you get 3 Tech');
    expect(el).toContain('40 Minerals at 1.5 Energy each');
    expect(el).toContain('Sell');
    expect(el).toContain('Route limit reached');
    const chips = Array.from(root.querySelectorAll('[aria-labelledby="dp-rt"] .sc-chip'));
    expect(chips.map(text)).toEqual(['Blockaded', 'Active']);
    expect(chips[0].classList.contains('sc-chip--bad')).toBe(true);
    expect(chips[1].classList.contains('sc-chip--good')).toBe(true);
    expect(el).not.toContain('route-1');
  });
});

describe('EmpireWarsComponent', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('lists enemy routes in strike range, with a clean empty state', () => {
    expect(text(render(EmpireWarsComponent, bare()))).toContain('No enemy trade route is within reach of your fleets.');
    TestBed.resetTestingModule();
    const el = render(
      EmpireWarsComponent,
      bare({ sightedRoutes: [{ id: 'route-9', owner: 'faction-2', at: 'sys-400500600', status: 'ACTIVE', viaFleet: 'fleet-1' }] }),
    );
    const panel = text(el.querySelector('[aria-labelledby="w-rt"]'));
    expect(panel).toContain('faction-2');
    expect(panel).toContain('In reach of Fleet 1');
    expect(panel).toContain('Running');
  });
});

describe('StandingsPanelComponent — victory', () => {
  const f = (factionId: string, score: number, systemCount: number, extra: Partial<FactionSnapshot> = {}): FactionSnapshot =>
    ({ factionId, name: factionId.toUpperCase(), colour: '#4F9DFF', resources: {}, reputation: 0, systemCount, eliminated: false, score, ...extra }) as FactionSnapshot;
  const victory = (holds: unknown[]) => ({
    condition: 'DOMINATION',
    enabled: true,
    thresholds: { systemPct: 0.55 },
    holdTicks: 20,
    hardTickLimit: 400,
    holds,
  });

  function setup(): { el: HTMLElement; victoryStore: VictoryStore; detect: () => void } {
    TestBed.configureTestingModule({ imports: [StandingsPanelComponent], providers: [provideZonelessChangeDetection()] });
    const factions = TestBed.inject(FactionStore);
    factions.reset();
    factions.applyTick({ tick: 1, factions: [f('a', 300, 6, { rank: 1 }), f('b', 100, 2, { rank: 2 })] });
    const victoryStore = TestBed.inject(VictoryStore);
    victoryStore.reset();
    const fixture = TestBed.createComponent(StandingsPanelComponent);
    fixture.detectChanges();
    return { el: fixture.nativeElement as HTMLElement, victoryStore, detect: () => fixture.detectChanges() };
  }

  afterEach(() => TestBed.resetTestingModule());

  it('renders nothing about victory until the rule is known (older server)', () => {
    const { el } = setup();
    expect(el.querySelector('app-victory-ways .ways')).toBeNull();
    expect(el.querySelector('.hold')).toBeNull();
  });

  it('states the rule and the hard limit, and shows hold progress on the holder only', () => {
    const { el, victoryStore, detect } = setup();
    victoryStore.apply(victory([]));
    detect();
    expect(text(el.querySelector('.ways .sc-eyebrow'))).toBe('How to win');
    expect(text(el.querySelector('.way-name'))).toBe('Domination');
    expect(text(el.querySelector('.way-text'))).toBe('Control 55% of the active systems, held for 20 ticks');
    expect(text(el.querySelector('.run-none'))).toBe('Nobody is on course yet');
    expect(text(el.querySelector('.limit'))).toBe('Otherwise the top score wins at tick 400');
    expect(el.querySelector('.hold')).toBeNull();

    victoryStore.apply(victory([{ kind: 'CONDITION', holders: ['a'], sinceTick: 4, heldTicks: 5, requiredTicks: 20 }]));
    detect();
    const rows = el.querySelectorAll('li.row');
    expect(text(rows[0].querySelector('.hold-label .sc-warn'))).toBe('Holding Domination');
    expect(text(rows[0].querySelector('.hold-label .sc-num'))).toBe('15 ticks to win');
    expect((rows[0].querySelector('.hold-meter > span') as HTMLElement).style.width).toBe('25%');
    expect(rows[0].querySelector('.hold-meter')?.getAttribute('aria-label')).toBe(
      'Holding Domination: 5 of 20 ticks, 15 to go',
    );
    expect(rows[1].querySelector('.hold')).toBeNull();
    // The same hold, under the way it counts toward.
    expect(text(el.querySelector('.run .sc-truncate'))).toBe('A');
    expect(text(el.querySelector('.run .sc-num'))).toBe('5 / 20 ticks');

    // The hold is lost: the timer disappears, the rule stays.
    victoryStore.apply(victory([]));
    detect();
    expect(el.querySelector('.hold')).toBeNull();
    expect(el.querySelector('.run')).toBeNull();
    expect(el.querySelector('.ways')).not.toBeNull();
  });

  it('shows both ways to win and files each hold under its own way', () => {
    const { el, victoryStore, detect } = setup();
    victoryStore.apply({
      ...victory([
        { kind: 'CONDITION', condition: 'DOMINATION', holders: ['a'], sinceTick: 4, heldTicks: 5, requiredTicks: 20 },
        { kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', holders: ['b'], sinceTick: 2, heldTicks: 30, requiredTicks: 40 },
      ]),
      alternate: {
        condition: 'ECONOMIC',
        thresholds: { influenceTarget: 700, orTopForTicks: 40 },
        holdTicks: 0,
      },
    });
    detect();
    expect(text(el.querySelector('.ways .sc-eyebrow'))).toBe('2 ways to win');
    const ways = el.querySelectorAll('.way');
    expect([...ways].map((w) => text(w.querySelector('.way-name')))).toEqual(['Domination', 'Prestige']);
    expect(text(ways[1].querySelector('.way-text'))).toBe('Reach 700 Influence, or lead on Influence for 40 ticks');
    expect(text(ways[0].querySelector('.run .sc-truncate'))).toBe('A');
    expect(text(ways[1].querySelector('.run .sc-truncate'))).toBe('B');
    expect(text(ways[1].querySelector('.run .sc-num'))).toBe('30 / 40 ticks');
    const rows = el.querySelectorAll('li.row');
    expect(text(rows[1].querySelector('.hold-label .sc-warn'))).toBe('Leading on Influence');
    expect(text(rows[1].querySelector('.hold-label .sc-num'))).toBe('10 ticks to win');
  });
});
