import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { ReplayClientService } from '../../services/replay-client.service';
import { eventSentence, isMilestone } from '../../stores/event-format';
import { FactionStore } from '../../stores/faction.store';
import { MatchSessionStore } from '../../stores/match-session.store';

/** At most this many milestone markers are drawn on the scrub bar. */
export const REPLAY_MARKS_MAX = 60;

/**
 * Replay transport: scrub bar with milestone markers (wars, captures,
 * eliminations… from the public event log), step / play / pause and speed.
 */
@Component({
  selector: 'app-replay-bar',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <section class="sc-panel bar" aria-label="Replay controls">
      <div class="btns">
        <button type="button" class="sc-btn sc-btn--icon sc-btn--sm" aria-label="Step back one tick"
          [disabled]="replay.currentTick() <= replay.firstTick()" (click)="step(-1)">‹</button>
        <button type="button" class="sc-btn sc-btn--sm sc-btn--primary play" (click)="replay.toggle()"
          [attr.aria-pressed]="replay.playing()">{{ replay.playing() ? 'Pause' : 'Play' }}</button>
        <button type="button" class="sc-btn sc-btn--icon sc-btn--sm" aria-label="Step forward one tick"
          [disabled]="replay.atEnd()" (click)="step(1)">›</button>
      </div>
      <div class="scrub">
        <div class="track">
          @for (m of marks(); track m.tick) {
            <span class="mark" [style.left.%]="m.pct" [title]="'T' + m.tick + ' — ' + m.text"></span>
          }
          <input type="range" class="range" aria-label="Replay position (tick)"
            [min]="replay.firstTick()" [max]="replay.lastTick()" step="1" [value]="replay.currentTick()"
            [attr.aria-valuetext]="'Tick ' + replay.currentTick() + ' of ' + replay.lastTick()"
            (input)="scrub($event)" />
        </div>
      </div>
      <span class="pos sc-num">T{{ replay.currentTick() }} / {{ replay.lastTick() }}</span>
      <label class="speed">
        <span class="sc-sr-only">Playback speed</span>
        <select class="sc-select" [value]="replay.speed()" (change)="replay.setSpeed(+$any($event.target).value)">
          @for (s of speeds; track s) { <option [value]="s">{{ s }}×</option> }
        </select>
      </label>
    </section>
  `,
  styles: [
    `
      :host {
        display: block;
        width: min(760px, 100%);
      }
      .bar {
        display: flex;
        align-items: center;
        gap: var(--sp-3);
        padding: 8px 12px;
      }
      .btns {
        display: flex;
        gap: 6px;
        flex-shrink: 0;
      }
      .play {
        min-width: 76px;
      }
      .scrub {
        flex: 1;
        min-width: 80px;
      }
      .track {
        position: relative;
        height: 32px;
        display: flex;
        align-items: center;
      }
      .range {
        width: 100%;
        margin: 0;
        accent-color: #fff;
        position: relative;
      }
      .mark {
        position: absolute;
        top: 2px;
        width: 2px;
        height: 7px;
        background: var(--sc-warn);
        transform: translateX(-1px);
        pointer-events: none;
      }
      .pos {
        min-width: 11ch;
        text-align: right;
        font-size: var(--fs-label);
        color: var(--sc-text-dim);
        white-space: nowrap;
      }
      .speed .sc-select {
        min-height: 32px;
        padding: 4px 8px;
        width: auto;
        font-size: var(--fs-label);
      }
      @media (max-width: 767px) {
        .bar {
          flex-wrap: wrap;
          gap: var(--sp-2);
        }
        .scrub {
          order: 5;
          flex-basis: 100%;
        }
        .pos {
          flex: 1;
        }
        .speed .sc-select {
          min-height: 44px;
        }
      }
    `,
  ],
})
export class ReplayBarComponent {
  protected readonly replay = inject(ReplayClientService);
  private readonly session = inject(MatchSessionStore);
  private readonly factions = inject(FactionStore);

  protected readonly speeds = [0.5, 1, 2, 4];

  /** One marker per tick that has a milestone event (first one names it). */
  protected readonly marks = computed(() => {
    const first = this.replay.firstTick();
    const span = Math.max(1, this.replay.lastTick() - first);
    this.factions.factions();
    const nameOf = (id: string): string => this.factions.getById(id)?.name ?? id;
    const seen = new Set<number>();
    const out: { tick: number; pct: number; text: string }[] = [];
    for (const e of this.session.replayLog()) {
      if (!isMilestone(e) || seen.has(e.tick)) continue;
      seen.add(e.tick);
      out.push({ tick: e.tick, pct: ((e.tick - first) / span) * 100, text: eventSentence(e, nameOf) });
      if (out.length >= REPLAY_MARKS_MAX) break;
    }
    return out;
  });

  protected scrub(e: Event): void {
    this.replay.pause();
    void this.replay.seek(Number((e.target as HTMLInputElement).value));
  }

  protected step(dir: 1 | -1): void {
    this.replay.pause();
    void (dir > 0 ? this.replay.stepForward() : this.replay.stepBack());
  }
}
