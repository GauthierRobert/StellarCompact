import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  computed,
  inject,
  output,
  signal,
} from '@angular/core';
import { RouterLink } from '@angular/router';
import { HudSettingsComponent } from '../dashboard/hud-settings.component';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore, RESOURCE_KEYS, type ResourceKey } from '../../stores/owner-view.store';
import { VictoryStore } from '../../stores/victory.store';
import { compact, shortId, signed } from '../../util/format';
import { statusChip } from '../../util/status';

const RES_LABEL: Record<ResourceKey, string> = {
  energy: 'Energy',
  minerals: 'Minerals',
  food: 'Food',
  tech: 'Tech',
  influence: 'Influence',
};

/**
 * HUD top strip for a live / replayed match: status, match identity, tick +
 * freshness, the owner's resource bar (when the viewer owns a seat), and the
 * match controls.
 */
@Component({
  selector: 'app-match-strip',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink, HudSettingsComponent],
  template: `
    <div class="strip">
      <a class="sc-btn sc-btn--quiet sc-btn--icon sc-btn--sm back" routerLink="/matches" aria-label="Back to matches" title="Back to matches">←</a>
      <span class="sc-chip" [class]="'sc-chip ' + chip().cls">
        @if (session.status() === 'RUNNING' && !session.isReplay()) { <span class="sc-live-dot"></span> }
        {{ session.isReplay() ? 'Replay' : chip().label }}
      </span>
      <span class="ident" [title]="'Match ' + session.gameId()">
        <span class="ident-name">Match {{ short() }}</span>
        @if (session.summary(); as s) { <span class="ident-sub">{{ s.balanceProfile }}</span> }
      </span>
      <span class="tick" [title]="tickTitle()">
        <span class="tick-n sc-num">T{{ session.tick() }}</span>
        @if (!session.isReplay() && fresh(); as f) {
          <span class="tick-sub sc-num" [class.stale]="f.stale">{{ f.text }}</span>
        }
      </span>
      @if (delayTicks(); as n) {
        <span class="sc-chip sc-chip--warn delay" data-testid="spectator-delay" [title]="delayTitle()"
          [attr.aria-label]="'Delayed ' + n + (n === 1 ? ' tick' : ' ticks')">
          <span class="delay-long" aria-hidden="true">Delayed {{ n }} {{ n === 1 ? 'tick' : 'ticks' }}</span>
          <span class="delay-short" aria-hidden="true">−{{ n }}T</span>
        </span>
      }

      @if (view(); as v) {
        <ul class="res" aria-label="Your stockpiles">
          @for (r of resources(); track r.key) {
            <li class="res-item" [title]="r.label + ': ' + r.exact + (r.delta ? ' (' + r.delta + ' per tick)' : '')">
              <span class="res-dot" [style.background]="'var(--sc-' + r.key + ')'"></span>
              <span class="res-label">{{ r.label }}</span>
              <span class="res-val sc-num">{{ r.value }}</span>
              <span class="res-delta sc-num" [class.sc-good]="r.dir > 0" [class.sc-bad]="r.dir < 0">{{ r.delta }}</span>
            </li>
          }
        </ul>
      } @else {
        <span class="spacer"></span>
      }

      <div class="actions">
        @if (!session.isReplay() && session.canControl()) {
          @switch (session.status()) {
            @case ('CREATED') { <button type="button" class="sc-btn sc-btn--sm sc-btn--primary" (click)="session.start()">Start</button> }
            @case ('LOBBY') { <button type="button" class="sc-btn sc-btn--sm sc-btn--primary" (click)="session.start()">Start</button> }
            @case ('RUNNING') { <button type="button" class="sc-btn sc-btn--sm" (click)="session.pause()">Pause</button> }
            @case ('PAUSED') { <button type="button" class="sc-btn sc-btn--sm sc-btn--primary" (click)="session.resume()">Resume</button> }
          }
        }
        @if (session.isReplay()) {
          <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', session.gameId()]">Exit replay</a>
        } @else if (session.tick() > 0) {
          <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', session.gameId()]" [queryParams]="{ replay: 1 }">Replay</a>
        }
        <button type="button" class="sc-btn sc-btn--sm fit" (click)="fit.emit()" title="Frame the claimed territory">Fit</button>
        <div class="gear">
          <button type="button" class="sc-btn sc-btn--icon sc-btn--sm gear-btn" aria-label="Map layers" title="Map layers"
            [attr.aria-expanded]="settingsOpen()" (click)="settingsOpen.set(!settingsOpen())">☰</button>
          @if (settingsOpen()) {
            <app-hud-settings class="gear-pop" (closeRequest)="settingsOpen.set(false)" />
          }
        </div>
      </div>
    </div>
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .strip {
        display: flex;
        align-items: center;
        gap: var(--sp-3);
        height: 52px;
        padding: 0 8px;
        background: rgba(0, 0, 0, 0.9);
        border-bottom: 1px solid var(--sc-border);
      }
      .ident {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 0;
      }
      .ident-name {
        font: 700 15px/1 var(--din-display);
        letter-spacing: 1px;
        text-transform: uppercase;
        white-space: nowrap;
      }
      .ident-sub,
      .tick-sub {
        font-size: var(--fs-micro);
        line-height: 1;
        color: var(--sc-text-faint);
        white-space: nowrap;
      }
      .tick {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 8ch;
        padding-left: var(--sp-3);
        border-left: 1px solid var(--sc-border);
      }
      .tick-n {
        font: 700 15px/1 var(--din-display);
        letter-spacing: 0.6px;
      }
      .stale {
        color: var(--sc-warn);
      }
      .delay {
        flex-shrink: 0;
        white-space: nowrap;
      }
      .delay-short {
        display: none;
      }
      .spacer {
        flex: 1;
      }
      .res {
        flex: 1;
        display: flex;
        gap: 6px;
        margin: 0;
        padding: 0 0 0 var(--sp-3);
        list-style: none;
        min-width: 0;
        overflow-x: auto;
        scrollbar-width: none;
        border-left: 1px solid var(--sc-border);
      }
      .res::-webkit-scrollbar {
        display: none;
      }
      .res-item {
        display: grid;
        grid-template-columns: 8px auto 5ch 5ch;
        align-items: center;
        gap: 6px;
        height: 30px;
        padding: 0 10px;
        border: 1px solid var(--sc-border);
        border-radius: var(--rounded-pill);
        font-size: var(--fs-label);
        white-space: nowrap;
        flex-shrink: 0;
      }
      .res-dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
      }
      .res-label {
        color: var(--sc-text-dim);
      }
      .res-val {
        text-align: right;
        font-weight: 600;
      }
      .res-delta {
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
      .actions {
        display: flex;
        align-items: center;
        gap: 6px;
        flex-shrink: 0;
      }
      .gear {
        position: relative;
      }
      .gear-pop {
        position: absolute;
        right: 0;
        top: calc(100% + 10px);
        z-index: 40;
      }
      @media (max-width: 1100px) {
        .res-label,
        .ident-sub {
          display: none;
        }
        .res-item {
          grid-template-columns: 8px 5ch 5ch;
        }
      }
      @media (max-width: 767px) {
        .strip {
          height: 48px;
          gap: var(--sp-2);
          padding: 0 4px;
        }
        .ident,
        .fit,
        .back,
        .delay-long {
          display: none;
        }
        .delay-short {
          display: inline;
        }
        .tick {
          border: 0;
          padding: 0;
          min-width: 6ch;
        }
        .res {
          padding-left: var(--sp-2);
        }
      }
    `,
  ],
})
export class MatchStripComponent implements OnDestroy {
  protected readonly session = inject(MatchSessionStore);
  private readonly ownerView = inject(OwnerViewStore);
  private readonly victory = inject(VictoryStore);

  /** Ask the page to frame the claimed territory. */
  readonly fit = output<void>();

  protected readonly settingsOpen = signal(false);
  protected readonly view = this.ownerView.view;
  protected readonly chip = computed(() => statusChip(this.session.status()));
  protected readonly short = computed(() => shortId(this.session.gameId()));

  /** 1 Hz clock for the "last tick N s ago" freshness read-out. */
  private readonly now = signal(clock());
  private readonly timer = setInterval(() => this.now.set(clock()), 1000);

  protected readonly fresh = computed<{ text: string; stale: boolean } | null>(() => {
    const seen = this.session.tickSeenAt();
    if (seen === 0 || this.session.status() !== 'RUNNING') return null;
    const age = Math.max(0, Math.round((this.now() - seen) / 1000));
    if (age >= 5) return { text: `${age}s ago`, stale: true };
    // Under a spectator delay the heartbeat is old by design: its age is not a latency.
    if (this.delayTicks() > 0) return null;
    const lag = this.session.tickLagMs();
    return { text: lag !== null ? `${lag} ms` : 'live', stale: false };
  });

  /**
   * The server's spectator delay for this match (`GameSummary.spectatorDelayTicks`):
   * everything public lags the match by this many ticks until it concludes. `0`
   * when the match is live, over, or being replayed.
   */
  protected readonly delayTicks = computed(() => {
    if (this.session.isReplay()) return 0;
    const status = this.session.status();
    if (status === 'CONCLUDED' || status === 'ARCHIVED') return 0;
    const n = Number(this.session.summary()?.spectatorDelayTicks ?? 0);
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
  });
  protected readonly delayTitle = computed(() => {
    const n = this.delayTicks();
    return (
      `Spectators see this match ${n} ${n === 1 ? 'tick' : 'ticks'} behind, so the public view ` +
      `cannot be used to play the current tick. The delay ends when the match concludes.` +
      (this.view() ? ' Your own Sovereign view is live.' : '')
    );
  });
  protected readonly tickTitle = computed(() => {
    const lag = this.session.tickLagMs();
    const limit = this.victory.rule()?.hardTickLimit ?? 0;
    return (
      `Tick ${this.session.tick()}` +
      (limit > 0 ? ` of at most ${limit}` : '') +
      (lag !== null && this.delayTicks() === 0 ? ` · delivered ${lag} ms after it started` : '')
    );
  });

  protected readonly resources = computed(() => {
    const v = this.view();
    const d = this.ownerView.deltas();
    if (!v) return [];
    return RESOURCE_KEYS.map((key) => {
      const delta = d ? d[key] : null;
      return {
        key,
        label: RES_LABEL[key],
        value: compact(v.self.stockpiles[key]),
        exact: v.self.stockpiles[key].toFixed(1),
        delta: delta === null ? '' : signed(delta),
        dir: delta === null ? 0 : Math.sign(Math.round(delta * 10)),
      };
    });
  });

  ngOnDestroy(): void {
    clearInterval(this.timer);
  }
}

function clock(): number {
  return typeof performance !== 'undefined' ? performance.now() : 0;
}
