import {
  eventCategory,
  eventDetail,
  eventLabel,
  eventSentence,
  eventTitle,
  eventTypeLabel,
  isMilestone,
} from './event-format';
import {
  eventKey,
  normalizePublicEvent,
  normalizeTickEvent,
  type PublicEvent,
} from './events.store';

function ev(over: Partial<PublicEvent>): PublicEvent {
  return { type: 'WarDeclared', parties: ['A', 'B'], tick: 1, ...over };
}

describe('event-format', () => {
  it('categorises and labels every server event kind', () => {
    expect(eventCategory(ev({ type: 'WarDeclared' }))).toBe('war');
    expect(eventCategory(ev({ type: 'ColonyFounded' }))).toBe('capture');
    expect(eventTypeLabel(ev({ type: 'FirstContact' }))).toBe('CONTACT');
    expect(eventTypeLabel(ev({ type: 'TechUnlocked' }))).toBe('TECH');
  });

  it('covers the route, trade, terraform and victory-hold kinds', () => {
    const names: Record<string, string> = { A: 'Alpha', B: 'Beta' };
    const nameOf = (id: string): string => names[id] ?? id;
    const cases: readonly [PublicEvent['type'], string, string, RegExp][] = [
      ['RouteBlockaded', 'route', 'BLOCKADE', /^Alpha blockaded a trade route of Beta at \S+ \d{3}$/],
      ['TradeCompleted', 'route', 'TRADE', /^Alpha and Beta completed a trade$/],
      ['PlanetTerraformed', 'capture', 'TERRAFORM', /^Alpha terraformed a planet at \S+ \d{3}$/],
      ['VictoryImminent', 'victory', 'ON COURSE', /^Alpha is on course to win$/],
    ];
    for (const [type, category, label, sentence] of cases) {
      const withSystem = type === 'RouteBlockaded' || type === 'PlanetTerraformed';
      const e = ev({ type, systemId: withSystem ? 'sys-123456' : undefined });
      expect(eventCategory(e)).toBe(category);
      expect(eventTypeLabel(e)).toBe(label);
      expect(eventSentence(e, nameOf)).toMatch(sentence);
      // Never the generic fallback, never a raw id.
      expect(eventDetail(e, nameOf)).not.toContain('sys-');
    }
    const imminent = ev({ type: 'VictoryImminent', parties: ['A'] });
    expect(eventSentence(imminent, nameOf)).toBe('Alpha is on course to win');
    // With the running hold at hand the sentence says which way, and for how long.
    expect(
      eventSentence(imminent, nameOf, () => ({ kind: 'INFLUENCE_TOP', condition: 'ECONOMIC', requiredTicks: 40 })),
    ).toBe('Alpha took the lead on Influence and wins on prestige if it keeps it for 40 ticks');
    expect(
      eventSentence(imminent, nameOf, () => ({ kind: 'CONDITION', condition: 'DOMINATION', requiredTicks: 20 })),
    ).toBe('Alpha holds enough of the map to win by domination if it keeps it for 20 ticks');
    expect(eventSentence(imminent, nameOf, () => undefined)).toBe('Alpha is on course to win');
    expect(eventSentence(ev({ type: 'RouteBlockaded', parties: ['A'] }), nameOf)).toBe(
      'Alpha blockaded a trade route',
    );
    expect(isMilestone(ev({ type: 'VictoryImminent' }))).toBe(true);
    expect(isMilestone(ev({ type: 'TradeCompleted' }))).toBe(false);
  });

  it('renders unknown kinds generically instead of hiding them', () => {
    const e = ev({ type: 'SomethingNew' as PublicEvent['type'] });
    expect(eventCategory(e)).toBe('default');
    expect(eventTypeLabel(e)).toBe('SOMETHINGNEW');
  });

  it('resolves faction names through the lookup', () => {
    const names: Record<string, string> = { A: 'Alpha', B: 'Beta' };
    expect(eventLabel(ev({}), (id) => names[id] ?? id)).toBe('WAR: Alpha vs Beta');
  });

  it('tolerates missing parties / system', () => {
    expect(eventDetail(ev({ type: 'WarDeclared', parties: [] }))).toBe('? vs ?');
    expect(eventDetail(ev({ type: 'SystemCaptured', parties: ['A'] }))).toBe('? by A');
    expect(eventTitle(ev({ systemId: '7' }))).toContain('@ 7');
  });
});

describe('wire normalisation', () => {
  it('accepts the server PublicEventMessage shape (numeric systemId)', () => {
    const e = normalizePublicEvent({
      type: 'SystemCaptured',
      parties: ['A'],
      systemId: 42,
      tick: 3,
    });
    expect(e).toEqual({ type: 'SystemCaptured', parties: ['A'], tick: 3, systemId: '42' });
  });

  it('drops shapeless payloads and non-string parties', () => {
    expect(normalizePublicEvent(null)).toBeNull();
    expect(normalizePublicEvent({ type: 'WarDeclared' })).toBeNull();
    expect(
      normalizePublicEvent({ type: 'WarDeclared', tick: 1, parties: [{}, 'A'] })?.parties,
    ).toEqual(['A']);
  });

  it('dedup key ignores seq (WS frames carry none, REST rows do)', () => {
    const live = normalizePublicEvent({ type: 'WarDeclared', parties: ['A', 'B'], tick: 2 });
    const rest = normalizePublicEvent({
      seq: 9,
      type: 'WarDeclared',
      parties: ['A', 'B'],
      tick: 2,
    });
    expect(live && rest && eventKey(live) === eventKey(rest)).toBe(true);
  });

  it('normalises the tick heartbeat', () => {
    expect(normalizeTickEvent({ tick: 4, status: 'RUNNING', startedAt: 10 })).toEqual({
      tick: 4,
      status: 'RUNNING',
      startedAt: 10,
    });
    expect(normalizeTickEvent({ tick: '4' })).toBeNull();
  });
});
