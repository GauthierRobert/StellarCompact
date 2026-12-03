import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { FactionStore, type FactionSnapshot } from '../../stores/faction.store';
import {
  VictoryStore,
  victoryConditionLabel,
  victoryRuleText,
  type HoldProgress,
} from '../../stores/victory.store';
import { compact, percent } from '../../util/format';
import { seatTypeLabel } from '../../util/status';

interface StandingRow {
  readonly f: FactionSnapshot;
  readonly rank: number;
  readonly share: number;
  readonly scoreText: string;
  readonly you: boolean;
  /** Running victory hold this Sovereign is part of, if any. */
  readonly hold: HoldProgress | null;
}

/**
 * Standings: every Sovereign with its server tint, name, score, territory and
 * share bar. Shared by the live HUD and the demo — it reads only the
 * FactionStore, which the live session feeds from `GET /factions` and the demo
 * feeds from its script — plus the VictoryStore (the public victory rule and
 * its running hold timers), which stays empty in the demo.
 *
 * Rows are a fixed grid with tabular numerals, so a tick that changes a score
 * re-renders text in place with no layout shift.
 */
@Component({
  selector: 'app-standings-panel',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <section class="sc-panel" aria-labelledby="standings-h">
      <h2 class="sc-head" id="standings-h">Standings<span class="sc-head-rule"></span>
        <span class="sc-num">{{ active() }} active</span>
      </h2>
      @if (win(); as w) {
        <div class="win">
          <span class="sc-eyebrow">Victory · {{ w.label }}</span>
          <span class="win-text">{{ w.text }}</span>
          @if (w.limit > 0) {
            <span class="win-sub">Hard limit: tick <span class="sc-num">{{ w.limit }}</span> — top score wins</span>
          }
        </div>
      }
      <ol class="rows">
        @for (r of rows(); track r.f.factionId) {
          <li class="row" [class.row--out]="r.f.eliminated" [class.row--you]="r.you" [class.row--hold]="r.hold">
            <span class="rank sc-num">{{ r.rank }}</span>
            <span class="sc-swatch" [style.background]="r.f.colour"></span>
            <span class="who">
              <span class="name sc-truncate" [title]="r.f.name">{{ r.f.name }}</span>
              <span class="sub sc-truncate">
                @if (r.you) { <strong>You</strong> · }
                @if (r.f.eliminated) { Eliminated } @else {
                  {{ r.f.systemCount }} {{ r.f.systemCount === 1 ? 'system' : 'systems' }}
                  @if (r.f.seatType) { · {{ seatLabel(r.f.seatType) }} }
                }
              </span>
            </span>
            <span class="score sc-num" [title]="r.f.score !== undefined ? 'Score ' + r.f.score.toFixed(1) : 'Systems owned'">{{ r.scoreText }}</span>
            <span class="sc-meter share" role="img" [attr.aria-label]="'Territory share ' + pct(r.share)">
              <span [style.width]="pct(r.share)" [style.background]="r.f.colour"></span>
            </span>
            @if (r.hold; as h) {
              <span class="hold">
                <span class="hold-label">
                  <span class="sc-warn">{{ h.kind === 'INFLUENCE_TOP' ? 'Leading on Influence' : 'Closing in on victory' }}</span>
                  <span class="sc-num">{{ h.heldTicks }} / {{ h.requiredTicks }} ticks</span>
                </span>
                <span class="sc-meter hold-meter" role="img"
                  [attr.aria-label]="'Victory hold: ' + h.heldTicks + ' of ' + h.requiredTicks + ' ticks, ' + h.remaining + ' to go'">
                  <span [style.width]="pct(h.fraction)"></span>
                </span>
              </span>
            }
          </li>
        } @empty {
          <li class="sc-empty sc-empty--compact">Waiting for the roster…</li>
        }
      </ol>
      @if (rows().length > 0) {
        <p class="foot">
          Bar = share of the {{ total() }} claimed {{ total() === 1 ? 'system' : 'systems' }}
        </p>
      }
    </section>
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .rows {
        margin: 0;
        padding: 0 14px 4px;
        list-style: none;
      }
      .row {
        display: grid;
        grid-template-columns: 2ch 10px minmax(0, 1fr) 6ch;
        grid-template-areas: 'rank sw who score' '. . share share';
        align-items: center;
        gap: 4px 10px;
        padding: 8px 0;
        border-top: 1px solid rgba(255, 255, 255, 0.08);
      }
      .row:first-child {
        border-top: 0;
      }
      .row--hold {
        grid-template-areas: 'rank sw who score' '. . share share' '. . hold hold';
      }
      .win {
        display: flex;
        flex-direction: column;
        gap: 4px;
        padding: 0 14px 10px;
        border-bottom: 1px solid var(--sc-border);
      }
      .win-text {
        font-size: var(--fs-label);
        color: #fff;
      }
      .win-sub {
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
      .hold {
        grid-area: hold;
        display: flex;
        flex-direction: column;
        gap: 4px;
      }
      .hold-label {
        display: flex;
        justify-content: space-between;
        gap: 8px;
        font-size: var(--fs-micro);
        color: var(--sc-text-dim);
      }
      .hold-meter {
        height: 4px;
      }
      .hold-meter > span {
        background: var(--sc-warn);
      }
      .row--out {
        opacity: 0.5;
      }
      .rank {
        grid-area: rank;
        text-align: right;
        font-size: var(--fs-label);
        color: var(--sc-text-faint);
      }
      .who {
        grid-area: who;
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 0;
      }
      .name {
        font: 600 15px/1.2 var(--din-display);
        letter-spacing: 0.7px;
        text-transform: uppercase;
      }
      .sub {
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
      .sub strong {
        color: #fff;
      }
      .score {
        grid-area: score;
        text-align: right;
        font: 600 15px/1 var(--din-display);
      }
      .share {
        grid-area: share;
        height: 4px;
      }
      .foot {
        padding: 8px 14px 12px;
        border-top: 1px solid var(--sc-border);
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
    `,
  ],
})
export class StandingsPanelComponent {
  private readonly factionStore = inject(FactionStore);
  private readonly victory = inject(VictoryStore);

  /** Faction id of the viewer's own seat (highlighted), '' when spectating. */
  readonly youId = input<string>('');

  protected readonly total = this.factionStore.totalSystems;
  protected readonly active = computed(() => this.factionStore.activeFactions().length);
  protected readonly rows = computed<readonly StandingRow[]>(() => {
    const total = this.total();
    const you = this.youId();
    const holds = this.victory.progressByFaction();
    return this.factionStore.ranked().map((f, i) => ({
      f,
      rank: f.rank ?? i + 1,
      share: total > 0 && !f.eliminated ? f.systemCount / total : 0,
      scoreText: f.score !== undefined ? compact(f.score) : String(f.systemCount),
      you: you !== '' && f.factionId === you,
      hold: f.eliminated ? null : (holds.get(f.factionId) ?? null),
    }));
  });
  /** The victory rule in words; null until the server has told us. */
  protected readonly win = computed(() => {
    const rule = this.victory.rule();
    if (!rule) return null;
    return {
      label: rule.enabled ? victoryConditionLabel(rule.condition) : 'None',
      text: victoryRuleText(rule),
      limit: rule.hardTickLimit,
    };
  });

  protected readonly seatLabel = seatTypeLabel;
  protected pct(v: number): string {
    return percent(Math.min(1, Math.max(0, v)));
  }
}
