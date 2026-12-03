import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { vi } from 'vitest';
import { AuthService } from './auth.service';

const STORAGE_KEY = 'stellar-compact.auth';

function setup(): { auth: AuthService; ctrl: HttpTestingController } {
  TestBed.configureTestingModule({
    providers: [provideZonelessChangeDetection(), provideHttpClient(), provideHttpClientTesting()],
  });
  return { auth: TestBed.inject(AuthService), ctrl: TestBed.inject(HttpTestingController) };
}

describe('AuthService', () => {
  afterEach(() => {
    vi.useRealTimers();
    TestBed.resetTestingModule();
    localStorage.removeItem(STORAGE_KEY);
  });

  it('login stores the session and persists it', async () => {
    const { auth, ctrl } = setup();
    const p = auth.login('alice');
    const req = ctrl.expectOne('/api/auth/login');
    expect(req.request.body).toEqual({ username: 'alice' });
    req.flush({
      token: 't1',
      username: 'alice',
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
      tokenType: 'Bearer',
    });
    await p;
    expect(auth.isAuthenticated()).toBe(true);
    expect(auth.username()).toBe('alice');
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY) ?? '{}').token).toBe('t1');
  });

  it('rejects a malformed login response without creating a session', async () => {
    const { auth, ctrl } = setup();
    const p = auth.login('alice');
    ctrl.expectOne('/api/auth/login').flush({ username: 'alice' });
    await expect(p).rejects.toThrow();
    expect(auth.isAuthenticated()).toBe(false);
  });

  it('drops an expired stored session on start', () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        token: 't',
        username: 'a',
        expiresAt: new Date(Date.now() - 1).toISOString(),
      }),
    );
    const { auth } = setup();
    expect(auth.isAuthenticated()).toBe(false);
    expect(auth.token()).toBeNull();
  });

  it('ignores a corrupted storage entry', () => {
    localStorage.setItem(STORAGE_KEY, '{not json');
    const { auth } = setup();
    expect(auth.isAuthenticated()).toBe(false);
  });

  it('logs out automatically when the token expires', () => {
    vi.useFakeTimers();
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        token: 't',
        username: 'a',
        expiresAt: new Date(Date.now() + 5_000).toISOString(),
      }),
    );
    const { auth } = setup();
    expect(auth.isAuthenticated()).toBe(true);
    vi.advanceTimersByTime(5_100);
    expect(auth.isAuthenticated()).toBe(false);
    expect(auth.token()).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
  });

  it('follows a logout performed in another tab', () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        token: 't',
        username: 'a',
        expiresAt: new Date(Date.now() + 60_000).toISOString(),
      }),
    );
    const { auth } = setup();
    expect(auth.isAuthenticated()).toBe(true);
    localStorage.removeItem(STORAGE_KEY);
    window.dispatchEvent(new StorageEvent('storage', { key: STORAGE_KEY }));
    expect(auth.isAuthenticated()).toBe(false);
  });
});
