/**
 * The spectate HUD strip's "Delayed N ticks" indicator: shown while the server
 * reports a spectator delay for an unfinished match, gone when it is live,
 * concluded or replayed.
 */
import { provideZonelessChangeDetection, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { GameSummary } from '../../services/match-rest-client.service';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { VictoryStore } from '../../stores/victory.store';
import { MatchStripComponent } from './match-strip.component';

const GAME = 'aaaaaaaa-0000-4000-8000-000000000001';
const summary = (over: Partial<GameSummary> = {}): GameSummary =>
  ({ gameId: GAME, gameSeed: 1, status: 'RUNNING', tick: 7, balanceProfile: 'small-default', factions: [], ...over }) as GameSummary;

describe('MatchStripComponent — spectator delay indicator', () => {
  const session = {
    gameId: signal(GAME),
    isReplay: signal(false),
    status: signal('RUNNING'),
    tick: signal(7),
    tickSeenAt: signal(performance.now()),
    tickLagMs: signal<number | null>(4200),
    canControl: signal(false),
    summary: signal<GameSummary | null>(summary()),
    start: () => undefined,
    pause: () => undefined,
    resume: () => undefined,
  };
  const ownerView = { view: signal<unknown>(null), deltas: signal(null) };
  const victory = { rule: signal(null) };

  function render(): HTMLElement {
    TestBed.configureTestingModule({
      imports: [MatchStripComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: MatchSessionStore, useValue: session },
        { provide: OwnerViewStore, useValue: ownerView },
        { provide: VictoryStore, useValue: victory },
      ],
    });
    const fixture = TestBed.createComponent(MatchStripComponent);
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  }
  const chip = (el: HTMLElement): HTMLElement | null => el.querySelector('[data-testid="spectator-delay"]');
  const label = (el: HTMLElement): string | undefined => chip(el)?.querySelector('.delay-long')?.textContent?.trim();

  beforeEach(() => {
    session.isReplay.set(false);
    session.status.set('RUNNING');
    session.summary.set(summary());
    ownerView.view.set(null);
  });
  afterEach(() => TestBed.resetTestingModule());

  it('shows nothing for a live match (no delay reported)', () => {
    expect(chip(render())).toBeNull();
    TestBed.resetTestingModule();
    session.summary.set(summary({ spectatorDelayTicks: 0 }));
    const el = render();
    expect(chip(el)).toBeNull();
    // The live latency read-out is there instead.
    expect(el.querySelector('.tick-sub')?.textContent).toContain('4200 ms');
  });

  it('shows "Delayed N ticks" when the summary reports a delay', () => {
    session.summary.set(summary({ spectatorDelayTicks: 5 }));
    const el = render();
    expect(label(el)).toBe('Delayed 5 ticks');
    expect(chip(el)?.getAttribute('aria-label')).toBe('Delayed 5 ticks');
    // The compact form a phone-width strip shows instead.
    expect(chip(el)?.querySelector('.delay-short')?.textContent?.trim()).toBe('−5T');
    expect(chip(el)?.getAttribute('title')).toContain('5 ticks behind');
    // A delayed heartbeat's age is not a latency: no "ms" read-out next to the tick.
    expect(el.querySelector('.tick-sub')).toBeNull();
  });

  it('uses the singular for one tick and tells an owner their own view is live', () => {
    session.summary.set(summary({ spectatorDelayTicks: 1 }));
    session.status.set('PAUSED');
    ownerView.view.set({ self: { stockpiles: { energy: 1, minerals: 1, food: 1, tech: 1, influence: 1 } } });
    const el = render();
    expect(label(el)).toBe('Delayed 1 tick');
    expect(chip(el)?.getAttribute('title')).toContain('Your own Sovereign view is live');
  });

  it('drops the indicator once the match concludes, and in replay', () => {
    session.summary.set(summary({ spectatorDelayTicks: 5 }));
    session.status.set('CONCLUDED');
    expect(chip(render())).toBeNull();
    TestBed.resetTestingModule();
    session.status.set('RUNNING');
    session.isReplay.set(true);
    expect(chip(render())).toBeNull();
  });

  it('ignores a malformed value', () => {
    session.summary.set(summary({ spectatorDelayTicks: 'soon' as unknown as number }));
    expect(chip(render())).toBeNull();
    TestBed.resetTestingModule();
    session.summary.set(summary({ spectatorDelayTicks: -3 }));
    expect(chip(render())).toBeNull();
  });
});
