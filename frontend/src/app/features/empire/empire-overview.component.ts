import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { eventSentence } from '../../stores/event-format';
import { EventsStore, eventKey } from '../../stores/events.store';
import { FactionStore } from '../../stores/faction.store';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { reputation } from '../../util/format';

/** `/empire` — the owner's empire at a glance. Every number is from the WorldView or the public roster. */
@Component({
  selector: 'app-empire-overview',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    @if (view(); as v) {
      <div class="sc-grid sc-grid--2">
        <section class="sc-panel sc-panel--solid" aria-labelledby="ov-emp">
          <h2 class="sc-head" id="ov-emp">Holdings<span class="sc-head-rule"></span></h2>
          <div class="sc-panel-body">
            <div class="sc-stats">
              <a class="sc-stat link" routerLink="planets"><span class="sc-stat-value">{{ t().systems }}</span><span class="sc-stat-label">Systems</span></a>
              <a class="sc-stat link" routerLink="planets"><span class="sc-stat-value">{{ t().planets }}</span><span class="sc-stat-label">Planets</span></a>
              <div class="sc-stat"><span class="sc-stat-value">{{ t().slotsUsed }}<small>/{{ t().slotsTotal }}</small></span><span class="sc-stat-label">Slots built</span></div>
              <div class="sc-stat"><span class="sc-stat-value">{{ t().shipyards }}</span><span class="sc-stat-label">Shipyards</span></div>
              <a class="sc-stat link" routerLink="fleets"><span class="sc-stat-value">{{ t().fleets }}</span><span class="sc-stat-label">Fleets</span></a>
              <a class="sc-stat link" routerLink="fleets"><span class="sc-stat-value">{{ t().ships }}</span><span class="sc-stat-label">Ships</span></a>
              <a class="sc-stat link" routerLink="fleets"><span class="sc-stat-value">{{ t().shipsBuilding }}</span><span class="sc-stat-label">Hulls in yards</span></a>
              <a class="sc-stat link" routerLink="trade"><span class="sc-stat-value">{{ t().routes }}</span><span class="sc-stat-label">Trade routes</span></a>
            </div>
            <div class="build">
              <span class="sc-caption">Building slots in use</span>
              <span class="sc-meter" role="img" [attr.aria-label]="t().slotsUsed + ' of ' + t().slotsTotal + ' building slots used'">
                <span [style.width.%]="t().slotsTotal ? (t().slotsUsed / t().slotsTotal) * 100 : 0"></span>
              </span>
            </div>
          </div>
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="ov-st">
          <h2 class="sc-head" id="ov-st">Standing<span class="sc-head-rule"></span></h2>
          <div class="sc-panel-body">
            <div class="sc-stats">
              <div class="sc-stat"><span class="sc-stat-value">{{ rep(v.self.reputation) }}</span><span class="sc-stat-label">Reputation</span></div>
              <a class="sc-stat link" routerLink="wars" [class.alert]="v.atWarWith.length > 0"><span class="sc-stat-value">{{ v.atWarWith.length }}</span><span class="sc-stat-label">Wars</span></a>
              <a class="sc-stat link" routerLink="trade"><span class="sc-stat-value">{{ activeTreaties() }}</span><span class="sc-stat-label">Treaties</span></a>
              <a class="sc-stat link" routerLink="trade"><span class="sc-stat-value">{{ offers() }}</span><span class="sc-stat-label">Open offers</span></a>
              <a class="sc-stat link" routerLink="trade"><span class="sc-stat-value">{{ v.orders.length }}</span><span class="sc-stat-label">Market orders</span></a>
              <a class="sc-stat link" routerLink="tech"><span class="sc-stat-value">{{ v.self.techKnown.length }}</span><span class="sc-stat-label">Techs known</span></a>
              <div class="sc-stat"><span class="sc-stat-value">{{ v.neighbours.length }}</span><span class="sc-stat-label">Systems in sight</span></div>
            </div>
          </div>
        </section>
      </div>

      <section class="sc-panel sc-panel--solid" aria-labelledby="ov-ev">
        <h2 class="sc-head" id="ov-ev">Recent public events involving you<span class="sc-head-rule"></span></h2>
        <ul class="sc-list">
          @for (e of myEvents(); track e.key) {
            <li class="sc-row"><span class="sc-num sc-faint tick">T{{ e.tick }}</span><span class="sc-row-main">{{ e.text }}</span></li>
          } @empty {
            <li class="sc-empty sc-empty--compact">Nothing yet — public events naming your Sovereign appear here.</li>
          }
        </ul>
      </section>
    }
  `,
  styles: [
    `
      :host {
        display: flex;
        flex-direction: column;
        gap: var(--sp-4);
      }
      .link {
        text-decoration: none;
      }
      .link:hover {
        border-color: var(--sc-border-bright);
      }
      .alert {
        border-color: var(--sc-bad);
      }
      .sc-stat-value small {
        font-size: 13px;
        color: var(--sc-text-faint);
      }
      .build {
        display: flex;
        flex-direction: column;
        gap: 6px;
        margin-top: var(--sp-4);
      }
      .tick {
        min-width: 5ch;
      }
    `,
  ],
})
export class EmpireOverviewComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly events = inject(EventsStore);
  private readonly factions = inject(FactionStore);
  private readonly session = inject(MatchSessionStore);

  protected readonly view = this.store.view;
  protected readonly t = this.store.totals;
  protected readonly rep = reputation;
  protected readonly activeTreaties = computed(
    () => this.view()?.treaties.filter((x) => x.status === 'ACTIVE').length ?? 0,
  );
  /** Open trade offers either way (older servers only list the received ones). */
  protected readonly offers = computed(() => {
    const v = this.view();
    return v ? Math.max(v.tradeOffers.length, v.pendingOffers.length) : 0;
  });
  protected readonly myEvents = computed(() => {
    const me = this.session.mySeat();
    this.factions.factions();
    const nameOf = (id: string): string => this.factions.getById(id)?.name ?? id;
    return this.events
      .newest(200)
      .filter((e) => me !== null && e.parties.includes(me))
      .slice(0, 8)
      .map((e) => ({ key: eventKey(e), tick: e.tick, text: eventSentence(e, nameOf) }));
  });
}
