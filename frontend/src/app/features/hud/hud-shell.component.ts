import {
  ChangeDetectionStrategy,
  Component,
  effect,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { GalaxyComponent } from '../galaxy/galaxy.component';
import { ScaleTierComponent } from './scale-tier.component';
import { SelectionStore } from '../../stores/selection.store';

export type HudPane = 'left' | 'right' | 'events' | null;

/**
 * The HUD composition shared by the live spectator and the scripted demo:
 * the galaxy canvas underneath, and four projected regions over it.
 *
 *   [hudTop]     status strip (full width, under the app bar)
 *   [hudLeft]    left rail   — minimap + empire / match panels
 *   [hudRight]   right rail  — selection inspector + standings
 *   [hudBanner]  centre notices (paused / concluded / replay bar)
 *   [hudBottom]  event ticker + log
 *
 * Responsive behaviour lives HERE, once:
 *   ≥1280px   three columns, both rails always visible
 *   768–1279  rails become drawers opened from edge buttons
 *   <768      rails + events become one bottom sheet with a tab bar;
 *             the galaxy keeps the rest of the screen (touch pan + pinch)
 */
@Component({
  selector: 'app-hud-shell',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [GalaxyComponent, ScaleTierComponent],
  template: `
    <div class="hud" [attr.data-pane]="pane() ?? 'none'">
      <app-galaxy class="layer" [seed]="seed()" [rMax]="rMax()" />

      <div class="top"><ng-content select="[hudTop]" /></div>

      <div class="edge edge--left">
        <button type="button" class="sc-btn sc-btn--sm edge-btn" [attr.aria-expanded]="pane() === 'left'"
          aria-controls="hud-left" (click)="toggle('left')">{{ leftLabel() }}</button>
      </div>
      <div class="edge edge--right">
        <button type="button" class="sc-btn sc-btn--sm edge-btn" [attr.aria-expanded]="pane() === 'right'"
          aria-controls="hud-right" (click)="toggle('right')">{{ rightLabel() }}</button>
      </div>

      <aside id="hud-left" class="rail rail--left sc-scroll" [attr.aria-label]="leftLabel()">
        <ng-content select="[hudLeft]" />
      </aside>
      <aside id="hud-right" class="rail rail--right sc-scroll" [attr.aria-label]="rightLabel()">
        <ng-content select="[hudRight]" />
      </aside>

      <div class="banner"><ng-content select="[hudBanner]" /></div>
      <div class="tier"><app-scale-tier /></div>

      <div id="hud-events" class="bottom"><ng-content select="[hudBottom]" /></div>

      <div class="sheet-tabs" role="tablist" aria-label="Panels">
        <button type="button" class="sc-tab" role="tab" [attr.aria-selected]="pane() === 'left'"
          aria-controls="hud-left" (click)="toggle('left')">{{ leftLabel() }}</button>
        <button type="button" class="sc-tab" role="tab" [attr.aria-selected]="pane() === 'right'"
          aria-controls="hud-right" (click)="toggle('right')">{{ rightLabel() }}</button>
        <button type="button" class="sc-tab" role="tab" [attr.aria-selected]="pane() === 'events'"
          aria-controls="hud-events" (click)="toggle('events')">Events</button>
      </div>
    </div>
  `,
  styles: [
    `
      :host {
        display: block;
        position: absolute;
        inset: 0;
        --rail-w: 308px;
        --top-h: 52px;
        --bottom-h: 44px;
      }
      .hud {
        position: relative;
        width: 100%;
        height: 100%;
        overflow: hidden;
      }
      .layer {
        position: absolute;
        inset: 0;
      }
      .top {
        position: absolute;
        inset: 0 0 auto 0;
        z-index: 20;
      }
      .rail {
        position: absolute;
        top: calc(var(--top-h) + 8px);
        bottom: calc(var(--bottom-h) + 8px);
        width: var(--rail-w);
        z-index: 12;
        display: flex;
        flex-direction: column;
        gap: 8px;
        padding: 0 4px 0 0;
        overflow-y: auto;
        overflow-x: hidden;
        overscroll-behavior: contain;
      }
      .rail--left {
        left: 8px;
      }
      .rail--right {
        right: 8px;
      }
      .banner {
        position: absolute;
        z-index: 14;
        top: calc(var(--top-h) + 12px);
        left: calc(var(--rail-w) + 24px);
        right: calc(var(--rail-w) + 24px);
        display: flex;
        flex-direction: column;
        align-items: center;
        gap: 8px;
        pointer-events: none;
      }
      /* Projected content carries the projecting component's scope, hence ng-deep. */
      :host ::ng-deep .banner > * {
        pointer-events: auto;
      }
      .tier {
        position: absolute;
        z-index: 11;
        left: calc(var(--rail-w) + 20px);
        bottom: calc(var(--bottom-h) + 12px);
        pointer-events: none;
      }
      .bottom {
        position: absolute;
        inset: auto 0 0 0;
        z-index: 20;
      }
      .edge,
      .sheet-tabs {
        display: none;
      }

      /* ── Tablet: rails are drawers ── */
      @media (max-width: 1279px) {
        .edge {
          display: block;
          position: absolute;
          z-index: 13;
          top: calc(var(--top-h) + 10px);
        }
        .edge--left {
          left: 8px;
        }
        .edge--right {
          right: 8px;
        }
        .edge-btn {
          background: var(--sc-panel);
        }
        .rail {
          top: calc(var(--top-h) + 52px);
          width: min(var(--rail-w), calc(100vw - 16px));
          visibility: hidden;
          opacity: 0;
          transition:
            transform var(--dur-med) var(--ease-out),
            opacity var(--dur-med) ease,
            visibility 0s linear var(--dur-med);
        }
        .rail--left {
          transform: translateX(-16px);
        }
        .rail--right {
          transform: translateX(16px);
        }
        [data-pane='left'] .rail--left,
        [data-pane='right'] .rail--right {
          visibility: visible;
          opacity: 1;
          transform: none;
          transition-delay: 0s;
        }
        .banner {
          top: calc(var(--top-h) + 56px);
          left: 12px;
          right: 12px;
        }
        .tier {
          left: 12px;
        }
      }

      /* ── Phone: one bottom sheet with tabs ── */
      @media (max-width: 767px) {
        :host {
          --top-h: 48px;
          --bottom-h: 48px;
        }
        .edge,
        .tier {
          display: none;
        }
        .sheet-tabs {
          display: flex;
          position: absolute;
          inset: auto 0 0 0;
          z-index: 22;
          height: var(--bottom-h);
          background: #000;
          border-top: 1px solid var(--sc-border-bright);
          padding-bottom: env(safe-area-inset-bottom);
        }
        .sheet-tabs .sc-tab {
          flex: 1;
          justify-content: center;
          min-height: 0;
          border-bottom: 0;
          border-top: 2px solid transparent;
          margin: 0;
        }
        .sheet-tabs .sc-tab[aria-selected='true'] {
          border-top-color: #fff;
        }
        .rail,
        .bottom {
          top: auto;
          left: 0;
          right: 0;
          bottom: var(--bottom-h);
          width: 100%;
          height: min(56dvh, 460px);
          z-index: 21;
          padding: 8px;
          background: #000;
          border-top: 1px solid var(--sc-border-bright);
          border-radius: var(--rounded-md) var(--rounded-md) 0 0;
          transform: translateY(24px);
          visibility: hidden;
          opacity: 0;
          transition:
            transform var(--dur-med) var(--ease-out),
            opacity var(--dur-med) ease,
            visibility 0s linear var(--dur-med);
        }
        .bottom {
          overflow: hidden;
          padding: 0;
        }
        [data-pane='left'] .rail--left,
        [data-pane='right'] .rail--right,
        [data-pane='events'] .bottom {
          visibility: visible;
          opacity: 1;
          transform: none;
          transition-delay: 0s;
        }
        .banner {
          top: calc(var(--top-h) + 8px);
          left: 8px;
          right: 8px;
        }
      }
    `,
  ],
  host: { '(document:keydown.escape)': 'pane.set(null)' },
})
export class HudShellComponent {
  readonly seed = input<string>('1');
  readonly rMax = input<number>(1000);
  readonly leftLabel = input<string>('Empire');
  readonly rightLabel = input<string>('Standings');

  /** Open drawer / sheet on tablet + phone (ignored by the desktop layout). */
  readonly pane = signal<HudPane>(null);

  private readonly selection = inject(SelectionStore);

  constructor() {
    // Selecting something on the map reveals the inspector (right pane) on
    // layouts where it is not permanently visible.
    effect(() => {
      const picked =
        this.selection.hasSystemSelection() ||
        this.selection.hasObjectSelection() ||
        this.selection.hasSectorSelection();
      if (picked) untracked(() => this.pane.set('right'));
    });
  }

  toggle(p: Exclude<HudPane, null>): void {
    this.pane.update((cur) => (cur === p ? null : p));
  }
}
