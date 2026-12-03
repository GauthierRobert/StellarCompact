import { ChangeDetectionStrategy, Component, computed, effect, inject, untracked } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { map } from 'rxjs';
import { SystemCatalogService } from '../../services/system-catalog.service';
import { FactionStore } from '../../stores/faction.store';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OwnerViewStore, buildingsText, terraformState } from '../../stores/owner-view.store';
import { humanize } from '../../util/format';
import { planetName, planetOrbitOf, starIdOf, systemName } from '../../util/system-names';

/** `/empire/planet/:id` — one colonised planet and the system around it. */
@Component({
  selector: 'app-empire-planet-detail',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <a class="sc-btn sc-btn--quiet sc-btn--sm back" routerLink="../../planets" queryParamsHandling="preserve">← All planets</a>
    @if (planet(); as p) {
      <div class="sc-grid sc-grid--2">
        <section class="sc-panel sc-panel--solid" aria-labelledby="pd-h">
          <h2 class="sc-head" id="pd-h">Planet<span class="sc-head-rule"></span></h2>
          <div class="sc-panel-body body">
            <h3 class="sc-h2" [title]="p.id">{{ p.name }}</h3>
            <dl class="sc-kv">
              <dt>World</dt><dd>{{ p.world }}</dd>
              <dt>Orbit</dt><dd>{{ p.orbit }}</dd>
              <dt>Base yield</dt><dd>{{ p.yields }}</dd>
              <dt>Ground / orbital slots</dt><dd>{{ p.split }}</dd>
              <dt>Slots built</dt><dd>{{ p.used }} / {{ p.total }}</dd>
              <dt>Terraforming</dt>
              <dd>
                @if (p.terraform; as t) {
                  <span class="sc-chip" [class.sc-chip--good]="t.ready">{{ t.label }}</span>
                } @else {
                  No terraformer
                }
              </dd>
            </dl>
            <span class="sc-meter" role="img" [attr.aria-label]="p.used + ' of ' + p.total + ' slots built'">
              <span [style.width.%]="p.total ? (p.used / p.total) * 100 : 0"></span>
            </span>
            <p class="sc-caption">
              The Sovereign's view reports how many of a planet's slots are in use; buildings are listed per system.
            </p>
          </div>
        </section>
        <section class="sc-panel sc-panel--solid" aria-labelledby="pd-sys">
          <h2 class="sc-head" id="pd-sys">System<span class="sc-head-rule"></span></h2>
          <div class="sc-panel-body body">
            <h3 class="sc-h3" [title]="p.systemId">{{ p.systemName }}</h3>
            <dl class="sc-kv">
              <dt>Star</dt><dd>{{ p.star }}</dd>
              <dt>Your planets here</dt><dd>{{ p.siblings }}</dd>
              <dt>Shipyard</dt><dd>{{ p.shipyard }}</dd>
              <dt>Buildings</dt><dd>{{ p.buildings || 'None yet' }}</dd>
            </dl>
            <span class="sc-eyebrow">Hyperlanes out</span>
            <ul class="sc-list">
              @for (n of p.lanes; track n.id) {
                <li class="sc-row lane">
                  <span class="sc-swatch" [style.background]="n.colour"></span>
                  <span class="sc-row-main sc-truncate" [title]="n.id">{{ n.name }}</span>
                  <span class="sc-row-sub">{{ n.owner }}</span>
                </li>
              } @empty {
                <li class="sc-faint">No lanes known.</li>
              }
            </ul>
          </div>
        </section>
      </div>
    } @else {
      <div class="sc-panel sc-panel--solid sc-empty">
        <span class="sc-empty-title">Planet not found</span>
        <span>Your Sovereign does not hold this planet (it may have been lost).</span>
        <a class="sc-btn sc-btn--primary" routerLink="../../planets" queryParamsHandling="preserve">All planets</a>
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
      .back {
        align-self: flex-start;
      }
      .body {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
      }
      .lane {
        padding-left: 0;
        padding-right: 0;
      }
    `,
  ],
})
export class EmpirePlanetDetailComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly store = inject(OwnerViewStore);
  private readonly session = inject(MatchSessionStore);
  private readonly catalog = inject(SystemCatalogService);
  private readonly factions = inject(FactionStore);

  private readonly id = toSignal(this.route.paramMap.pipe(map((p) => p.get('id') ?? '')), {
    initialValue: this.route.snapshot.paramMap.get('id') ?? '',
  });

  protected readonly planet = computed(() => {
    const id = this.id();
    const v = this.store.view();
    const sys = v?.ownSystems.find((s) => s.ownedPlanets.some((p) => p.id === id));
    const own = sys?.ownedPlanets.find((p) => p.id === id);
    if (!v || !sys || !own) return null;
    this.catalog.details();
    this.factions.factions();
    const detail = this.catalog.get(this.session.seed(), starIdOf(sys.id));
    const orbit = planetOrbitOf(id);
    const d = detail?.planets.find((x) => x.orbitIndex === orbit);
    return {
      id,
      name: planetName(id),
      world: d
        ? `${humanize(own.biome ?? d.biome)} · ${humanize(d.size)}`
        : own.biome
          ? humanize(own.biome)
          : 'Loading…',
      terraform: terraformState(own),
      buildings: buildingsText(sys.buildings),
      orbit: orbit === null ? '—' : `${orbit + 1} of ${detail?.planets.length ?? '…'}`,
      yields: d
        ? Object.entries(d.baseYields ?? {})
            .map(([k, val]) => `${humanize(k)} +${val}`)
            .join(' · ') || 'None'
        : 'Loading…',
      split: d ? `${d.groundSlots} / ${d.orbitalSlots}` : '…',
      total: own.slotsTotal,
      used: Math.max(0, own.slotsTotal - own.freeSlots),
      systemId: sys.id,
      systemName: systemName(sys.id),
      star: detail ? `Class ${detail.spectral}` : 'Loading…',
      siblings: sys.ownedPlanets.length,
      shipyard: sys.hasActiveShipyard ? 'Operational' : sys.hasShipyard ? 'Under construction' : 'None',
      lanes: sys.laneNeighbours.map((n) => {
        const mine = v.ownSystems.some((s) => s.id === n);
        const ownerId = mine ? v.self.id : (v.neighbours.find((x) => x.systemId === n)?.owner ?? null);
        const f = ownerId ? this.factions.getById(ownerId) : undefined;
        return {
          id: n,
          name: systemName(n),
          owner: mine ? 'Yours' : ownerId ? (f?.name ?? ownerId) : 'Unclaimed / unknown',
          colour: f?.colour ?? '#8b8b95',
        };
      }),
    };
  });

  constructor() {
    effect(() => {
      const id = this.id();
      const seed = this.session.seed();
      if (id && this.session.summary()) untracked(() => this.catalog.ensure(seed, [starIdOf(id)]));
    });
  }
}
