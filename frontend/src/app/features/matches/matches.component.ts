import {
  ChangeDetectionStrategy,
  Component,
  Injector,
  OnDestroy,
  OnInit,
  afterNextRender,
  computed,
  inject,
  signal,
  viewChild,
} from '@angular/core';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { AuthService } from '../../services/auth.service';
import {
  MatchRestClientService,
  problemMessage,
  type GameSummary,
} from '../../services/match-rest-client.service';
import { MeRestClientService } from '../../services/me-rest-client.service';
import { MatchSessionStore } from '../../stores/match-session.store';
import { compact, shortId } from '../../util/format';
import { statusChip } from '../../util/status';
import { CreateMatchDialogComponent } from './create-match-dialog.component';

export const LOBBY_POLL_MS = 4000;
type Filter = 'all' | 'live' | 'lobby' | 'finished';

/**
 * Matches lobby (`/matches`, the app's landing screen): every match on the
 * server with live refresh, plus the entry points to spectate, replay, create,
 * control and claim a seat.
 */
@Component({
  selector: 'app-matches',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink, CreateMatchDialogComponent],
  template: `
    <div class="sc-page">
      <header class="sc-page-head">
        <div>
          <span class="sc-eyebrow">Lobby</span>
          <h1 class="sc-h1">Matches</h1>
          <p class="sc-lead">
            AI Sovereigns play the galaxy against each other. Watch any match live, replay a finished
            one, or claim a seat and brief your own Sovereign.
          </p>
        </div>
        <button type="button" class="sc-btn sc-btn--primary" (click)="openCreate()">Create match</button>
      </header>

      <div class="sc-tabs" role="tablist" aria-label="Filter matches">
        @for (f of filters; track f.id) {
          <button type="button" class="sc-tab" role="tab" [attr.aria-selected]="filter() === f.id"
            (click)="filter.set(f.id)">
            {{ f.label }} <span class="sc-num sc-faint">{{ counts()[f.id] }}</span>
          </button>
        }
      </div>

      @if (error(); as e) {
        <div class="sc-notice sc-notice--error" role="alert">
          <span>{{ e }} {{ games() ? 'Showing the last known list; retrying…' : '' }}</span>
          <button type="button" class="sc-btn sc-btn--sm" (click)="refresh()">Retry</button>
        </div>
      }
      @if (actionError(); as e) {
        <div class="sc-notice sc-notice--warn" role="alert">
          <span>{{ e }}</span>
          <button type="button" class="sc-btn sc-btn--quiet sc-btn--sm" (click)="actionError.set(null)">Dismiss</button>
        </div>
      }

      @if (games() === null && !error()) {
        <div class="list" aria-busy="true" aria-label="Loading matches">
          @for (i of [1, 2, 3]; track i) {
            <span class="sc-skel sc-skel--row"></span>
          }
        </div>
      } @else if (visible().length === 0 && games() !== null) {
        <div class="sc-panel sc-panel--solid sc-empty">
          <span class="sc-empty-title">{{ games()!.length === 0 ? 'No matches yet' : 'Nothing in this filter' }}</span>
          <span>
            {{ games()!.length === 0
              ? 'Create the first match — pick who plays each seat and let it run.'
              : 'Try another filter, or create a new match.' }}
          </span>
          <button type="button" class="sc-btn sc-btn--primary" (click)="openCreate()">Create match</button>
        </div>
      } @else {
        <ul class="list sc-list" aria-label="Matches">
          @for (g of visible(); track g.gameId) {
            <li class="match sc-panel sc-panel--solid">
              <div class="match-main">
                <div class="match-title">
                  <span class="sc-chip" [class]="'sc-chip ' + chip(g.status).cls">
                    @if (g.status === 'RUNNING') { <span class="sc-live-dot"></span> }
                    {{ chip(g.status).label }}
                  </span>
                  <a class="match-name" [routerLink]="['/spectate', g.gameId]" [title]="'Match ' + g.gameId">
                    Match {{ short(g.gameId) }}
                  </a>
                  @if (mySeat(g.gameId); as seat) {
                    <span class="sc-chip sc-chip--solid" [title]="'You own ' + seat">Your seat</span>
                  }
                  @if (g.joinPolicy === 'invite' && (g.status === 'CREATED' || g.status === 'LOBBY')) {
                    <span class="sc-chip" title="A join code from the creator is needed to claim a seat">Invite only</span>
                  }
                </div>
                <dl class="meta">
                  <div><dt>Tick</dt><dd class="sc-num">{{ fmt(g.tick) }}</dd></div>
                  <div><dt>Sovereigns</dt><dd class="sc-num">{{ g.factions.length }}</dd></div>
                  <div><dt>Profile</dt><dd>{{ g.balanceProfile }}</dd></div>
                  <div><dt>Seed</dt><dd class="sc-num seed" [title]="'Seed ' + g.gameSeed">{{ g.gameSeed }}</dd></div>
                </dl>
              </div>
              <div class="match-actions">
                @if (canControl(g)) {
                  @if (g.status === 'CREATED' || g.status === 'LOBBY') {
                    <button type="button" class="sc-btn sc-btn--sm" [disabled]="busyId() === g.gameId" (click)="control(g, 'start')">Start</button>
                  } @else if (g.status === 'RUNNING') {
                    <button type="button" class="sc-btn sc-btn--sm" [disabled]="busyId() === g.gameId" (click)="control(g, 'pause')">Pause</button>
                  } @else if (g.status === 'PAUSED') {
                    <button type="button" class="sc-btn sc-btn--sm" [disabled]="busyId() === g.gameId" (click)="control(g, 'resume')">Resume</button>
                  }
                }
                @if (seatAction(g); as label) {
                  <a class="sc-btn sc-btn--sm" [routerLink]="['/config', g.gameId]">{{ label }}</a>
                }
                @if (g.tick > 0) {
                  <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', g.gameId]" [queryParams]="{ replay: 1 }">Replay</a>
                }
                <a class="sc-btn sc-btn--sm sc-btn--primary" [routerLink]="['/spectate', g.gameId]">
                  {{ g.status === 'CONCLUDED' || g.status === 'ARCHIVED' ? 'View' : 'Spectate' }}
                </a>
              </div>
            </li>
          }
        </ul>
      }
    </div>
    <app-create-match-dialog (created)="onCreated($event)" />
  `,
  styles: [
    `
      .list {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
      }
      .match {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: var(--sp-4);
        padding: var(--sp-4);
      }
      .match-main {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
        min-width: 0;
        flex: 1 1 320px;
      }
      .match-title {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: var(--sp-3);
      }
      .match-name {
        font: 600 var(--fs-lg) / 1.2 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
        text-decoration: none;
      }
      .match-name:hover {
        text-decoration: underline;
      }
      .meta {
        display: flex;
        flex-wrap: wrap;
        gap: var(--sp-2) var(--sp-5);
        margin: 0;
      }
      .meta div {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 64px;
      }
      .meta dt {
        font: 500 var(--fs-micro) / 1.2 var(--din-body);
        letter-spacing: 1.2px;
        text-transform: uppercase;
        color: var(--sc-text-faint);
      }
      .meta dd {
        margin: 0;
        font-size: var(--fs-sm);
      }
      .seed {
        max-width: 190px;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .match-actions {
        display: flex;
        flex-wrap: wrap;
        gap: var(--sp-2);
      }
    `,
  ],
})
export class MatchesComponent implements OnInit, OnDestroy {
  private readonly rest = inject(MatchRestClientService);
  private readonly me = inject(MeRestClientService);
  private readonly auth = inject(AuthService);
  private readonly session = inject(MatchSessionStore);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly injector = inject(Injector);
  private readonly dialog = viewChild.required(CreateMatchDialogComponent);

  protected readonly filters: readonly { id: Filter; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'live', label: 'Live' },
    { id: 'lobby', label: 'Lobby' },
    { id: 'finished', label: 'Finished' },
  ];

  /** null = first load still pending. */
  readonly games = signal<readonly GameSummary[] | null>(null);
  readonly error = signal<string | null>(null);
  readonly actionError = signal<string | null>(null);
  readonly filter = signal<Filter>('all');
  readonly busyId = signal<string | null>(null);

  readonly counts = computed<Record<Filter, number>>(() => {
    const c = { all: 0, live: 0, lobby: 0, finished: 0 };
    for (const g of this.games() ?? []) {
      c.all++;
      c[bucket(g.status)]++;
    }
    return c;
  });
  readonly visible = computed<readonly GameSummary[]>(() => {
    const f = this.filter();
    const all = this.games() ?? [];
    return f === 'all' ? all : all.filter((g) => bucket(g.status) === f);
  });

  protected readonly chip = statusChip;
  protected readonly short = shortId;
  protected readonly fmt = compact;

  private timer: ReturnType<typeof setInterval> | null = null;

  ngOnInit(): void {
    void this.refresh();
    this.timer = setInterval(() => void this.refresh(), LOBBY_POLL_MS);
    // Returning from sign-in after pressing "Create match" while signed out.
    if (this.route.snapshot.queryParamMap.get('create') === '1' && this.auth.isAuthenticated()) {
      void this.router.navigate([], { queryParams: {}, replaceUrl: true });
      afterNextRender(() => this.dialog().open(), { injector: this.injector });
    }
  }

  ngOnDestroy(): void {
    if (this.timer !== null) clearInterval(this.timer);
  }

  async refresh(): Promise<void> {
    try {
      const list = await this.rest.fetchGameList();
      this.games.set(list);
      this.error.set(null);
    } catch (err) {
      this.error.set(problemMessage(err, 'Cannot reach the game server.'));
    }
  }

  protected mySeat(gameId: string): string | null {
    if (!this.auth.isAuthenticated()) return null;
    return this.me.myGames()?.find((g) => g.gameId === gameId)?.seatId ?? null;
  }

  /**
   * Offer start/pause/resume where the server says the signed-in caller may
   * control the match (its creator, or an operator). A server that predates
   * the flag falls back to the "created in this browser" hint. Display only:
   * the server checks every control call.
   */
  protected canControl(g: GameSummary): boolean {
    if (!this.auth.isAuthenticated()) return false;
    return g.canControl ?? this.session.createdHere(g.gameId);
  }

  /** A seat can still be claimed or re-briefed only before the first start. */
  protected seatAction(g: GameSummary): string | null {
    if (this.mySeat(g.gameId)) return g.status === 'CONCLUDED' || g.status === 'ARCHIVED' ? null : 'Brief';
    return g.status === 'CREATED' || g.status === 'LOBBY' ? 'Claim a seat' : null;
  }

  protected openCreate(): void {
    if (!this.auth.isAuthenticated()) {
      void this.router.navigate(['/login'], { queryParams: { returnUrl: '/matches?create=1' } });
      return;
    }
    this.dialog().open();
  }

  protected onCreated(game: GameSummary): void {
    this.session.noteCreated(game.gameId);
    void this.refresh();
    void this.router.navigate(['/spectate', game.gameId]);
  }

  protected async control(g: GameSummary, action: 'start' | 'pause' | 'resume'): Promise<void> {
    this.busyId.set(g.gameId);
    this.actionError.set(null);
    try {
      if (action === 'start') await this.rest.startGame(g.gameId);
      else if (action === 'pause') await this.rest.pauseGame(g.gameId);
      else await this.rest.resumeGame(g.gameId);
      await this.refresh();
    } catch (err) {
      const status = (err as { status?: number } | null)?.status;
      this.actionError.set(
        status === 403
          ? `Only the creator of match ${shortId(g.gameId)} can ${action} it.`
          : `Could not ${action} match ${shortId(g.gameId)}: ${problemMessage(err)}`,
      );
    } finally {
      this.busyId.set(null);
    }
  }
}

function bucket(status: string): Exclude<Filter, 'all'> {
  switch (status) {
    case 'RUNNING':
    case 'PAUSED':
      return 'live';
    case 'CONCLUDED':
    case 'ARCHIVED':
      return 'finished';
    default:
      return 'lobby';
  }
}
