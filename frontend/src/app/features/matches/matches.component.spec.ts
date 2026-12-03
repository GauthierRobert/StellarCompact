import { provideZonelessChangeDetection, signal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { vi } from 'vitest';
import { AuthService } from '../../services/auth.service';
import { MatchRestClientService, type GameSummary } from '../../services/match-rest-client.service';
import { MeRestClientService, type MyGameView } from '../../services/me-rest-client.service';
import { MatchSessionStore } from '../../stores/match-session.store';
import { FactionStore, type FactionSnapshot } from '../../stores/faction.store';
import { StandingsPanelComponent } from '../dashboard/standings-panel.component';
import { MatchesComponent } from './matches.component';

const game = (gameId: string, status: string, tick = 0): GameSummary =>
  ({ gameId, gameSeed: 42, status, tick, balanceProfile: 'small-default', factions: ['faction-1', 'faction-2'] }) as GameSummary;

describe('MatchesComponent (lobby)', () => {
  let fixture: ComponentFixture<MatchesComponent>;
  const rest = {
    fetchGameList: vi.fn(),
    fetchLlmStatus: vi.fn().mockResolvedValue({ provider: 'OLLAMA', reachable: false, defaultTier: 'SMALL' }),
    startGame: vi.fn(),
    pauseGame: vi.fn(),
    resumeGame: vi.fn(),
  };
  const authed = signal(false);
  const myGames = signal<readonly MyGameView[] | null>(null);
  const session = { createdHere: vi.fn().mockReturnValue(false), noteCreated: vi.fn() };

  async function render(): Promise<HTMLElement> {
    fixture = TestBed.createComponent(MatchesComponent);
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  }

  beforeEach(() => {
    vi.clearAllMocks();
    authed.set(false);
    myGames.set(null);
    session.createdHere.mockReturnValue(false);
    TestBed.configureTestingModule({
      imports: [MatchesComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: MatchRestClientService, useValue: rest },
        { provide: AuthService, useValue: { isAuthenticated: authed, username: signal('ada') } },
        { provide: MeRestClientService, useValue: { myGames, fetchMyGames: vi.fn().mockResolvedValue([]) } },
        { provide: MatchSessionStore, useValue: session },
      ],
    });
  });
  afterEach(() => fixture?.destroy());

  it('lists matches with status, tick and a spectate link', async () => {
    rest.fetchGameList.mockResolvedValue([game('aaaaaaaa-1', 'RUNNING', 37), game('bbbbbbbb-2', 'CONCLUDED', 500)]);
    const el = await render();
    const text = el.textContent ?? '';
    expect(text).toContain('Match aaaaaaaa');
    expect(text).toContain('Running');
    expect(text).toContain('37');
    expect(text).toContain('Concluded');
    expect(el.querySelector('a[href="/spectate/aaaaaaaa-1"]')).not.toBeNull();
    expect(el.querySelector('a[href="/spectate/bbbbbbbb-2?replay=1"]')).not.toBeNull();
  });

  it('filters by lifecycle bucket', async () => {
    rest.fetchGameList.mockResolvedValue([game('aaaaaaaa-1', 'RUNNING'), game('bbbbbbbb-2', 'CONCLUDED')]);
    const el = await render();
    fixture.componentInstance.filter.set('finished');
    fixture.detectChanges();
    expect(el.textContent).not.toContain('Match aaaaaaaa');
    expect(el.textContent).toContain('Match bbbbbbbb');
    expect(fixture.componentInstance.counts()).toEqual({ all: 2, live: 1, lobby: 0, finished: 1 });
  });

  it('shows an empty state with a way forward', async () => {
    rest.fetchGameList.mockResolvedValue([]);
    const el = await render();
    expect(el.querySelector('.sc-empty')).not.toBeNull();
    expect(el.textContent).toContain('Create match');
  });

  it('surfaces a load failure and recovers on retry', async () => {
    rest.fetchGameList.mockRejectedValueOnce(new Error('down'));
    const el = await render();
    expect(el.querySelector('.sc-notice--error')).not.toBeNull();
    rest.fetchGameList.mockResolvedValue([game('aaaaaaaa-1', 'RUNNING')]);
    await fixture.componentInstance.refresh();
    fixture.detectChanges();
    expect(el.querySelector('.sc-notice--error')).toBeNull();
    expect(el.textContent).toContain('Match aaaaaaaa');
  });

  it('offers match controls only to the creator, never to a mere seat owner', async () => {
    rest.fetchGameList.mockResolvedValue([game('aaaaaaaa-1', 'RUNNING')]);
    let el = await render();
    expect(el.textContent).not.toContain('Pause');
    fixture.destroy();
    // Signed in and owning a seat is not enough: the server answers 403.
    authed.set(true);
    myGames.set([{ gameId: 'aaaaaaaa-1', seatId: 'faction-1' } as MyGameView]);
    el = await render();
    expect(el.textContent).not.toContain('Pause');
    expect(el.textContent).toContain('Your seat');
    fixture.destroy();
    session.createdHere.mockReturnValue(true);
    el = await render();
    expect(el.textContent).toContain('Pause');
  });

  it('takes the word of the server on who may control a match over the local hint', async () => {
    authed.set(true);
    // Created in this browser by someone else's account: the server says no.
    session.createdHere.mockReturnValue(true);
    rest.fetchGameList.mockResolvedValue([{ ...game('aaaaaaaa-1', 'RUNNING'), isCreator: false, canControl: false }]);
    let el = await render();
    expect(el.textContent).not.toContain('Pause');
    fixture.destroy();
    // Created elsewhere (another device), or the caller is an operator.
    session.createdHere.mockReturnValue(false);
    rest.fetchGameList.mockResolvedValue([{ ...game('aaaaaaaa-1', 'RUNNING'), isCreator: true, canControl: true }]);
    el = await render();
    expect(el.textContent).toContain('Pause');
    fixture.destroy();
    // Signed out: no controls whatever the payload says.
    authed.set(false);
    el = await render();
    expect(el.textContent).not.toContain('Pause');
  });

  it('marks invite-only matches and offers a seat only before the start', async () => {
    rest.fetchGameList.mockResolvedValue([
      { ...game('aaaaaaaa-1', 'CREATED'), joinPolicy: 'invite' },
      { ...game('bbbbbbbb-2', 'RUNNING', 9), joinPolicy: 'open' },
    ]);
    const el = await render();
    const rows = Array.from(el.querySelectorAll('li')).filter((li) => li.textContent?.includes('Match '));
    expect(rows[0].textContent).toContain('Invite only');
    expect(rows[0].textContent).toContain('Claim a seat');
    expect(rows[1].textContent).not.toContain('Invite only');
    expect(rows[1].textContent).not.toContain('Claim a seat');
  });

  it('says who may control a match when the server refuses', async () => {
    authed.set(true);
    session.createdHere.mockReturnValue(true);
    rest.fetchGameList.mockResolvedValue([game('aaaaaaaa-1', 'RUNNING')]);
    rest.pauseGame.mockRejectedValue({ status: 403 });
    const el = await render();
    const pause = Array.from(el.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Pause');
    pause!.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(el.textContent).toContain('Only the creator of match aaaaaaaa can pause it.');
  });
});

describe('StandingsPanelComponent', () => {
  const f = (factionId: string, score: number, systemCount: number, extra: Partial<FactionSnapshot> = {}): FactionSnapshot =>
    ({ factionId, name: factionId.toUpperCase(), colour: '#4F9DFF', resources: {}, reputation: 0, systemCount, eliminated: false, score, ...extra }) as FactionSnapshot;

  it('ranks by score, marks the owner and shows eliminated seats', () => {
    TestBed.configureTestingModule({ imports: [StandingsPanelComponent], providers: [provideZonelessChangeDetection()] });
    const store = TestBed.inject(FactionStore);
    store.reset();
    store.applyTick({ tick: 1, factions: [f('a', 100, 1, { rank: 2 }), f('b', 300, 3, { rank: 1 }), f('c', 0, 0, { rank: 3, eliminated: true })] });
    const fixture = TestBed.createComponent(StandingsPanelComponent);
    fixture.componentRef.setInput('youId', 'a');
    fixture.detectChanges();
    const rows = Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('li.row'));
    expect(rows.map((r) => r.querySelector('.name, .sc-h3, strong, span')?.textContent?.trim().length ?? 0).every((n) => n > 0)).toBe(true);
    expect(rows[0].textContent).toContain('B');
    expect(rows[0].textContent).toContain('300');
    expect(rows[1].textContent).toContain('You');
    expect(rows[2].classList.contains('row--out')).toBe(true);
    store.reset();
    fixture.destroy();
  });
});
