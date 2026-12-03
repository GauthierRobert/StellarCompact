import { TestBed } from '@angular/core/testing';
import {
  VictoryStore,
  holdLabel,
  normalizeVictory,
  victoryConditionLabel,
  victoryRuleLabel,
  victoryRuleText,
  victoryWayText,
  victoryWays,
  type VictoryRule,
} from './victory.store';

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
  alternate: null,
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
      alternate: null,
    });
    expect(v?.holds).toEqual([
      {
        kind: 'CONDITION',
        condition: 'DOMINATION',
        holders: ['faction-1'],
        sinceTick: 12,
        heldTicks: 20,
        requiredTicks: 20,
      },
    ]);
  });

  it('reads the alternate condition and each hold with its own rule', () => {
    const v = normalizeVictory(
      block({
        alternate: {
          condition: 'ECONOMIC',
          thresholds: { influenceTarget: 700, orTopForTicks: 40 },
          holdTicks: 0,
        },
        holds: [
          { kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', holders: ['faction-2'], sinceTick: 30, heldTicks: 8, requiredTicks: 40 },
          // An older server names no condition: it follows from the kind.
          { kind: 'ALTERNATE', holders: ['faction-3'], sinceTick: 31, heldTicks: 1, requiredTicks: 5 },
          { kind: 'CONDITION', holders: ['faction-1'], sinceTick: 33, heldTicks: 2, requiredTicks: 20 },
        ],
      }),
    );
    expect(v?.rule.alternate).toEqual({
      condition: 'ECONOMIC',
      thresholds: { influenceTarget: 700, orTopForTicks: 40 },
      holdTicks: 0,
    });
    expect(v?.holds.map((h) => [h.kind, h.condition, h.requiredTicks])).toEqual([
      ['INFLUENCE_TOP', 'ECONOMIC', 40],
      ['ALTERNATE', 'ECONOMIC', 5],
      ['CONDITION', 'DOMINATION', 20],
    ]);
    expect(normalizeVictory(block({ alternate: { condition: 3 } }))?.rule.alternate).toBeNull();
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
    ).toBe('Reach 700 Influence, or lead on Influence with at least 350 for 40 ticks');
    expect(
      victoryRuleText(rule({ condition: 'ECONOMIC', thresholds: { influenceTarget: 700, orTopForTicks: 40 } })),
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

describe('both ways to win', () => {
  const both = rule({
    thresholds: { systemPct: 0.55 },
    holdTicks: 20,
    alternate: { condition: 'ECONOMIC', thresholds: { influenceTarget: 700 }, holdTicks: 0 },
  });

  it('lists the primary first, then the alternate, each in plain words', () => {
    expect(victoryWays(both).map((w) => victoryConditionLabel(w.condition))).toEqual(['Domination', 'Prestige']);
    expect(victoryRuleLabel(both)).toBe('Domination or Prestige');
    expect(victoryWays(both).map(victoryWayText)).toEqual([
      'Control 55% of the active systems, held for 20 ticks',
      'Reach 700 Influence',
    ]);
    expect(victoryRuleLabel(rule({}))).toBe('Domination');
  });

  it('offers no way to win when victory is off', () => {
    expect(victoryWays({ ...both, enabled: false })).toEqual([]);
    expect(victoryRuleLabel({ ...both, enabled: false })).toBe('None');
  });

  it('says what a running hold means for its holder', () => {
    expect(holdLabel({ kind: 'INFLUENCE_TOP', condition: 'ECONOMIC' })).toBe('Leading on Influence');
    expect(holdLabel({ kind: 'CONDITION', condition: 'DOMINATION' })).toBe('Holding Domination');
    expect(holdLabel({ kind: 'ALTERNATE', condition: 'SOMETHING_NEW' })).toBe('Closing in on victory');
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
    expect(p.get('faction-1')).toEqual([
      {
        kind: 'CONDITION',
        condition: 'DOMINATION',
        label: 'Holding Domination',
        heldTicks: 5,
        requiredTicks: 20,
        fraction: 0.25,
        remaining: 15,
      },
    ]);
    expect(p.has('faction-3')).toBe(true);
    expect(p.has('faction-2')).toBe(false);
  });

  it('lists both holds of one Sovereign, closest to winning first', () => {
    store.apply(
      block({
        alternate: { condition: 'ECONOMIC', thresholds: { orTopForTicks: 40 }, holdTicks: 0 },
        holds: [
          { kind: 'CONDITION', condition: 'DOMINATION', holders: ['faction-1'], sinceTick: 10, heldTicks: 2, requiredTicks: 20 },
          { kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', holders: ['faction-1'], sinceTick: 4, heldTicks: 30, requiredTicks: 40 },
        ],
      }),
    );
    expect(store.progressByFaction().get('faction-1')?.map((h) => h.label)).toEqual([
      'Leading on Influence',
      'Holding Domination',
    ]);
    expect(store.holdStartedAt('faction-1', 4)?.kind).toBe('INFLUENCE_TOP');
    expect(store.holdStartedAt('faction-1', 5)).toBeUndefined();
    expect(store.holdStartedAt('faction-2', 4)).toBeUndefined();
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
