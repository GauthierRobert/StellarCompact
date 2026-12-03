import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { DemoModeService } from './demo-mode.service';
import { EventsStore, type PublicEvent } from '../stores/events.store';
import { VictoryStore, victoryRuleLabel } from '../stores/victory.store';

describe('DemoModeService', () => {
  let demo: DemoModeService;
  let victory: VictoryStore;
  const seen: PublicEvent[] = [];

  beforeEach(() => {
    vi.useFakeTimers();
    TestBed.configureTestingModule({ providers: [provideZonelessChangeDetection()] });
    demo = TestBed.inject(DemoModeService);
    victory = TestBed.inject(VictoryStore);
    victory.reset();
    const events = TestBed.inject(EventsStore);
    seen.length = 0;
    const append = events.appendEvents.bind(events);
    vi.spyOn(events, 'appendEvents').mockImplementation((batch) => {
      seen.push(...batch);
      append(batch);
    });
  });
  afterEach(() => {
    demo.stop();
    vi.useRealTimers();
    TestBed.resetTestingModule();
  });

  it('shows both ways to win and who is on course', () => {
    demo.start(1);
    expect(victoryRuleLabel(victory.rule()!)).toBe('Domination or Prestige');
    vi.advanceTimersByTime(60_000);
    expect(demo.tick()).toBeGreaterThan(10);
    // Somebody leads on Influence, and the timer is the one the event announced.
    const lead = victory.holds().find((h) => h.kind === 'INFLUENCE_TOP');
    expect(lead).toBeDefined();
    const announced = seen.filter((e) => e.type === 'VictoryImminent');
    expect(announced.some((e) => e.parties[0] === lead!.holders[0] && e.tick === lead!.sinceTick)).toBe(true);
    expect(victory.holdStartedAt(lead!.holders[0], lead!.sinceTick)).toBe(lead);
  });

  it('plays the newer event kinds and announces a win at most once', () => {
    demo.start(1);
    demo.setSpeed(8);
    vi.advanceTimersByTime(600_000);
    const kinds = new Set(seen.map((e) => e.type));
    for (const kind of ['RouteBlockaded', 'TradeCompleted', 'PlanetTerraformed', 'VictoryImminent'] as const) {
      expect(kinds.has(kind), kind).toBe(true);
    }
    const blockade = seen.find((e) => e.type === 'RouteBlockaded')!;
    expect(blockade.parties.length).toBe(2);
    expect(blockade.parties[0]).not.toBe(blockade.parties[1]);
    expect(seen.filter((e) => e.type === 'VictoryAchieved').length).toBeLessThanOrEqual(1);
  });
});
