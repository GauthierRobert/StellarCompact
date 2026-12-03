import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { compact, humanize, signed } from '../../util/format';

/**
 * `/empire/tech` — what the Sovereign knows and what is in its lab. The
 * WorldView carries tech ids only (no tree, costs or progress), so that is
 * exactly what is shown.
 */
@Component({
  selector: 'app-empire-tech',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (view(); as v) {
      <div class="sc-grid sc-grid--2">
        <section class="sc-panel sc-panel--solid" aria-labelledby="t-lab">
          <h2 class="sc-head" id="t-lab">In the lab<span class="sc-head-rule"></span><span class="sc-num">{{ v.self.techResearching.length }}</span></h2>
          <ul class="sc-list">
            @for (t of v.self.techResearching; track t) {
              <li class="sc-row" [title]="t"><span class="sc-row-main">{{ human(t) }}</span><span class="sc-chip sc-chip--info">Researching</span></li>
            } @empty {
              <li class="sc-empty sc-empty--compact">Nothing is being researched. Your Sovereign decides when to start a project.</li>
            }
          </ul>
          <div class="sc-panel-body foot">
            <dl class="sc-kv">
              <dt>Tech stockpile</dt><dd>{{ fmt(v.self.stockpiles.tech) }}</dd>
              <dt>Change per tick</dt><dd>{{ delta() }}</dd>
            </dl>
          </div>
        </section>
        <section class="sc-panel sc-panel--solid" aria-labelledby="t-known">
          <h2 class="sc-head" id="t-known">Known technologies<span class="sc-head-rule"></span><span class="sc-num">{{ v.self.techKnown.length }}</span></h2>
          <ul class="sc-list">
            @for (t of v.self.techKnown; track t) {
              <li class="sc-row" [title]="t"><span class="sc-row-main">{{ human(t) }}</span><span class="sc-chip sc-chip--good">Unlocked</span></li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No technology unlocked yet.</li>
            }
          </ul>
        </section>
      </div>
    }
  `,
  styles: [
    `
      .foot {
        border-top: 1px solid var(--sc-border);
        padding-top: var(--sp-3);
      }
    `,
  ],
})
export class EmpireTechComponent {
  private readonly store = inject(OwnerViewStore);
  protected readonly view = this.store.view;
  protected readonly human = humanize;
  protected readonly fmt = compact;
  protected readonly delta = computed(() => {
    const d = this.store.deltas();
    return d ? signed(d.tech) : '—';
  });
}
