import { Injectable, OnDestroy, computed, inject, signal } from '@angular/core';
import { HttpClient } from '@angular/common/http';
import { firstValueFrom } from 'rxjs';

// ---------------------------------------------------------------------------
// Types matching POST /api/auth/login response (docs/specs/rest-api.md)
// ---------------------------------------------------------------------------

interface LoginResponse {
  readonly token: string;
  readonly username: string;
  readonly expiresAt: string;
  readonly tokenType: 'Bearer';
}

/** Shape persisted to localStorage under STORAGE_KEY. */
interface StoredAuth {
  readonly token: string;
  readonly username: string;
  readonly expiresAt: string;
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

const STORAGE_KEY = 'stellar-compact.auth';
/** setTimeout cannot represent delays beyond a signed 32-bit millisecond count. */
const MAX_TIMER_MS = 2 ** 31 - 1;

/**
 * Username-only dev JWT auth service (feat/dev-jwt-auth).
 *
 * Holds three primary signals — token, username, expiresAt — hydrated from
 * localStorage on construction.  The computed `isAuthenticated` is true when a
 * non-expired token is present.  All signal mutations are synchronous so zoneless
 * change detection picks them up immediately.
 *
 * Expiry: a timer fires at `expiresAt` and clears the session, so
 * `isAuthenticated` flips to false the moment the token lapses (a computed
 * cannot observe the wall clock by itself). A `401` on an authenticated call
 * clears it too (see auth.interceptor.ts). Other tabs are followed through the
 * `storage` event, so signing out in one tab signs out all of them.
 *
 * SECURITY NOTE — token storage: the JWT is kept in localStorage, which any
 * script running on this origin can read (XSS => token theft). That is
 * acceptable for the password-less dev identity flow only. The production
 * identity provider (OAuth) must move the credential to an httpOnly, Secure,
 * SameSite cookie (or keep it in memory with silent refresh); nothing else in
 * the app reads the storage key, so that swap is confined to this service.
 * On the WebSocket the token travels in the STOMP CONNECT frame, never in the
 * handshake URL (the server refuses `?access_token=`), so it stays out of
 * proxy/access logs.
 *
 * Only /api endpoints that require auth are intercepted (see auth.interceptor.ts).
 * Anonymous spectator reads (GET /api/games/**, tiles, /ws/**) remain open.
 */
@Injectable({ providedIn: 'root' })
export class AuthService implements OnDestroy {
  private readonly http = inject(HttpClient);

  // ---- primary signals ----

  private readonly _token = signal<string | null>(null);
  private readonly _username = signal<string | null>(null);
  private readonly _expiresAt = signal<string | null>(null);

  readonly token = this._token.asReadonly();
  readonly username = this._username.asReadonly();
  readonly expiresAt = this._expiresAt.asReadonly();

  // ---- derived ----

  /**
   * True when a non-expired token is present. Kept truthful over time by the
   * expiry timer, which clears the token when it lapses.
   */
  readonly isAuthenticated = computed(() => !!this._token() && !this._isExpired());

  private expiryTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly onStorage = (e: StorageEvent): void => {
    if (e.key === STORAGE_KEY || e.key === null) {
      this._hydrate();
    }
  };

  // ---- construction: hydrate from localStorage ----

  constructor() {
    this._hydrate();
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('storage', this.onStorage);
    }
  }

  ngOnDestroy(): void {
    this._clearExpiryTimer();
    if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
      window.removeEventListener('storage', this.onStorage);
    }
  }

  // ---- public API ----

  /**
   * POST /api/auth/login with the given username.
   * On success, updates signals and persists to localStorage.
   * Throws on HTTP error (400 for invalid username, 5xx, network).
   */
  async login(username: string): Promise<void> {
    const resp = await firstValueFrom(
      this.http.post<LoginResponse>('/api/auth/login', { username }),
    );
    if (
      !resp ||
      typeof resp.token !== 'string' ||
      !resp.token ||
      typeof resp.expiresAt !== 'string'
    ) {
      throw new Error('Malformed login response');
    }
    this._set(
      resp.token,
      typeof resp.username === 'string' ? resp.username : username,
      resp.expiresAt,
    );
    this._persist();
  }

  /** Clear all auth state and remove the localStorage entry. */
  logout(): void {
    this._set(null, null, null);
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.removeItem(STORAGE_KEY);
      }
    } catch {
      // Storage unavailable (private mode / disabled): in-memory state is cleared.
    }
  }

  // ---- private helpers ----

  /** Load (or drop) the session from storage. Also used for cross-tab sync. */
  private _hydrate(): void {
    if (typeof localStorage === 'undefined') return; // SSR guard
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      if (!raw) {
        if (this._token() !== null) this._set(null, null, null);
        return;
      }
      const stored = JSON.parse(raw) as Partial<StoredAuth> | null;
      if (
        !stored ||
        typeof stored.token !== 'string' ||
        typeof stored.username !== 'string' ||
        typeof stored.expiresAt !== 'string' ||
        !stored.token ||
        !stored.username ||
        // Drop stale tokens immediately rather than relying on 401 later.
        this._isPast(stored.expiresAt)
      ) {
        if (this._token() !== null) this._set(null, null, null);
        return;
      }
      this._set(stored.token, stored.username, stored.expiresAt);
    } catch {
      // Corrupted entry / storage unavailable — ignore and start fresh.
    }
  }

  private _set(token: string | null, username: string | null, expiresAt: string | null): void {
    this._token.set(token);
    this._username.set(username);
    this._expiresAt.set(expiresAt);
    this._scheduleExpiry(expiresAt);
  }

  /** Arm a timer that ends the session exactly when the token expires. */
  private _scheduleExpiry(expiresAt: string | null): void {
    this._clearExpiryTimer();
    if (!expiresAt) return;
    const ms = new Date(expiresAt).getTime() - Date.now();
    if (!Number.isFinite(ms)) return;
    if (ms <= 0) {
      return; // already expired: _isExpired() reports it; callers will log out
    }
    this.expiryTimer = setTimeout(
      () => {
        this.expiryTimer = null;
        if (this._isExpired()) {
          this.logout();
        } else {
          this._scheduleExpiry(this._expiresAt()); // clamped long delay: re-arm
        }
      },
      Math.min(ms, MAX_TIMER_MS),
    );
  }

  private _clearExpiryTimer(): void {
    if (this.expiryTimer !== null) {
      clearTimeout(this.expiryTimer);
      this.expiryTimer = null;
    }
  }

  private _isExpired(): boolean {
    const exp = this._expiresAt();
    if (!exp) return true;
    return this._isPast(exp);
  }

  private _isPast(isoString: string): boolean {
    const t = new Date(isoString).getTime();
    // An unparseable expiry is treated as expired (fail closed).
    return !Number.isFinite(t) || t <= Date.now();
  }

  private _persist(): void {
    const token = this._token();
    const username = this._username();
    const expiresAt = this._expiresAt();
    if (typeof localStorage === 'undefined' || !token || !username || !expiresAt) return;
    const stored: StoredAuth = { token, username, expiresAt };
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(stored));
    } catch {
      // Quota / private mode: the session simply does not survive a reload.
    }
  }
}
