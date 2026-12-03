import { ChangeDetectionStrategy, Component, computed, effect, inject, untracked } from '@angular/core';
import { RouterLink } from '@angular/router';
import { SystemCatalogService } from '../../services/system-catalog.service';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { humanize } from '../../util/format';
import { planetName, planetOrbitOf, starIdOf, systemName } from '../../util/system-names';

/**
 * `/empire/planets` — every colonised planet, grouped by system. Slot usage is
 * from the WorldView; biome / size / yields from the immutable catalog.
 */
@Component({
  selector: 'app-empire-planets',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    @for (s of systems(); track s.id) {
      <section class="sc-panel sc-panel--solid" [attr.aria-label]="s.name">
        <h2 class="sc-head">
          <span class="sys" [title]="s.id">{{ s.name }}</span>
          <span class="sc-head-rule"></span>
          @if (s.shipyard) { <span class="sc-tag">{{ s.shipyard }}</span> }
          <span class="sc-num">{{ s.lanes }} {{ s.lanes === 1 ? 'lane' : 'lanes' }}</span>
        </h2>
        <div class="sc-table-wrap">
          <table class="sc-table">
            <thead>
              <tr><th scope="col">Planet</th><th scope="col">World</th><th scope="col">Base yield</th><th scope="col" class="num">Slots built</th><th scope="col"><span class="sc-sr-only">Usage</span></th></tr>
            </thead>
            <tbody>
              @for (p of s.planets; track p.id) {
                <tr>
                  <th scope="row"><a [routerLink]="['../planet', p.id]" queryParamsHandling="preserve">{{ p.name }}</a></th>
                  <td>{{ p.world }}</td>
                  <td>{{ p.yields }}</td>
                  <td class="num">{{ p.used }} / {{ p.total }}</td>
                  <td class="bar"><span class="sc-meter"><span [style.width.%]="p.total ? (p.used / p.total) * 100 : 0"></span></span></td>
                </tr>
              }
            </tbody>
          </table>
        </div>
      </section>
    } @empty {
      <div class="sc-panel sc-panel--solid sc-empty">
        <span class="sc-empty-title">No colonies</span>
        <span>Your Sovereign holds no planets right now.</span>
      </div>
    }
  `,
  styles: [
    `
      :host {
        display: flex;
        flex-direction: column;
        gap: var(--sp-4);
      }
      .sys {
        font: 600 15px/1 var(--din-display);
        letter-spacing: 0.8px;
        color: #fff;
      }
      th[scope='row'] {
        font-weight: 500;
        text-align: left;
        text-transform: none;
        letter-spacing: 0;
        font-size: var(--fs-sm);
        color: #fff;
        border-top: 1px solid var(--sc-border);
      }
      .bar {
        width: 120px;
      }
      @media (max-width: 640px) {
        .bar {
          display: none;
        }
      }
    `,
  ],
})
export class EmpirePlanetsComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly session = inject(MatchSessionStore);
  private readonly catalog = inject(SystemCatalogService);

  protected readonly systems = computed(() => {
    const seed = this.session.seed();
    this.catalog.details();
    return (this.store.view()?.ownSystems ?? []).map((s) => {
      const detail = this.catalog.get(seed, starIdOf(s.id));
      return {
        id: s.id,
        name: systemName(s.id),
        lanes: s.laneNeighbours.length,
        shipyard: s.hasActiveShipyard ? 'Shipyard' : s.hasShipyard ? 'Shipyard building' : '',
        planets: s.ownedPlanets.map((p) => {
          const d = detail?.planets.find((x) => x.orbitIndex === planetOrbitOf(p.id));
          const yields = d
            ? Object.entries(d.baseYields ?? {})
                .map(([k, v]) => `${humanize(k)} +${v}`)
                .join(' · ') || 'None'
            : '…';
          return {
            id: p.id,
            name: planetName(p.id),
            world: d ? `${humanize(d.biome)} · ${humanize(d.size)}` : '…',
            yields,
            total: p.slotsTotal,
            used: Math.max(0, p.slotsTotal - p.freeSlots),
          };
        }),
      };
    });
  });

  constructor() {
    effect(() => {
      const ids = (this.store.view()?.ownSystems ?? []).map((s) => starIdOf(s.id));
      const seed = this.session.seed();
      if (this.session.summary()) untracked(() => this.catalog.ensure(seed, ids));
    });
  }
}
