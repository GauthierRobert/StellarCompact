import { ownershipAt } from './match-session.store';
import type { PublicEvent } from './events.store';
import type { SystemOverlay } from './overlay.store';

const sys = (systemId: string, owner: string | null): SystemOverlay =>
  ({ systemId, ownerFactionId: owner, activityLevel: 2, battle: true, blockaded: true, fleets: ['f'], asOfTick: 99 }) as unknown as SystemOverlay;
const ev = (tick: number, type: string, systemId: string, ...parties: string[]): PublicEvent =>
  ({ tick, type, systemId, parties }) as unknown as PublicEvent;

describe('ownershipAt (replay territory from the public event log)', () => {
  const base = [sys('home', 'A'), sys('colony', 'B'), sys('taken', 'B')];
  const log = [
    ev(3, 'ColonyFounded', 'colony', 'A'),
    ev(5, 'ColonyFounded', 'taken', 'A'),
    ev(8, 'SystemCaptured', 'colony', 'B', 'A'),
    ev(9, 'SystemCaptured', 'taken', 'B', 'A'),
    ev(9, 'WarDeclared', 'home', 'B', 'A'),
  ];
  const owners = (tick: number) => Object.fromEntries(ownershipAt(base, log, tick).map((s) => [s.systemId, s.ownerFactionId]));

  it('keeps systems that never changed hands (home systems)', () => {
    expect(owners(0)['home']).toBe('A');
    expect(owners(50)['home']).toBe('A');
  });

  it('shows a system unowned before its first ownership event', () => {
    expect(owners(2)).toEqual({ home: 'A', colony: null, taken: null });
  });

  it('applies colonies and captures up to the requested tick', () => {
    expect(owners(5)).toEqual({ home: 'A', colony: 'A', taken: 'A' });
    expect(owners(8)).toEqual({ home: 'A', colony: 'B', taken: 'A' });
    expect(owners(9)).toEqual({ home: 'A', colony: 'B', taken: 'B' });
  });

  it('clears state the public history does not carry', () => {
    const s = ownershipAt(base, log, 4)[0];
    expect(s.blockaded).toBe(false);
    expect(s.fleets).toEqual([]);
    expect(s.activityLevel).toBe(0);
    expect(s.asOfTick).toBe(4);
  });
});
