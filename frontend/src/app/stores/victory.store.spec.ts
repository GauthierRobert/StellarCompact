import { TestBed } from '@angular/core/testing';
import { VictoryStore, normalizeVictory, victoryRuleText, type VictoryRule } from './victory.store';

const block = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
  condition: 'DOMINATION',
  enabled: true,
  thresholds: { systemPct: 0.55 },
  holdTicks: 20,
  hardTickLimit: 400,
  holds: [],
  ...over,
});

const rule = (over: Partial<VictoryRule>): VictoryRule => ({
  condition: 'DOMINATION',
  enabled: true,
  thresholds: {},
  holdTicks: 0,
  hardTickLimit: 0,
  ...over,
});

describe('normalizeVictory', () => {
  it('rejects payloads without a victory block (older server)', () => {
    expect(normalizeVictory(undefined)).toBeNull();
    expect(normalizeVictory({})).toBeNull();
    expect(normalizeVictory({ condition: 7 })).toBeNull();
  });

  it('keeps the rule and bounds hold progress to the required ticks', () => {
    const v = normalizeVictory(
      block({
        thresholds: { systemPct: 0.55, bogus: 'x' },
        holds: [
          { kind: 'CONDITION', holders: ['faction-1', 3], sinceTick: 12, heldTicks: 99, requiredTicks: 20 },
          { kind: 'CONDITION', holders: [], sinceTick: 1, heldTicks: 1, requiredTicks: 20 },
          'junk',
        ],
      }),
    );
    expect(v?.rule).toEqual({
      condition: 'DOMINATION',
      enabled: true,
      thresholds: { systemPct: 0.55 },
      holdTicks: 20,
      hardTickLimit: 400,
    });
    expect(v?.holds).toEqual([
      { kind: 'CONDITION', holders: ['faction-1'], sinceTick: 12, heldTicks: 20, requiredTicks: 20 },
    ]);
  });
});

describe('victoryRuleText', () => {
  it('states each condition with the numbers of the rule', () => {
    expect(victoryRuleText(rule({ thresholds: { systemPct: 0.55 }, holdTicks: 20 }))).toBe(
      'Control 55% of the active systems, held for 20 ticks',
    );
    expect(
      victoryRuleText(
        rule({ condition: 'ECONOMIC', thresholds: { influenceTarget: 700, orTopForTicks: 40, orTopMinShare: 0.5 } }),
      ),
    ).toBe('Reach 700 Influence, or lead on Influence for 40 ticks');
    expect(
      victoryRuleText(rule({ condition: 'DIPLOMATIC', thresholds: { allianceMajorityPct: 0.6 }, holdTicks: 1 })),
    ).toBe('An alliance controls 60% of the active systems, held for 1 tick');
    expect(victoryRuleText(rule({ condition: 'SURVIVAL', thresholds: { tickLimit: 300 } }))).toBe(
      'Top score at tick 300, or the last Sovereign standing',
    );
    expect(victoryRuleText(rule({ condition: 'WONDER', thresholds: { stages: 3 }, holdTicks: 30 }))).toBe(
      'Complete a 3-stage Wonder, held for 30 ticks',
    );
    expect(victoryRuleText(rule({ condition: 'ASCENSION', thresholds: { ascensionRequiredTier: 2 } }))).toBe(
      'Reach Kardashev tier 2',
    );
  });

  it('degrades for a disabled or unknown condition', () => {
    expect(victoryRuleText(rule({ enabled: false }))).toContain('No victory condition');
    expect(victoryRuleText(rule({ condition: 'SOMETHING_NEW', holdTicks: 5 }))).toBe(
      'Something new, held for 5 ticks',
    );
  });
});

describe('VictoryStore', () => {
  let store: VictoryStore;
  beforeEach(() => {
    store = TestBed.inject(VictoryStore);
    store.reset();
  });

  it('is empty until a block arrives and ignores a missing one', () => {
    expect(store.rule()).toBeNull();
    expect(store.holds()).toEqual([]);
    store.apply(undefined);
    expect(store.rule()).toBeNull();
  });

  it('exposes hold progress per holder', () => {
    store.apply(
      block({
        holds: [{ kind: 'CONDITION', holders: ['faction-1', 'faction-3'], sinceTick: 10, heldTicks: 5, requiredTicks: 20 }],
      }),
    );
    const p = store.progressByFaction();
    expect(p.get('faction-1')).toEqual({ kind: 'CONDITION', heldTicks: 5, requiredTicks: 20, fraction: 0.25, remaining: 15 });
    expect(p.has('faction-3')).toBe(true);
    expect(p.has('faction-2')).toBe(false);
  });

  it('keeps the rule but no timers when asked to (replay)', () => {
    store.apply(
      block({ holds: [{ kind: 'CONDITION', holders: ['faction-1'], sinceTick: 1, heldTicks: 2, requiredTicks: 20 }] }),
      false,
    );
    expect(store.rule()?.hardTickLimit).toBe(400);
    expect(store.holds()).toEqual([]);
  });

  it('a later block without holds clears a lost hold', () => {
    store.apply(block({ holds: [{ kind: 'CONDITION', holders: ['faction-1'], sinceTick: 1, heldTicks: 2, requiredTicks: 20 }] }));
    store.apply(block());
    expect(store.progressByFaction().size).toBe(0);
  });
});
