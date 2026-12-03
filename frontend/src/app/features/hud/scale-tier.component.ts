import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
} from '@angular/core';
import { CameraStore } from '../../stores';
import type { ScaleTier } from '../../stores/selection.store';

/**
 * Scale tier indicator — small HUD badge showing the current zoom tier
 * (Galaxy / Region / System / Planet) derived from camera.levelF.
 *
 * Thresholds match the game-design §5 table and the PoC zoom model:
 *   levelF < 1              → Galaxy   (relative to this galaxy's fit)
 *   physicalLevelF < 4      → Region
 *   4 ≤ physicalLevelF < 8  → System
 *   physicalLevelF ≥ 8      → Planet
 * where physicalLevelF = levelF − log2(rMax / 1000) (= levelF for the small galaxy).
 *
 * Display-only.
 */
@Component({
  selector: 'app-scale-tier',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div class="scale-badge" [class]="'scale-badge--' + tier()">
      {{ tierLabel() }}
    </div>
  `,
  styles: [`
    :host { display: block; }
    .scale-badge {
      padding: 6px 10px;
      border-radius: var(--rounded-pill);
      font: 600 12px/1 var(--din-body);
      letter-spacing: 1.17px;
      text-transform: uppercase;
      border: 1px solid var(--sc-border);
      background: var(--sc-panel);
      color: var(--sc-text-dim);
      white-space: nowrap;
      pointer-events: none;
    }
  `],
})
export class ScaleTierComponent {
  private readonly camera = inject(CameraStore);

  /** Current scale tier derived from camera.levelF. */
  readonly tier = computed<ScaleTier>(() => {
    // "Galaxy" is relative to this galaxy (the whole disc is on screen); the
    // deeper tiers are PHYSICAL depths — the zoom a small galaxy would be at for
    // the same pixels per world unit — so a billion-star galaxy reads "Region"
    // through its many intermediate zooms and "System"/"Planet" only when
    // systems / planets actually resolve. Identical to levelF for rMax = 1000.
    if (this.camera.levelF() < 1) return 'galaxy';
    const lf = this.camera.physicalLevelF();
    if (lf < 4)  return 'region';
    if (lf < 8)  return 'system';
    return 'planet';
  });

  readonly tierLabel = computed(() => {
    switch (this.tier()) {
      case 'galaxy': return 'Galaxy';
      case 'region': return 'Region';
      case 'system': return 'System';
      case 'planet': return 'Planet';
    }
  });
}
