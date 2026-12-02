import { eventCategory, eventDetail, eventLabel, eventTitle, eventTypeLabel } from './event-format';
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
