/**
 * Naming a Sovereign on the config screen: inline validation that mirrors the
 * server, the request it sends, how a server refusal lands on the field, and
 * that names — untrusted text from other people — are only ever rendered as text.
 */
import { HttpErrorResponse } from '@angular/common/http';
import { provideZonelessChangeDetection, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';
import { FactionConfigService } from '../../services/faction-config.service';
import {
  MatchRestClientService,
  type FactionRow,
  type GameSummary,
  type MatchAccess,
} from '../../services/match-rest-client.service';
import { MeRestClientService } from '../../services/me-rest-client.service';
import { ConfigComponent } from './config.component';

const GAME = 'aaaaaaaa-0000-4000-8000-000000000001';
const HOSTILE = '<img src=x onerror="window.__pwned=1"><b>Bold</b> {{ 7 * 7 }}';
const game = (status: string): GameSummary =>
  ({ gameId: GAME, gameSeed: 1, status, tick: 0, balanceProfile: 'small-default', factions: ['faction-1', 'faction-2'], joinPolicy: 'open' }) as GameSummary;
const seat = (factionId: string, name: string, configured = false): FactionRow =>
  ({ factionId, name, tint: '#fff', seatType: 'LLM', status: 'ACTIVE', score: 0, rank: 1, systems: 1, configured }) as FactionRow;
const access = (over: Partial<MatchAccess> = {}): MatchAccess => ({
  gameId: GAME,
  joinPolicy: 'open',
  joinable: true,
  directivesLocked: false,
  isCreator: false,
  canControl: false,
  ...over,
});
const problem = (status: number, detail: string): HttpErrorResponse =>
  new HttpErrorResponse({ status, error: { status, detail } });

describe('ConfigComponent — naming a Sovereign', () => {
  const rest = {
    fetchGameList: vi.fn(),
    fetchFactions: vi.fn(),
    fetchAccess: vi.fn(),
    fetchLlmStatus: vi.fn().mockResolvedValue({ provider: 'OLLAMA', reachable: true, defaultTier: 'SMALL' }),
  };
  const svc = { attach: vi.fn(), getConfig: vi.fn() };
  const me = { myGames: signal(null), fetchMyGames: vi.fn() };

  async function render(): Promise<{ el: HTMLElement; cmp: ConfigComponent; settle: () => Promise<void> }> {
    TestBed.configureTestingModule({
      imports: [ConfigComponent],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: MatchRestClientService, useValue: rest },
        { provide: FactionConfigService, useValue: svc },
        { provide: MeRestClientService, useValue: me },
        {
          provide: ActivatedRoute,
          useValue: {
            paramMap: of(convertToParamMap({ gameId: GAME })),
            snapshot: { paramMap: convertToParamMap({ gameId: GAME }) },
          },
        },
      ],
    });
    const fixture = TestBed.createComponent(ConfigComponent);
    const settle = async (): Promise<void> => {
      fixture.detectChanges();
      await fixture.whenStable();
      await new Promise((r) => setTimeout(r, 0));
      fixture.detectChanges();
    };
    await settle();
    await settle();
    return { el: fixture.nativeElement as HTMLElement, cmp: fixture.componentInstance, settle };
  }

  function type(el: HTMLElement, value: string): void {
    const input = el.querySelector<HTMLInputElement>('.name-input')!;
    input.value = value;
    input.dispatchEvent(new Event('input'));
  }
  const nameError = (el: HTMLElement): string | null =>
    el.querySelector('[data-testid="name-error"]')?.textContent?.trim() ?? null;

  beforeEach(() => {
    vi.clearAllMocks();
    rest.fetchGameList.mockResolvedValue([game('CREATED')]);
    rest.fetchAccess.mockResolvedValue(access());
    rest.fetchFactions.mockResolvedValue([seat('faction-1', 'Sovereign-1'), seat('faction-2', 'Red Fleet', true)]);
    me.fetchMyGames.mockResolvedValue({ username: 'bob', games: [] });
    svc.attach.mockResolvedValue({
      factionId: `${GAME}:faction-1`, gameId: GAME, seatId: 'faction-1', name: 'The Vega Concord', displayName: 'The Vega Concord',
    });
  });
  afterEach(() => TestBed.resetTestingModule());

  it('offers a name field that defaults to the seat’s Sovereign-N', async () => {
    const { el } = await render();
    const input = el.querySelector<HTMLInputElement>('.name-input');
    expect(input).not.toBeNull();
    expect(input!.value).toBe('');
    expect(input!.placeholder).toBe('Sovereign-1');
    expect(nameError(el)).toBeNull();
    expect(el.textContent).toContain('fixed once the match starts');
  });

  it('validates inline as the owner types and sends nothing while the name is invalid', async () => {
    const { el, cmp, settle } = await render();
    const cases: [string, string][] = [
      ['ab', 'at least 3'],
      ['x'.repeat(25), 'at most 24'],
      ['Red<Fleet>', 'Only letters'],
      ['Zero​Width', 'invisible'],
      ['‮evil', 'invisible'],
      ['Sovereign-2', 'default seat name'],
      ['red-fleet', 'already has that name'],
    ];
    for (const [name, message] of cases) {
      type(el, name);
      await settle();
      expect(nameError(el), JSON.stringify(name)).toContain(message);
      expect(el.querySelector('.name-input')?.getAttribute('aria-invalid')).toBe('true');
      await cmp.save();
      await settle();
    }
    expect(svc.attach).not.toHaveBeenCalled();

    type(el, 'Blue Fleet');
    await settle();
    expect(nameError(el)).toBeNull();
    expect(el.querySelector('.name-input')?.getAttribute('aria-invalid')).toBeNull();
  });

  it('sends the normalised name with the claim and shows what the server stored', async () => {
    const { el, cmp, settle } = await render();
    type(el, '  The   Vega  Concord ');
    await settle();
    await cmp.save();
    await settle();
    expect(svc.attach).toHaveBeenCalledTimes(1);
    expect(svc.attach.mock.calls[0][1].displayName).toBe('The Vega Concord');
    expect(cmp.seatId()).toBe('faction-1');
    expect(cmp.brief().displayName).toBe('The Vega Concord');
    expect(cmp.dirty()).toBe(false);
    expect(el.querySelector<HTMLInputElement>('.name-input')!.value).toBe('The Vega Concord');
  });

  it('clears the name with an explicit null when the field is emptied', async () => {
    me.fetchMyGames.mockResolvedValue({ username: 'bob', games: [{ gameId: GAME, seatId: 'faction-1' }] });
    svc.getConfig.mockResolvedValue({
      factionId: `${GAME}:faction-1`, gameId: GAME, seatId: 'faction-1', configured: true, owner: true,
      persona: 'expansionist', goals: [], hardConstraints: [], modelTier: 'SMALL', name: 'Old Name', displayName: 'Old Name',
    });
    svc.attach.mockResolvedValue({ factionId: `${GAME}:faction-1`, gameId: GAME, seatId: 'faction-1', name: 'Sovereign-1', displayName: null });
    const { el, cmp, settle } = await render();
    expect(el.querySelector<HTMLInputElement>('.name-input')!.value).toBe('Old Name');
    expect(cmp.dirty()).toBe(false);

    type(el, '');
    await settle();
    expect(cmp.dirty()).toBe(true);
    await cmp.save();
    await settle();
    expect(svc.attach.mock.calls[0][1].displayName).toBeNull();
    expect(cmp.brief().displayName).toBe('');
  });

  it('puts a server refusal on the field — and a taken name is not the match lock', async () => {
    const { el, cmp, settle } = await render();
    svc.attach.mockRejectedValue(problem(409, 'displayName: that display name is already taken in this match [taken]'));
    type(el, 'Quiet Meridian');
    await settle();
    await cmp.save();
    await settle();
    expect(nameError(el)).toContain('already has that name');
    expect(cmp.seatId()).toBeNull();
    expect(cmp.readOnly()).toBe(false);
    expect(el.textContent).not.toContain('Seats are closed');
    expect(el.querySelector('.sc-notice--error')?.textContent).toContain('display name was not accepted');
    // The server's own wording is never shown.
    expect(el.textContent).not.toContain('[taken]');

    // Editing the field withdraws the server's verdict; a reserved word comes back as such.
    svc.attach.mockRejectedValue(problem(400, 'displayName: that display name contains a reserved word [reserved]'));
    type(el, 'Admin Fleet');
    await settle();
    expect(nameError(el)).toBeNull();
    await cmp.save();
    await settle();
    expect(nameError(el)).toContain('reserved word');
    expect(cmp.readOnly()).toBe(false);
  });

  it('treats the name lock as the lifecycle lock it is', async () => {
    const { el, cmp, settle } = await render();
    svc.attach.mockRejectedValue(problem(409, 'displayName: a Sovereign can only be named before its match first starts'));
    // The match started while the form was open: the server's next answers say so too.
    rest.fetchGameList.mockResolvedValue([game('RUNNING')]);
    rest.fetchAccess.mockResolvedValue(access({ joinable: false, directivesLocked: true }));
    type(el, 'Too Late');
    await settle();
    await cmp.save();
    await settle();
    expect(nameError(el)).toContain('before its match first starts');
    expect(cmp.readOnly()).toBe(true);
  });

  it('renders other people’s names as text only', async () => {
    rest.fetchFactions.mockResolvedValue([seat('faction-1', 'Sovereign-1'), seat('faction-2', HOSTILE, true)]);
    const { el } = await render();
    const row = Array.from(el.querySelectorAll('.sc-row')).find((r) => r.textContent?.includes('Bold'));
    expect(row).toBeDefined();
    expect(row!.textContent).toContain(HOSTILE);
    expect(el.querySelector('img')).toBeNull();
    expect(el.querySelector('.sc-row b')).toBeNull();
    expect((window as unknown as { __pwned?: number }).__pwned).toBeUndefined();
  });

  it('freezes the field once the match has started', async () => {
    rest.fetchGameList.mockResolvedValue([game('RUNNING')]);
    rest.fetchAccess.mockResolvedValue(access({ joinable: false, directivesLocked: true }));
    me.fetchMyGames.mockResolvedValue({ username: 'bob', games: [{ gameId: GAME, seatId: 'faction-1' }] });
    svc.getConfig.mockResolvedValue({
      factionId: `${GAME}:faction-1`, gameId: GAME, seatId: 'faction-1', configured: true, owner: true,
      persona: 'expansionist', goals: [], hardConstraints: [], modelTier: 'SMALL', name: 'Old Name', displayName: 'Old Name',
    });
    const { el, cmp } = await render();
    expect(cmp.locked()).toBe(true);
    const input = el.querySelector<HTMLInputElement>('.name-input')!;
    expect(input.value).toBe('Old Name');
    expect(input.closest('fieldset')?.disabled).toBe(true);
  });
});
