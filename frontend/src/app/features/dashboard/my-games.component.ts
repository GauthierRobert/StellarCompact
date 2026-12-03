import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  OnInit,
  inject,
  signal,
} from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import { AuthService } from '../../services/auth.service';
import { MeRestClientService, type MyGameView } from '../../services/me-rest-client.service';
import { statusChip } from '../../util/status';
import { shortId as shortIdFmt } from '../../util/format';

/**
 * Dashboard component -- shows the authenticated user's game list (feat/dev-jwt-auth).
 *
 * Mounted at /me (protected by authGuard). Auto-refreshes every 4 s so the
 * user sees tick and status changes evolve in near-real-time. Each row links
 * to /spectate/:gameId ("Watch").
 *
 * Constraints (angular21-signals skill):
 * - Standalone component; no NgModules.
 * - All state in signals; zoneless CD.
 * - inject() not constructor DI.
 * - Display-only: never mutates game state.
 */
@Component({
  selector: 'app-my-games',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <div class="sc-page">
      <header class="sc-page-head">
        <div>
          <span class="sc-eyebrow">Commander <span class="dash-username">{{ username() }}</span></span>
          <h1 class="sc-h1">My Sovereigns</h1>
          <p class="sc-lead">Every seat you own. Open one to watch your Sovereign's empire from the inside.</p>
        </div>
        <div class="sc-row-wrap">
          <a class="sc-btn sc-btn--primary" routerLink="/config">Claim a seat</a>
          <button type="button" class="sc-btn dash-logout-btn" (click)="onLogout()">Sign out</button>
        </div>
      </header>

      @if (error(); as e) {
        <div class="sc-notice sc-notice--error dash-error" role="alert"><span>{{ e }}</span></div>
      }

      @if (!loaded() && !error()) {
        <span class="sc-skel sc-skel--row"></span><span class="sc-skel sc-skel--row"></span>
      } @else if (games().length === 0 && !error()) {
        <div class="sc-panel sc-panel--solid sc-empty dash-empty">
          <span class="sc-empty-title">No Sovereigns yet</span>
          <span>Claim a seat in a match and give your Sovereign its persona, goals and limits.</span>
          <a class="sc-btn sc-btn--primary" routerLink="/matches">Browse matches</a>
        </div>
      } @else {
        <ul class="sc-list cards">
          @for (g of games(); track g.factionId) {
            <li class="sc-panel sc-panel--solid card dash-table-row">
              <div class="card-main">
                <div class="sc-row-wrap">
                  <span class="sc-chip" [class]="'sc-chip ' + chip(g.status).cls">{{ chip(g.status).label }}</span>
                  <span class="card-name" [title]="'Match ' + g.gameId">Match {{ short(g.gameId) }}</span>
                </div>
                <span class="sc-row-sub">
                  {{ g.name || 'Seat ' + g.seatId }} · tick {{ g.tick }} · {{ g.factionCount }} Sovereigns · {{ g.balanceProfile }}
                </span>
              </div>
              <div class="sc-row-wrap">
                <a class="sc-btn sc-btn--sm" [routerLink]="['/config', g.gameId]">Brief</a>
                <a class="sc-btn sc-btn--sm" routerLink="/empire" [queryParams]="{ game: g.gameId }">Empire</a>
                <a class="sc-btn sc-btn--sm sc-btn--primary" [routerLink]="['/spectate', g.gameId]">Watch</a>
              </div>
            </li>
          }
        </ul>
      }
    </div>
  `,
  styles: [
    `
      .cards {
        gap: var(--sp-3);
      }
      .card {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: var(--sp-4);
        padding: var(--sp-4);
      }
      .card-main {
        display: flex;
        flex-direction: column;
        gap: var(--sp-2);
        min-width: 0;
      }
      .card-name {
        font: 600 var(--fs-lg) / 1.2 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
      }
      .dash-username {
        color: #fff;
      }
    `,
  ],
})
export class MyGamesComponent implements OnInit, OnDestroy {
  private readonly auth = inject(AuthService);
  private readonly me = inject(MeRestClientService);
  private readonly router = inject(Router);

  /** Authenticated username (from AuthService signal). */
  readonly username = this.auth.username;
  /** Current game list. */
  readonly games = signal<readonly MyGameView[]>([]);
  /** True while a fetch is in flight. */
  readonly loading = signal<boolean>(false);
  /** True once the first fetch has settled (drives the skeleton). */
  readonly loaded = signal<boolean>(false);
  protected readonly chip = statusChip;
  protected readonly short = shortIdFmt;
  /** Non-null if the last fetch failed. */
  readonly error = signal<string | null>(null);

  private _pollInterval: ReturnType<typeof setInterval> | null = null;

  ngOnInit(): void {
    void this._fetchGames();
    // Auto-refresh every 4 s so the user sees tick / status evolve.
    this._pollInterval = setInterval(() => {
      void this._fetchGames();
    }, 4000);
  }

  ngOnDestroy(): void {
    if (this._pollInterval !== null) {
      clearInterval(this._pollInterval);
      this._pollInterval = null;
    }
  }

  onLogout(): void {
    this.auth.logout();
    void this.router.navigate(['/login']);
  }

  // ---- display helpers ----

  shortId(id: string): string {
    return id.length > 14 ? id.slice(0, 14) + '…' : id;
  }

  statusClass(status: string): string {
    const s = status.toLowerCase();
    if (s === 'running') return 'running';
    if (s === 'paused') return 'paused';
    if (s === 'concluded' || s === 'archived') return 'concluded';
    return 'other';
  }

  // ---- private ----

  private async _fetchGames(): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    try {
      const resp = await this.me.fetchMyGames();
      this.games.set(resp.games);
    } catch {
      this.error.set('Could not load your games. Retrying...');
    } finally {
      this.loaded.set(true);
      this.loading.set(false);
    }
  }
}
