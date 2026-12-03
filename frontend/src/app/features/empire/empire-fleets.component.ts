import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { humanize } from '../../util/format';
import { fleetName, systemName } from '../../util/system-names';

/** `/empire/fleets` — the owner's fleets: where they are, what they are doing. */
@Component({
  selector: 'app-empire-fleets',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <section class="sc-panel sc-panel--solid" aria-labelledby="fl-h">
      <h2 class="sc-head" id="fl-h">Fleets<span class="sc-head-rule"></span>
        <span class="sc-num">{{ totals().ships }} ships in {{ totals().fleets }} {{ totals().fleets === 1 ? 'fleet' : 'fleets' }}</span></h2>
      @if (fleets().length > 0) {
        <div class="sc-table-wrap">
          <table class="sc-table">
            <thead>
              <tr><th scope="col">Fleet</th><th scope="col">Location</th><th scope="col">Status</th><th scope="col">Stance</th><th scope="col" class="num">Ships</th><th scope="col">Lanes in reach</th></tr>
            </thead>
            <tbody>
              @for (f of fleets(); track f.id) {
                <tr>
                  <td><strong>{{ f.name }}</strong></td>
                  <td [title]="f.locationId">{{ f.where }}</td>
                  <td><span class="sc-chip" [class.sc-chip--warn]="f.moving" [class.sc-chip--good]="!f.moving && !f.idle">{{ f.status }}</span></td>
                  <td>{{ f.stance }}</td>
                  <td class="num">{{ f.ships }}</td>
                  <td class="lanes">{{ f.lanes }}</td>
                </tr>
              }
            </tbody>
          </table>
        </div>
      } @else {
        <div class="sc-empty">
          <span class="sc-empty-title">No fleets</span>
          <span>Your Sovereign has not built a fleet yet — it needs an operational shipyard.</span>
        </div>
      }
    </section>
  `,
  styles: [
    `
      .lanes {
        color: var(--sc-text-dim);
        min-width: 180px;
      }
    `,
  ],
})
export class EmpireFleetsComponent {
  private readonly store = inject(OwnerViewStore);
  protected readonly totals = this.store.totals;
  protected readonly fleets = computed(() =>
    (this.store.view()?.ownFleets ?? []).map((f) => ({
      id: f.id,
      name: fleetName(f.id),
      locationId: f.location ?? '',
      where: f.enRoute ? 'In transit' : f.location ? systemName(f.location) : 'Deep space',
      moving: f.enRoute,
      idle: f.idle,
      status: f.enRoute ? 'Moving' : f.idle ? 'Idle' : 'On station',
      stance: humanize(f.stance),
      ships: f.totalShips,
      lanes: f.laneNeighbours.map((n) => systemName(n)).join(', ') || '—',
    })),
  );
}
