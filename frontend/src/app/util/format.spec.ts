import { compact, humanize, interval, percent, reputation, shortId, signed } from './format';
import { fleetName, planetName, planetOrbitOf, starIdOf, systemName } from './system-names';
import { seatTypeLabel, statusChip } from './status';

describe('format', () => {
  it('compacts numbers without losing small values', () => {
    expect(compact(0)).toBe('0');
    expect(compact(950)).toBe('950');
    expect(compact(1240)).toBe('1.24k');
    expect(compact(12_400)).toBe('12.4k');
    expect(compact(3_400_000)).toBe('3.4M');
    expect(compact(2_000_000_000)).toBe('2B');
    expect(compact(null)).toBe('—');
    expect(compact(Number.NaN)).toBe('—');
  });

  it('signs per-tick deltas with a real minus and an explicit zero', () => {
    expect(signed(12)).toBe('+12');
    expect(signed(-3.52)).toBe('−3.5');
    expect(signed(0)).toBe('±0');
    expect(signed(0.01)).toBe('±0');
    expect(signed(undefined)).toBe('');
  });

  it('formats the small helpers', () => {
    expect(percent(0.42)).toBe('42%');
    expect(shortId('71426937-aaaa-bbbb')).toBe('71426937');
    expect(shortId(null)).toBe('—');
    expect(humanize('NON_AGGRESSION')).toBe('Non aggression');
    expect(humanize('techResearching')).toBe('Tech researching');
    expect(reputation(-15)).toBe('−15');
    expect(reputation(2.44)).toBe('+2.4');
    expect(reputation(0)).toBe('0');
    expect(interval(1000)).toBe('1s');
    expect(interval(2500)).toBe('2.5s');
    expect(interval(500)).toBe('500ms');
  });
});

describe('system-names', () => {
  const id = 'sys-11619982535950463576';

  it('derives the same readable name from a system id in any form', () => {
    const name = systemName(id);
    expect(name).toMatch(/^[A-Z][a-z]+ 576$/);
    expect(systemName('11619982535950463576')).toBe(name);
    expect(systemName(id)).toBe(name);
    expect(systemName(null)).toBe('Unknown system');
  });

  it('gives different systems different names', () => {
    const names = new Set(Array.from({ length: 200 }, (_, i) => systemName(`sys-${i * 7919 + 1000}`)));
    expect(names.size).toBeGreaterThan(195);
  });

  it('names planets and fleets from their ids', () => {
    expect(starIdOf(`${id}-p2`)).toBe('11619982535950463576');
    expect(planetOrbitOf(`${id}-p2`)).toBe(2);
    expect(planetOrbitOf(id)).toBeNull();
    expect(planetName(`${id}-p2`)).toBe(`${systemName(id)} III`);
    expect(fleetName('fleet-4')).toBe('Fleet 4');
    expect(fleetName('armada')).toBe('armada');
  });
});

describe('status', () => {
  it('maps every lifecycle status to a chip', () => {
    expect(statusChip('RUNNING')).toEqual({ label: 'Running', cls: 'sc-chip--good' });
    expect(statusChip('paused').label).toBe('Paused');
    expect(statusChip('CREATED').label).toBe('Lobby');
    expect(statusChip('CONCLUDED').cls).toBe('sc-chip--solid');
    expect(statusChip('WEIRD').label).toBe('WEIRD');
    expect(statusChip(null).label).toBe('Unknown');
  });

  it('labels seat types', () => {
    expect(seatTypeLabel('LLM')).toBe('LLM Sovereign');
    expect(seatTypeLabel('AGGRESSIVE')).toBe('Aggressive bot');
    expect(seatTypeLabel(undefined)).toBe('—');
  });
});
