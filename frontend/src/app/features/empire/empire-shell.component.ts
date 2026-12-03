import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { map } from 'rxjs';
import { MeRestClientService, type MyGameView } from '../../services/me-rest-client.service';
import { FactionStore } from '../../stores/faction.store';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore, RESOURCE_KEYS } from '../../stores/owner-view.store';
import { compact, humanize, shortId, signed } from '../../util/format';
import { statusChip } from '../../util/status';

const EMPIRE_MATCH_KEY = 'sc.empireMatch';

/** Which owned match the Empire pages show: explicit choice → open session → remembered → first. */
export function pickEmpireMatch(
  games: readonly MyGameView[],
  requested: string,
  sessionGame: string,
  remembered: string,
): string | null {
  for (const id of [requested, sessionGame, remembered]) {
    if (id && games.some((g) => g.gameId === id)) return id;
  }
  const live = games.find((g) => g.status === 'RUNNING' || g.status === 'PAUSED');
  return (live ?? games[0])?.gameId ?? null;
}

/**
 * Empire command shell (`/empire/*`): the signed-in owner's empire in ONE
 * match, rendered from the live owner WorldView. It keeps the match session
 * open (same socket as the HUD), so every child page ticks live.
 */
@Component({
  selector: 'app-empire-shell',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterOutlet, RouterLink, RouterLinkActive],
  template: `
    <div class="sc-page">
      <nav class="sc-crumbs" aria-label="Breadcrumb">
        <a routerLink="/me">My Sovereigns</a><span aria-hidden="true">/</span>
        <span aria-current="page">Empire</span>
      </nav>

      @switch (state()) {
        @case ('loading') {
          <span class="sc-skel sc-skel--row"></span><span class="sc-skel sc-skel--row"></span>
        }
        @case ('error') {
          <div class="sc-panel sc-panel--solid sc-empty" role="alert">
            <span class="sc-empty-title">Could not load your seats</span>
            <span>The game server did not answer.</span>
            <button type="button" class="sc-btn sc-btn--primary" (click)="reload()">Retry</button>
          </div>
        }
        @case ('none') {
          <div class="sc-panel sc-panel--solid sc-empty">
            <span class="sc-empty-title">No empire yet</span>
            <span>You do not own a seat in any match. Claim one and brief your Sovereign to see its empire here.</span>
            <a class="sc-btn sc-btn--primary" routerLink="/config">Claim a seat</a>
          </div>
        }
        @case ('ready') {
          <header class="sc-page-head">
            <div>
              <span class="sc-eyebrow">
                Match {{ short(session.gameId()) }} · tick <span class="sc-num">{{ session.tick() }}</span>
              </span>
              <h1 class="sc-h1 title">
                <span class="sc-swatch big" [style.background]="tint()"></span>
                {{ view()?.self?.name ?? 'Your Sovereign' }}
              </h1>
              <div class="sc-row-wrap">
                <span class="sc-chip" [class]="'sc-chip ' + chip().cls">
                  @if (session.status() === 'RUNNING') { <span class="sc-live-dot"></span> }
                  {{ chip().label }}
                </span>
                @if (me(); as f) {
                  @if (f.eliminated) { <span class="sc-chip sc-chip--bad">Eliminated</span> }
                  @if (f.rank !== undefined) { <span class="sc-chip">Rank {{ f.rank }}</span> }
                  @if (f.score !== undefined) { <span class="sc-chip">Score {{ fmt(f.score) }}</span> }
                }
              </div>
            </div>
            <div class="sc-row-wrap">
              @if (games().length > 1) {
                <label class="switch">
                  <span class="sc-sr-only">Match</span>
                  <select class="sc-select" [value]="session.gameId()" (change)="choose($any($event.target).value)">
                    @for (g of games(); track g.gameId) {
                      <option [value]="g.gameId">Match {{ short(g.gameId) }} · {{ human(g.status) }}</option>
                    }
                  </select>
                </label>
              }
              <a class="sc-btn" [routerLink]="['/config', session.gameId()]">Brief</a>
              <a class="sc-btn sc-btn--primary" [routerLink]="['/spectate', session.gameId()]">Open map</a>
            </div>
          </header>

          <ul class="res" aria-label="Stockpiles">
            @for (r of resources(); track r.key) {
              <li class="sc-stat">
                <span class="sc-stat-label"><span class="dot" [style.background]="'var(--sc-' + r.key + ')'"></span>{{ r.label }}</span>
                <span class="sc-stat-value">{{ r.value }}</span>
                <span class="delta sc-num" [class.sc-good]="r.dir > 0" [class.sc-bad]="r.dir < 0">{{ r.delta || '—' }}<span class="sc-faint"> / tick</span></span>
              </li>
            }
          </ul>

          <nav class="sc-tabs" aria-label="Empire sections">
            @for (t of tabs; track t.path) {
              <a class="sc-tab" [routerLink]="t.path" routerLinkActive="sc-tab--active" ariaCurrentWhenActive="page"
                [routerLinkActiveOptions]="{ exact: t.path === './' }" queryParamsHandling="preserve">{{ t.label }}</a>
            }
          </nav>

          @if (view()) {
            <router-outlet />
          } @else {
            <div class="sc-empty" role="status" aria-busy="true">
              <span class="sc-skel" style="width: 260px"></span>
              <span>Waiting for your Sovereign's first view of the galaxy…</span>
            </div>
          }
        }
      }
    </div>
  `,
  styles: [
    `
      .title {
        display: flex;
        align-items: center;
        gap: 12px;
      }
      .big {
        width: 18px;
        height: 18px;
        border-radius: 4px;
      }
      .res {
        display: grid;
        grid-template-columns: repeat(5, minmax(0, 1fr));
        gap: var(--sp-2);
        margin: 0;
        padding: 0;
        list-style: none;
      }
      .sc-stat-label {
        display: flex;
        align-items: center;
        gap: 6px;
      }
      .dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
      }
      .delta {
        font-size: var(--fs-label);
        color: var(--sc-text-dim);
      }
      .switch .sc-select {
        width: auto;
        min-height: var(--tap);
        padding-top: 6px;
        padding-bottom: 6px;
        font-size: var(--fs-sm);
      }
      @media (max-width: 900px) {
        /* One swipeable row: the page content stays above the fold. */
        .res {
          display: flex;
          overflow-x: auto;
          scrollbar-width: none;
          scroll-snap-type: x proximity;
        }
        .res > li {
          flex: 0 0 124px;
          scroll-snap-align: start;
        }
      }
    `,
  ],
})
export class EmpireShellComponent implements OnDestroy {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly meRest = inject(MeRestClientService);
  private readonly factions = inject(FactionStore);
  private readonly ownerView = inject(OwnerViewStore);
  protected readonly session = inject(MatchSessionStore);

  protected readonly tabs = [
    { path: './', label: 'Overview' },
    { path: 'planets', label: 'Planets' },
    { path: 'fleets', label: 'Fleets' },
    { path: 'trade', label: 'Diplomacy' },
    { path: 'wars', label: 'Wars' },
    { path: 'tech', label: 'Technology' },
  ];
  protected readonly short = shortId;
  protected readonly fmt = compact;
  protected readonly human = humanize;

  readonly state = signal<'loading' | 'error' | 'none' | 'ready'>('loading');
  readonly games = signal<readonly MyGameView[]>([]);
  protected readonly view = this.ownerView.view;
  protected readonly chip = computed(() => statusChip(this.session.status()));
  protected readonly me = computed(() => {
    this.factions.factions();
    return this.factions.getById(this.session.mySeat() ?? '') ?? null;
  });
  protected readonly tint = computed(() => this.me()?.colour ?? '#8b8b95');
  protected readonly resources = computed(() => {
    const v = this.view();
    const d = this.ownerView.deltas();
    return RESOURCE_KEYS.map((key) => ({
      key,
      label: humanize(key),
      value: v ? compact(v.self.stockpiles[key]) : '—',
      delta: d ? signed(d[key]) : '',
      dir: d ? Math.sign(Math.round(d[key] * 10)) : 0,
    }));
  });

  private readonly requested = toSignal(this.route.queryParamMap.pipe(map((q) => q.get('game') ?? '')), {
    initialValue: this.route.snapshot.queryParamMap.get('game') ?? '',
  });

  constructor() {
    effect(() => {
      const requested = this.requested();
      untracked(() => void this.load(requested));
    });
  }

  ngOnDestroy(): void {
    this.session.close();
  }

  protected reload(): void {
    void this.load(this.requested());
  }

  protected choose(gameId: string): void {
    void this.router.navigate([], { relativeTo: this.route, queryParams: { game: gameId } });
  }

  private async load(requested: string): Promise<void> {
    try {
      const { games } = await this.meRest.fetchMyGames();
      this.games.set(games);
      const id = pickEmpireMatch(games, requested, this.session.gameId(), remembered());
      if (!id) {
        this.state.set('none');
        return;
      }
      try {
        localStorage.setItem(EMPIRE_MATCH_KEY, id);
      } catch {
        // storage unavailable: the choice lasts for this visit only
      }
      this.session.open(id);
      this.state.set('ready');
    } catch {
      this.state.set('error');
    }
  }
}

function remembered(): string {
  try {
    return localStorage.getItem(EMPIRE_MATCH_KEY) ?? '';
  } catch {
    return '';
  }
}
