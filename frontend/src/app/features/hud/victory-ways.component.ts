import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { FactionStore } from '../../stores/faction.store';
import {
  VictoryStore,
  holdIsFor,
  holdProgress,
  victoryConditionLabel,
  victoryWayText,
  victoryWays,
  type HoldProgress,
} from '../../stores/victory.store';
import { percent } from '../../util/format';

interface Runner {
  readonly key: string;
  readonly names: string;
  readonly colour: string;
  readonly hold: HoldProgress;
}

interface WayRow {
  readonly condition: string;
  readonly label: string;
  readonly text: string;
  /** Who is on course to win this way right now (empty: nobody). */
  readonly runners: readonly Runner[];
}

/**
 * "How to win": every way the open match can be won, in plain words, with who
 * is on course to win by each right now and how far along their hold is.
 *
 * Reads only the VictoryStore (the public rule and its running hold timers)
 * and the FactionStore (names and tints), so it renders the same for a live
 * match and for the demo. Renders nothing until the rule is known.
 */
@Component({
  selector: 'app-victory-ways',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (view(); as v) {
      <div class="ways" role="group" aria-label="How this match is won">
        <span class="sc-eyebrow">{{ v.heading }}</span>
        @for (w of v.ways; track w.condition) {
          <div class="way">
            <span class="way-name">{{ w.label }}</span>
            <span class="way-text">{{ w.text }}</span>
            @for (r of w.runners; track r.key) {
              <span class="run">
                <span class="run-label">
                  <span class="run-who">
                    <span class="sc-swatch" [style.background]="r.colour"></span>
                    <span class="sc-truncate" [title]="r.names">{{ r.names }}</span>
                  </span>
                  <span class="sc-num">{{ r.hold.heldTicks }} / {{ r.hold.requiredTicks }} ticks</span>
                </span>
                <span class="sc-meter run-meter" role="img"
                  [attr.aria-label]="r.names + ': ' + r.hold.label + ', ' + r.hold.heldTicks + ' of ' + r.hold.requiredTicks + ' ticks, ' + r.hold.remaining + ' to go'">
                  <span [style.width]="pct(r.hold.fraction)"></span>
                </span>
              </span>
            } @empty {
              <span class="run-none">Nobody is on course yet</span>
            }
          </div>
        } @empty {
          <span class="way-text">No victory condition — the match runs until it is stopped</span>
        }
        @if (v.limit > 0) {
          <span class="limit">Otherwise the top score wins at tick <span class="sc-num">{{ v.limit }}</span></span>
        }
      </div>
    }
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .ways {
        display: flex;
        flex-direction: column;
        gap: 10px;
        padding: 0 14px 12px;
        border-bottom: 1px solid var(--sc-border);
      }
      .way {
        display: flex;
        flex-direction: column;
        gap: 4px;
        min-width: 0;
      }
      .way-name {
        font: 600 15px/1.2 var(--din-display);
        letter-spacing: 0.7px;
        text-transform: uppercase;
      }
      .way-text {
        font-size: var(--fs-label);
        color: var(--sc-text-dim);
      }
      .run {
        display: flex;
        flex-direction: column;
        gap: 4px;
        min-width: 0;
      }
      .run-label {
        display: flex;
        justify-content: space-between;
        align-items: center;
        gap: 8px;
        font-size: var(--fs-micro);
        color: var(--sc-warn);
      }
      .run-who {
        display: flex;
        align-items: center;
        gap: 6px;
        min-width: 0;
      }
      .run-label .sc-num {
        flex: none;
        color: var(--sc-text-dim);
      }
      .run-meter {
        height: 4px;
      }
      .run-meter > span {
        background: var(--sc-warn);
      }
      .run-none,
      .limit {
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
    `,
  ],
})
export class VictoryWaysComponent {
  private readonly victory = inject(VictoryStore);
  private readonly factions = inject(FactionStore);

  protected readonly view = computed(() => {
    const rule = this.victory.rule();
    if (!rule) return null;
    // Reading the roster makes names and tints refresh when it loads.
    this.factions.factions();
    const holds = this.victory.holds();
    const ways: WayRow[] = victoryWays(rule).map((way) => ({
      condition: way.condition,
      label: victoryConditionLabel(way.condition),
      text: victoryWayText(way),
      runners: holds
        .filter((h) => holdIsFor(h, way))
        .map((h) => ({
          key: h.kind,
          names: h.holders.map((id) => this.factions.getById(id)?.name ?? id).join(' + '),
          colour: this.factions.getById(h.holders[0])?.colour ?? 'transparent',
          hold: holdProgress(h),
        })),
    }));
    return {
      heading: ways.length > 1 ? `${ways.length} ways to win` : 'How to win',
      ways,
      limit: rule.enabled ? rule.hardTickLimit : 0,
    };
  });

  protected pct(v: number): string {
    return percent(Math.min(1, Math.max(0, v)));
  }
}
