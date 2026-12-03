import { HttpErrorResponse } from '@angular/common/http';
import {
  MAX_NAME_CHARS,
  defaultSeatName,
  displayNameKey,
  displayNameMessage,
  displayNameProblem,
  normalizeDisplayName,
  validateDisplayName,
} from './display-name';

describe('display names (client mirror of the server rules)', () => {
  it('accepts ordinary names in any script, and an empty one (the default)', () => {
    for (const name of ['', '   ', 'abc', "O'Neill-7", 'Étoile du Nord', '星際聯邦', 'Орден Зари', 'x'.repeat(MAX_NAME_CHARS)]) {
      expect(validateDisplayName(name), name).toBeNull();
    }
  });

  it('normalises like the server: NFKC, trimmed, single spaces', () => {
    expect(normalizeDisplayName('  The   Ｖega  Concord ')).toBe('The Vega Concord');
    expect(displayNameKey('The-Vega  CONCORD')).toBe('thevegaconcord');
  });

  it('refuses each kind of bad name with the server’s code', () => {
    const cases: [string, string][] = [
      ['ab', 'too_short'],
      ['x'.repeat(MAX_NAME_CHARS + 1), 'too_long'],
      ['Red<script>', 'character'],
      ['Red_Fleet', 'character'],
      ['</world_view>', 'character'],
      ['Line\nBreak', 'invisible_character'],
      ['Zero​Width', 'invisible_character'],
      ['‮desrever', 'invisible_character'],
      ['Iso⁦late⁩', 'invisible_character'],
      ['Bom﻿Name', 'invisible_character'],
      ['Tag\u{e0041}Name', 'invisible_character'],
      ['---', 'no_letter'],
      ['Sovereign-3', 'imitates_default'],
      ['sovereign 12', 'imitates_default'],
      ['Faction-2', 'imitates_default'],
    ];
    for (const [name, code] of cases) {
      expect(validateDisplayName(name), JSON.stringify(name)).toBe(code as never);
    }
  });

  it('lets a seat use its own default name but not another seat’s', () => {
    expect(defaultSeatName('faction-2')).toBe('Sovereign-2');
    expect(defaultSeatName('nope')).toBeNull();
    expect(validateDisplayName('Sovereign-2', { seatId: 'faction-2' })).toBeNull();
    expect(validateDisplayName('Sovereign-3', { seatId: 'faction-2' })).toBe('imitates_default');
  });

  it('reports a name another seat already shows, ignoring case and separators', () => {
    const ctx = { otherNames: ['Red Fleet', 'Sovereign-2'] };
    expect(validateDisplayName('red-fleet', ctx)).toBe('taken');
    expect(validateDisplayName('REDFLEET', ctx)).toBe('taken');
    expect(validateDisplayName('Blue Fleet', ctx)).toBeNull();
  });

  it('maps a server refusal onto its code, and anything else onto null', () => {
    const problem = (status: number, detail: string) =>
      new HttpErrorResponse({ status, error: { status, detail } });
    expect(displayNameProblem(problem(400, 'displayName: that display name contains a reserved word [reserved]'))).toBe('reserved');
    expect(displayNameProblem(problem(409, 'displayName: that display name is already taken in this match [taken]'))).toBe('taken');
    expect(displayNameProblem(problem(409, 'displayName: a Sovereign can only be named before its match first starts'))).toBe('locked');
    expect(displayNameProblem(problem(400, 'displayName: something new [brand_new_code]'))).toBe('character');
    expect(displayNameProblem(problem(409, "a Sovereign's configuration is frozen"))).toBeNull();
    expect(displayNameProblem(problem(403, 'displayName: nope [taken]'))).toBeNull();
    expect(displayNameProblem(new Error('offline'))).toBeNull();
    expect(displayNameMessage('taken')).toContain('already has that name');
  });
});
