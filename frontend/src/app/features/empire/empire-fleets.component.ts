import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { compact, humanize, inTicks } from '../../util/format';
import { fleetName, systemName } from '../../util/system-names';

/**
 * `/empire/fleets` — the owner's fleets (where they are, what they are doing,
 * how hard they hit) and the hulls still in the shipyards.
 */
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
              <tr><th scope="col">Fleet</th><th scope="col">Location</th><th scope="col">Status</th><th scope="col">Stance</th><th scope="col" class="num">Ships</th><th scope="col" class="num">Strength</th><th scope="col">Lanes in reach</th></tr>
            </thead>
            <tbody>
              @for (f of fleets(); track f.id) {
                <tr>
                  <td><strong>{{ f.name }}</strong></td>
                  <td [title]="f.locationId">{{ f.where }}</td>
                  <td><span class="sc-chip" [class.sc-chip--warn]="f.moving" [class.sc-chip--good]="!f.moving && !f.idle">{{ f.status }}</span></td>
                  <td>{{ f.stance }}</td>
                  <td class="num">{{ f.ships }}</td>
                  <td class="num"><span class="str">{{ f.strength }}@if (f.canCapture) { <span class="sc-tag" title="Strong enough to capture a system">Can capture</span> }</span></td>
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

    <section class="sc-panel sc-panel--solid" aria-labelledby="fl-q">
      <h2 class="sc-head" id="fl-q">Shipyard queue<span class="sc-head-rule"></span>
        <span class="sc-num">{{ builds().length }}</span></h2>
      @if (builds().length > 0) {
        <div class="sc-table-wrap">
          <table class="sc-table">
            <thead>
              <tr><th scope="col">Hull</th><th scope="col">Shipyard</th><th scope="col">Launch</th></tr>
            </thead>
            <tbody>
              @for (b of builds(); track b.id) {
                <tr [title]="b.id">
                  <td><strong>{{ b.hull }}</strong></td>
                  <td [title]="b.systemId">{{ b.system }}</td>
                  <td>
                    @if (b.docked) {
                      <span class="sc-chip sc-chip--warn" title="Finished: it launches when a fleet is parked here or a fleet slot frees up">Docked</span>
                    } @else {
                      <span class="sc-num">{{ b.eta }}</span>
                    }
                  </td>
                </tr>
              }
            </tbody>
          </table>
        </div>
      } @else {
        <div class="sc-empty sc-empty--compact">No hulls under construction.</div>
      }
      @if (slots(); as s) {
        <p class="foot">{{ s }}</p>
      }
    </section>
  `,
  styles: [
    `
      :host {
        display: flex;
        flex-direction: column;
        gap: var(--sp-4);
      }
      .lanes {
        color: var(--sc-text-dim);
        min-width: 180px;
      }
      .str {
        display: inline-flex;
        align-items: center;
        gap: 8px;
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
      strength: f.strength > 0 ? compact(f.strength) : '—',
      canCapture: f.canCapture,
      lanes: f.laneNeighbours.map((n) => systemName(n)).join(', ') || '—',
    })),
  );
  /** Hulls in the yards, soonest launch first. */
  protected readonly builds = computed(() =>
    [...(this.store.view()?.shipBuilds ?? [])]
      .sort((a, b) => a.remainingTicks - b.remainingTicks)
      .map((b) => ({
        id: b.id,
        hull: humanize(b.shipSpec),
        systemId: b.system,
        system: systemName(b.system),
        docked: b.remainingTicks <= 0,
        eta: inTicks(b.remainingTicks),
      })),
  );
  /** Yard and fleet limits from the price list; '' when the view carries none. */
  protected readonly slots = computed(() => {
    const r = this.store.view()?.rules;
    if (!r) return '';
    const free = r.fleetSlotsFree;
    return (
      `Each shipyard queues up to ${r.shipQueuePerSystem} ${r.shipQueuePerSystem === 1 ? 'hull' : 'hulls'} · ` +
      (free > 0 ? `${free} more ${free === 1 ? 'fleet' : 'fleets'} can be founded` : 'Fleet limit reached')
    );
  });
}
