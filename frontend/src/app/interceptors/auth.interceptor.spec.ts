import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { HttpClient, provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Router } from '@angular/router';
import { vi } from 'vitest';
import { authInterceptor, needsBearer } from './auth.interceptor';
import { AuthService } from '../services/auth.service';

const STORAGE_KEY = 'stellar-compact.auth';

function seedSession(expiresInMs: number): void {
  localStorage.setItem(
    STORAGE_KEY,
    JSON.stringify({
      token: 'tok-1',
      username: 'alice',
      expiresAt: new Date(Date.now() + expiresInMs).toISOString(),
    }),
  );
}

describe('needsBearer', () => {
  it('targets same-origin /api paths only', () => {
    expect(needsBearer('/api/me/games')).toBe(true);
    expect(needsBearer('/api/auth/login')).toBe(false);
    expect(needsBearer('/apix/steal')).toBe(false);
    expect(needsBearer('https://other.example/api/me/games')).toBe(false);
    expect(needsBearer('//other.example/api/x')).toBe(false);
  });
});

describe('authInterceptor', () => {
  let http: HttpClient;
  let ctrl: HttpTestingController;
  let router: { url: string; navigate: ReturnType<typeof vi.fn> };

  function setup(): void {
    router = { url: '/me', navigate: vi.fn().mockResolvedValue(true) };
    TestBed.configureTestingModule({
      providers: [
        provideZonelessChangeDetection(),
        provideHttpClient(withInterceptors([authInterceptor])),
        provideHttpClientTesting(),
        { provide: Router, useValue: router },
      ],
    });
    http = TestBed.inject(HttpClient);
    ctrl = TestBed.inject(HttpTestingController);
  }

  afterEach(() => {
    TestBed.resetTestingModule();
    localStorage.removeItem(STORAGE_KEY);
  });

  it('attaches the bearer token to API calls while signed in', () => {
    seedSession(60_000);
    setup();
    http.get('/api/me/games').subscribe();
    const req = ctrl.expectOne('/api/me/games');
    expect(req.request.headers.get('Authorization')).toBe('Bearer tok-1');
    req.flush([]);
  });

  it('sends anonymous requests untouched', () => {
    setup();
    http.get('/api/games').subscribe();
    const req = ctrl.expectOne('/api/games');
    expect(req.request.headers.has('Authorization')).toBe(false);
    req.flush([]);
  });

  it('never sends an expired token (public endpoints would 401)', () => {
    seedSession(-1000);
    setup();
    expect(TestBed.inject(AuthService).isAuthenticated()).toBe(false);
    http.get('/api/games').subscribe();
    const req = ctrl.expectOne('/api/games');
    expect(req.request.headers.has('Authorization')).toBe(false);
    req.flush([]);
  });

  it('on 401 clears the session and returns the user to /login with returnUrl', () => {
    seedSession(60_000);
    setup();
    const auth = TestBed.inject(AuthService);
    router.url = '/me/games/g1/config';
    http.get('/api/me/games').subscribe({ error: () => undefined });
    ctrl.expectOne('/api/me/games').flush('nope', { status: 401, statusText: 'Unauthorized' });

    expect(auth.isAuthenticated()).toBe(false);
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
    expect(router.navigate).toHaveBeenCalledWith(['/login'], {
      queryParams: { returnUrl: '/me/games/g1/config' },
    });
  });

  it('on 401 from a public page stays put (spectating continues anonymously)', () => {
    seedSession(60_000);
    setup();
    router.url = '/spectate/g1';
    http.get('/api/games/g1').subscribe({ error: () => undefined });
    ctrl.expectOne('/api/games/g1').flush('nope', { status: 401, statusText: 'Unauthorized' });
    expect(router.navigate).not.toHaveBeenCalled();
  });

  it('leaves the session alone on non-401 errors', () => {
    seedSession(60_000);
    setup();
    http.get('/api/me/games').subscribe({ error: () => undefined });
    ctrl.expectOne('/api/me/games').flush('boom', { status: 500, statusText: 'Server Error' });
    expect(TestBed.inject(AuthService).isAuthenticated()).toBe(true);
  });
});
