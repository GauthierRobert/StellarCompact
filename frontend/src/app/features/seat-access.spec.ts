/**
 * Seat claiming and match control after the security review (finding 1):
 * join policy + join code, creator-only controls, and the "before the first
 * start only" rule — as the UI presents them. The server stays the authority.
 */
import { provideZonelessChangeDetection, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';
import { FactionConfigService } from '../services/faction-config.service';
import {
  MatchRestClientService,
  type FactionRow,
  type GameSummary,
  type MatchAccess,
} from '../services/match-rest-client.service';
import { MeRestClientService } from '../services/me-rest-client.service';
import { ConfigComponent, saveError } from './config/config.component';
import { CreateMatchDialogComponent, createError } from './matches/create-match-dialog.component';

const GAME = 'aaaaaaaa-0000-4000-8000-000000000001';
const game = (status: string, joinPolicy: 'open' | 'invite'): GameSummary =>
  ({ gameId: GAME, gameSeed: 1, status, tick: 0, balanceProfile: 'small-default', factions: ['faction-1', 'faction-2'], joinPolicy }) as GameSummary;
const seat = (factionId: string, configured = false): FactionRow =>
  ({ factionId, name: factionId, tint: '#fff', seatType: 'LLM', status: 'ACTIVE', score: 0, rank: 1, systems: 1, configured }) as FactionRow;
const access = (over: Partial<MatchAccess> = {}): MatchAccess => ({
  gameId: GAME,
  joinPolicy: 'invite',
  joinable: true,
  directivesLocked: false,
  isCreator: false,
  canControl: false,
  ...over,
});

describe('ConfigComponent — claiming a seat', () => {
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

  beforeEach(() => {
    vi.clearAllMocks();
    rest.fetchFactions.mockResolvedValue([seat('faction-1'), seat('faction-2')]);
    me.fetchMyGames.mockResolvedValue({ username: 'bob', games: [] });
    svc.attach.mockResolvedValue({ factionId: `${GAME}:faction-1`, gameId: GAME, seatId: 'faction-1' });
  });
  afterEach(() => TestBed.resetTestingModule());

  it('asks a guest of an invite-only match for the join code and sends it with the claim', async () => {
    rest.fetchGameList.mockResolvedValue([game('CREATED', 'invite')]);
    rest.fetchAccess.mockResolvedValue(access());
    const { el, cmp, settle } = await render();

    expect(cmp.needsCode()).toBe(true);
    const input = el.querySelector<HTMLInputElement>('.code-input');
    expect(input).not.toBeNull();
    expect(el.textContent).toContain('Invite only');

    // No code: nothing is sent and the field says what is missing.
    await cmp.save();
    await settle();
    expect(svc.attach).not.toHaveBeenCalled();
    expect(el.textContent).toContain('Enter the join code you were given.');

    cmp.setJoinCode(' abcdefgh23456777 ');
    await cmp.save();
    await settle();
    expect(svc.attach).toHaveBeenCalledTimes(1);
    expect(svc.attach.mock.calls[0][2]).toBe('ABCDEFGH23456777');
    expect(cmp.seatId()).toBe('faction-1');
    expect(cmp.joinCode()).toBe('');
  });

  it('explains a refused join code', async () => {
    rest.fetchGameList.mockResolvedValue([game('CREATED', 'invite')]);
    rest.fetchAccess.mockResolvedValue(access());
    svc.attach.mockRejectedValue({ status: 403 });
    const { el, cmp, settle } = await render();
    cmp.setJoinCode('WRONGWRONGWRONG2');
    await cmp.save();
    await settle();
    expect(cmp.seatId()).toBeNull();
    expect(el.querySelector('.sc-notice--error')?.textContent).toContain('That join code is not valid');
  });

  it('never asks the creator for a code, and shows them the code to share', async () => {
    rest.fetchGameList.mockResolvedValue([game('CREATED', 'invite')]);
    rest.fetchAccess.mockResolvedValue(access({ isCreator: true, canControl: true, joinCode: 'SHAREME234567ABC' }));
    const { el, cmp, settle } = await render();
    expect(cmp.needsCode()).toBe(false);
    expect(el.querySelector('.code-input')).toBeNull();
    expect(el.querySelector('.side-code')?.textContent).toBe('SHAREME234567ABC');
    await cmp.save();
    await settle();
    expect(svc.attach.mock.calls[0][2]).toBeUndefined();
  });

  it('asks nobody for a code in an open match', async () => {
    rest.fetchGameList.mockResolvedValue([game('CREATED', 'open')]);
    rest.fetchAccess.mockResolvedValue(access({ joinPolicy: 'open' }));
    const { el, cmp } = await render();
    expect(cmp.needsCode()).toBe(false);
    expect(el.querySelector('.code-input')).toBeNull();
    expect(el.textContent).toContain('Open to anyone signed in');
  });

  it('closes the seats of a match that has started — even while it is paused', async () => {
    rest.fetchGameList.mockResolvedValue([game('PAUSED', 'open')]);
    rest.fetchAccess.mockResolvedValue(access({ joinPolicy: 'open', joinable: false, directivesLocked: true }));
    const { el, cmp, settle } = await render();
    expect(cmp.closed()).toBe(true);
    expect(cmp.readOnly()).toBe(true);
    expect(el.textContent).toContain('Seats are closed.');
    expect(el.querySelector<HTMLButtonElement>('form button[type=submit]')?.disabled).toBe(true);
    await cmp.save();
    await settle();
    expect(svc.attach).not.toHaveBeenCalled();
  });

  it('locks an owned brief from the first start, and offers no pause-to-unlock', async () => {
    rest.fetchGameList.mockResolvedValue([game('PAUSED', 'open')]);
    rest.fetchAccess.mockResolvedValue(access({ joinPolicy: 'open', joinable: false, directivesLocked: true }));
    me.fetchMyGames.mockResolvedValue({ username: 'bob', games: [{ gameId: GAME, seatId: 'faction-1' }] });
    svc.getConfig.mockResolvedValue({ owner: true, persona: 'merchant', goals: ['g'], hardConstraints: [], modelTier: 'SMALL' });
    const { el, cmp } = await render();
    expect(cmp.locked()).toBe(true);
    expect(el.textContent).toContain('Locked since the match started.');
    expect(Array.from(el.querySelectorAll('button')).some((b) => /pause/i.test(b.textContent ?? ''))).toBe(false);
  });
});

describe('save / create error copy', () => {
  it('tells a first-time claim from a re-brief, and a bad code from a full match', () => {
    expect(saveError(409, true, false)).toContain('seats can no longer be claimed');
    expect(saveError(409, false, false)).toContain('locked until the match concludes');
    expect(saveError(403, true, true)).toContain('join code is not valid');
    expect(saveError(403, true, false)).toBe('No seat is free in this match.');
    expect(saveError(401, true, false)).toContain('Sign in again');
    expect(saveError(429, true, false)).toContain('Wait a moment');
    expect(saveError(500, true, false)).toBeNull();
  });

  it('names a quota refusal on create', () => {
    expect(createError({ status: 401 })).toBe('Sign in to create a match.');
    expect(createError({ status: 429 })).toContain('You have reached a limit');
  });
});

describe('CreateMatchDialogComponent — join policy', () => {
  const rest = {
    createGame: vi.fn(),
    startGame: vi.fn(),
    fetchLlmStatus: vi.fn().mockResolvedValue({ provider: 'OLLAMA', reachable: true, defaultTier: 'SMALL' }),
  };
  function make() {
    TestBed.configureTestingModule({
      imports: [CreateMatchDialogComponent],
      providers: [provideZonelessChangeDetection(), { provide: MatchRestClientService, useValue: rest }],
    });
    const fixture = TestBed.createComponent(CreateMatchDialogComponent);
    fixture.detectChanges();
    const emitted: GameSummary[] = [];
    fixture.componentInstance.created.subscribe((g) => emitted.push(g));
    return { fixture, cmp: fixture.componentInstance, emitted, el: fixture.nativeElement as HTMLElement };
  }
  beforeEach(() => vi.clearAllMocks());
  afterEach(() => TestBed.resetTestingModule());

  it('defaults to invite only and sends the chosen policy', () => {
    const { cmp, el, fixture } = make();
    expect(cmp.request().joinPolicy).toBe('invite');
    const open = Array.from(el.querySelectorAll<HTMLButtonElement>('[role=radio]')).find((b) => b.textContent?.trim() === 'Open');
    open!.click();
    fixture.detectChanges();
    expect(cmp.request().joinPolicy).toBe('open');
    expect(open!.getAttribute('aria-checked')).toBe('true');
  });

  it('shows the join code of an invite-only match before handing the match over, without the code', async () => {
    const { cmp, el, fixture, emitted } = make();
    cmp.startNow.set(false);
    rest.createGame.mockResolvedValue({ ...game('CREATED', 'invite'), joinCode: 'ABCDEFGH23456777' });
    await cmp.submit(new Event('submit'));
    fixture.detectChanges();
    expect(emitted).toEqual([]);
    expect(el.querySelector('.code')?.textContent).toBe('ABCDEFGH23456777');
    expect(el.textContent).toContain('Match created');

    // Closing the step (button, ✕ or Escape all end in the dialog's close event).
    el.querySelector('dialog')!.dispatchEvent(new Event('close'));
    fixture.detectChanges();
    expect(emitted.length).toBe(1);
    expect(emitted[0].gameId).toBe(GAME);
    expect('joinCode' in emitted[0]).toBe(false);
    expect(cmp.invite()).toBeNull();
  });

  it('hands an open match over at once', async () => {
    const { cmp, emitted } = make();
    cmp.startNow.set(false);
    cmp.joinPolicy.set('open');
    rest.createGame.mockResolvedValue(game('CREATED', 'open'));
    await cmp.submit(new Event('submit'));
    expect(rest.createGame.mock.calls[0][0].joinPolicy).toBe('open');
    expect(emitted.length).toBe(1);
  });
});
