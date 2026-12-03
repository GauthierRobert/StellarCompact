import { HttpErrorResponse } from '@angular/common/http';
import { problemMessage, type FactionRow } from '../services/match-rest-client.service';
import type { MyGameView } from '../services/me-rest-client.service';
import { eventSentence, isMilestone } from '../stores/event-format';
import type { PublicEvent } from '../stores/events.store';
import type { SystemOverlay } from '../stores/overlay.store';
import { systemName } from '../util/system-names';
import {
  EMPTY_BRIEF, MAX_ENTRY_CHARS, MAX_LIST_ENTRIES, MAX_PERSONA_CHARS, predictSeat, toRequest, validateBrief,
} from './config/config.component';
import { pickEmpireMatch } from './empire/empire-shell.component';
import { seedError } from './matches/create-match-dialog.component';
import { pickMatch } from './spectator/spectate-redirect.component';
import { frameSystems } from './spectator/spectator.component';

const row = (factionId: string, seatType: string, configured = false, status = 'ACTIVE'): FactionRow => ({
  factionId, name: factionId, tint: '#fff', seatType, status, score: 0, rank: 1, systems: 1, configured,
});
const mine = (gameId: string, status: string): MyGameView =>
  ({ gameId, status, seatId: 'faction-1', factionId: `${gameId}:faction-1` }) as MyGameView;
const ev = (type: string, parties: string[], systemId?: string): PublicEvent =>
  ({ tick: 1, type, parties, systemId }) as unknown as PublicEvent;

describe('Sovereign brief helpers', () => {
  it('accepts the default brief and a valid custom persona', () => {
    expect(validateBrief(EMPTY_BRIEF)).toEqual({});
    expect(validateBrief({ ...EMPTY_BRIEF, preset: 'custom', customPersona: 'Patient trader.' })).toEqual({});
  });

  it('enforces the server caps client-side', () => {
    expect(validateBrief({ ...EMPTY_BRIEF, preset: 'custom', customPersona: '  ' }).persona).toBeDefined();
    expect(validateBrief({ ...EMPTY_BRIEF, preset: 'custom', customPersona: 'x'.repeat(MAX_PERSONA_CHARS + 1) }).persona).toContain('2000');
    expect(validateBrief({ ...EMPTY_BRIEF, goals: Array(MAX_LIST_ENTRIES + 1).fill('g') }).goals).toContain('12');
    expect(validateBrief({ ...EMPTY_BRIEF, constraints: ['x'.repeat(MAX_ENTRY_CHARS + 1)] }).constraints).toContain('280');
    // Blank rows do not count toward the cap.
    expect(validateBrief({ ...EMPTY_BRIEF, goals: [...Array(MAX_LIST_ENTRIES).fill('g'), '', ' '] })).toEqual({});
  });

  it('builds the attach request, dropping blanks', () => {
    expect(toRequest({ ...EMPTY_BRIEF, preset: 'warlord', goals: [' win ', ''], constraints: [''] })).toEqual({
      personaPreset: 'warlord', goals: ['win'], hardConstraints: [], modelTier: 'SMALL', displayName: null,
    });
    // The name goes out normalised; an emptied field clears it explicitly.
    expect(toRequest({ ...EMPTY_BRIEF, displayName: '  Red   Fleet ' }).displayName).toBe('Red Fleet');
    expect(toRequest({ ...EMPTY_BRIEF, displayName: '   ' }).displayName).toBeNull();
    expect(validateBrief({ ...EMPTY_BRIEF, displayName: 'x<y' }).displayName).toContain('Only letters');
    expect(validateBrief({ ...EMPTY_BRIEF, displayName: 'Red Fleet' }, { otherNames: ['red-fleet'] }).displayName).toContain('already has that name');
    const custom = toRequest({ ...EMPTY_BRIEF, preset: 'custom', customPersona: ' Quiet. ', tier: 'LARGE' });
    expect(custom.customPersona).toBe('Quiet.');
    expect(custom.personaPreset).toBeUndefined();
    expect(custom.modelTier).toBe('LARGE');
  });

  it('predicts the seat the server will assign', () => {
    expect(predictSeat([row('f1', 'SCRIPTED'), row('f2', 'LLM')])?.factionId).toBe('f2');
    expect(predictSeat([row('f1', 'SCRIPTED', true), row('f2', 'SCRIPTED')])?.factionId).toBe('f2');
    expect(predictSeat([row('f1', 'LLM', true), row('f2', 'LLM', false, 'ELIMINATED')])).toBeNull();
  });
});

describe('create-match seed validation', () => {
  it('allows blank and whole numbers only, within the JSON-safe range', () => {
    expect(seedError('')).toBeNull();
    expect(seedError(' 42 ')).toBeNull();
    expect(seedError('-7')).toBeNull();
    expect(seedError('4.2')).not.toBeNull();
    expect(seedError('abc')).not.toBeNull();
    expect(seedError('9007199254740993')).not.toBeNull();
  });
});

describe('match pickers', () => {
  const games = [{ gameId: 'c', status: 'CONCLUDED' }, { gameId: 'p', status: 'PAUSED' }, { gameId: 'r', status: 'RUNNING' }];

  it('spectate reopens the last match, else prefers a live one', () => {
    expect(pickMatch(games, 'c')).toBe('c');
    expect(pickMatch(games, 'gone')).toBe('r');
    expect(pickMatch(games.slice(0, 2), '')).toBe('p');
    expect(pickMatch(games.slice(0, 1), '')).toBe('c');
    expect(pickMatch([], 'x')).toBeNull();
  });

  it('empire honours ?game=, then the open session, then memory, then a live seat', () => {
    const owned = [mine('c', 'CONCLUDED'), mine('r', 'RUNNING')];
    expect(pickEmpireMatch(owned, 'c', 'r', '')).toBe('c');
    expect(pickEmpireMatch(owned, 'not-mine', 'c', 'r')).toBe('c');
    expect(pickEmpireMatch(owned, '', '', 'c')).toBe('c');
    expect(pickEmpireMatch(owned, '', '', '')).toBe('r');
    expect(pickEmpireMatch([], 'c', 'c', 'c')).toBeNull();
  });
});

describe('frameSystems', () => {
  const at = (x?: number, y?: number): SystemOverlay => ({ systemId: 's', x, y }) as unknown as SystemOverlay;

  it('returns null when nothing is placed', () => {
    expect(frameSystems([], 1000)).toBeNull();
    expect(frameSystems([at()], 1000)).toBeNull();
  });

  it('centres on the territory and zooms in further for a tighter cluster', () => {
    const wide = frameSystems([at(-200, 0), at(200, 100)], 1000);
    const tight = frameSystems([at(-20, 0), at(20, 10)], 1000);
    expect(wide).toMatchObject({ x: 0, y: 50 });
    expect(tight!.z).toBeGreaterThan(wide!.z);
  });

  it('clamps the zoom for a single system and for a galaxy-wide spread', () => {
    expect(frameSystems([at(5, 5)], 1000)!.z).toBeLessThanOrEqual(7);
    expect(frameSystems([at(-1000, -1000), at(1000, 1000)], 1000)!.z).toBe(0);
  });
});

describe('event sentences', () => {
  const names: Record<string, string> = { a: 'Alpha', b: 'Beta' };
  const nameOf = (id: string) => names[id] ?? id;

  it('reads as plain English with faction and system names, never raw ids', () => {
    expect(eventSentence(ev('WarDeclared', ['a', 'b']), nameOf)).toBe('Alpha declared war on Beta');
    expect(eventSentence(ev('ColonyFounded', ['a'], 'sys-123456'), nameOf)).toBe(`Alpha founded a colony at ${systemName('sys-123456')}`);
    expect(eventSentence(ev('SystemCaptured', ['a', 'b'], 'sys-123456'), nameOf)).toBe(`Alpha captured ${systemName('sys-123456')} from Beta`);
    expect(eventSentence(ev('BattleResolved', ['a', 'b']), nameOf)).toBe('Battle: Alpha vs Beta');
    expect(eventSentence(ev('FactionEliminated', ['b']), nameOf)).toBe('Beta was eliminated');
  });

  it('degrades gracefully for unknown kinds and missing parties', () => {
    expect(eventSentence(ev('WarDeclared', []), nameOf)).toContain('declared war');
    expect(typeof eventSentence(ev('BrandNewThing', ['a']), nameOf)).toBe('string');
  });

  it('flags milestones for the replay timeline', () => {
    expect(isMilestone(ev('VictoryAchieved', ['a']))).toBe(true);
    expect(isMilestone(ev('RouteEstablished', ['a', 'b']))).toBe(false);
  });
});

describe('problemMessage', () => {
  it('surfaces the RFC 9457 detail, then the title, then a fallback', () => {
    expect(problemMessage(new HttpErrorResponse({ status: 409, error: { detail: 'Brief is locked.' } }))).toBe('Brief is locked.');
    expect(problemMessage(new HttpErrorResponse({ status: 400, error: { title: 'Bad Request' } }))).toBe('Bad Request (400)');
    expect(problemMessage(new HttpErrorResponse({ status: 0 }), 'offline')).toBe('offline');
    expect(problemMessage(new HttpErrorResponse({ status: 500 }))).toBe('Request failed (500).');
    expect(problemMessage(new Error('x'), 'fallback')).toBe('fallback');
  });
});
