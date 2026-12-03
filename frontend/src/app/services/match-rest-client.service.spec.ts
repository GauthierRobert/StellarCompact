import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { MatchRestClientService } from './match-rest-client.service';

describe('MatchRestClientService', () => {
  let svc: MatchRestClientService;
  let ctrl: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideZonelessChangeDetection(),
        provideHttpClient(),
        provideHttpClientTesting(),
      ],
    });
    svc = TestBed.inject(MatchRestClientService);
    ctrl = TestBed.inject(HttpTestingController);
  });

  afterEach(() => TestBed.resetTestingModule());

  const summary = {
    gameId: 'g1',
    gameSeed: 42,
    status: 'RUNNING',
    tick: 3,
    balanceProfile: 'small-default',
    factions: ['F1', 'F2'],
  };

  it('distinguishes a missing match from an unreachable server, then recovers', async () => {
    let p = svc.fetchGameSummary('g1');
    ctrl.expectOne('/api/games/g1').flush('x', { status: 404, statusText: 'Not Found' });
    await p;
    expect(svc.loadError()).toBe('not-found');

    p = svc.fetchGameSummary('g1');
    ctrl.expectOne('/api/games/g1').flush('x', { status: 503, statusText: 'Unavailable' });
    await p;
    expect(svc.loadError()).toBe('unreachable');

    p = svc.fetchGameSummary('g1');
    ctrl.expectOne('/api/games/g1').flush(summary);
    await p;
    expect(svc.loadError()).toBeNull();
    expect(svc.gameSummary()?.tick).toBe(3);
  });

  it('keeps the last good summary when a poll fails', async () => {
    let p = svc.fetchGameSummary('g1');
    ctrl.expectOne('/api/games/g1').flush(summary);
    await p;
    p = svc.fetchGameSummary('g1');
    ctrl.expectOne('/api/games/g1').error(new ProgressEvent('error'));
    await p;
    expect(svc.gameSummary()?.gameId).toBe('g1');
    expect(svc.loadError()).toBe('unreachable');
  });

  it('discards a response for a match the user already left', async () => {
    const p = svc.fetchGameSummary('g1');
    const req = ctrl.expectOne('/api/games/g1');
    svc.reset();
    req.flush(summary);
    await p;
    expect(svc.gameSummary()).toBeNull();
    expect(svc.loadError()).toBeNull();
  });

  it('encodes the game id as one path segment', () => {
    void svc.fetchGameSummary('a/b');
    ctrl.expectOne('/api/games/a%2Fb').flush(summary);
  });

  it('reads the public spectator state (victory block) and tolerates a non-object body', async () => {
    let p = svc.fetchSpectatorState('g1');
    ctrl.expectOne('/api/games/g1/state').flush({ gameId: 'g1', victory: { condition: 'DOMINATION' } });
    expect((await p)['victory']).toEqual({ condition: 'DOMINATION' });

    p = svc.fetchSpectatorState('g1');
    ctrl.expectOne('/api/games/g1/state').flush(null);
    expect(await p).toEqual({});
  });
});
