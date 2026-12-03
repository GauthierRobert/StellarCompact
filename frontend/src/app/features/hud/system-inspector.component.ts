import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import {
  MatchRestClientService,
  type SystemDetail,
} from '../../services/match-rest-client.service';
import { CameraStore } from '../../stores/camera.store';
import { FactionStore } from '../../stores/faction.store';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OverlayStore } from '../../stores/overlay.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { SelectionStore } from '../../stores/selection.store';
import { humanize } from '../../util/format';
import { starIdOf, systemName } from '../../util/system-names';

const ROMAN = ['I', 'II', 'III', 'IV', 'V', 'VI', 'VII', 'VIII', 'IX', 'X', 'XI', 'XII'];
const SPECTRAL: Record<string, string> = {
  O: 'Blue giant',
  B: 'Blue-white star',
  A: 'White star',
  F: 'Yellow-white star',
  G: 'Yellow dwarf',
  K: 'Orange dwarf',
  M: 'Red dwarf',
};

type Load =
  | { readonly state: 'loading' }
  | { readonly state: 'error' }
  | { readonly state: 'ready'; readonly detail: SystemDetail };

/**
 * Selection panel for a LIVE system. Everything shown is real:
 *  - the star + planet roster from the immutable catalog endpoint
 *    `GET /api/galaxy/{seed}/system/{starId}` (cached per star),
 *  - ownership / contested / blockade / fleet presence / routes from the public
 *    overlay (updates as ticks arrive),
 *  - and, only for the viewer's OWN systems, slot usage from their WorldView.
 */
@Component({
  selector: 'app-system-inspector',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (sel(); as s) {
      <section class="sc-panel" aria-labelledby="insp-h">
        <div class="head">
          <div class="title">
            <span class="sc-eyebrow">System</span>
            <h2 id="insp-h" class="name" [title]="s.systemId">{{ s.name }}</h2>
          </div>
          <button type="button" class="sc-btn sc-btn--quiet sc-btn--icon sc-btn--sm" aria-label="Close system panel" (click)="close()">✕</button>
        </div>

        <div class="body">
          <div class="sc-row-wrap">
            @if (owner(); as o) {
              <span class="sc-chip" [title]="'Owned by ' + o.name">
                <span class="sc-swatch" [style.background]="o.colour"></span>{{ o.name }}
              </span>
            } @else {
              <span class="sc-chip">Unclaimed</span>
            }
            @if (ov()?.battle) { <span class="sc-chip sc-chip--bad">Contested</span> }
            @if (ov()?.blockaded) { <span class="sc-chip sc-chip--warn">Blockaded</span> }
            @if (mine()) { <span class="sc-chip sc-chip--solid">Yours</span> }
          </div>

          <dl class="sc-kv">
            @if (starClass(); as c) {
              <dt>Star</dt><dd>{{ c }}</dd>
            }
            <dt>Fleets present</dt>
            <dd>{{ fleetNames() || 'None' }}</dd>
            <dt>Trade routes</dt>
            <dd>{{ routeNames() || 'None' }}</dd>
            @if (mine(); as m) {
              <dt>Shipyard</dt>
              <dd>{{ m.hasActiveShipyard ? 'Operational' : m.hasShipyard ? 'Under construction' : 'None' }}</dd>
            }
          </dl>

          <h3 class="sc-eyebrow">Planets</h3>
          @switch (load().state) {
            @case ('loading') {
              <div class="skels" aria-busy="true" aria-label="Loading planets">
                <span class="sc-skel"></span><span class="sc-skel"></span><span class="sc-skel"></span>
              </div>
            }
            @case ('error') {
              <div class="sc-notice sc-notice--error" role="alert">
                <span>Planet data could not be loaded.</span>
                <button type="button" class="sc-btn sc-btn--sm" (click)="retry()">Retry</button>
              </div>
            }
            @case ('ready') {
              <ul class="planets">
                @for (p of planets(); track p.orbit) {
                  <li class="planet">
                    <span class="orbit sc-num">{{ p.roman }}</span>
                    <span class="p-main">
                      <span class="p-name">{{ p.biome }} <span class="sc-faint">· {{ p.size }}</span></span>
                      <span class="p-sub">{{ p.yields }}</span>
                    </span>
                    <span class="slots sc-num" [title]="p.slotsTitle">{{ p.slots }}</span>
                  </li>
                } @empty {
                  <li class="sc-faint p-none">No planets orbit this star.</li>
                }
              </ul>
            }
          }
          <button type="button" class="sc-btn sc-btn--sm" (click)="centre()">Centre on map</button>
        </div>
      </section>
    }
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .head {
        display: flex;
        align-items: flex-start;
        justify-content: space-between;
        gap: var(--sp-2);
        padding: 12px 8px 0 14px;
      }
      .title {
        display: flex;
        flex-direction: column;
        gap: 4px;
        min-width: 0;
      }
      .name {
        font: 700 var(--fs-lg) / 1.1 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
      }
      .body {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
        padding: 12px 14px 14px;
      }
      .skels {
        display: flex;
        flex-direction: column;
        gap: 8px;
      }
      .planets {
        margin: 0;
        padding: 0;
        list-style: none;
      }
      .planet {
        display: grid;
        grid-template-columns: 3ch minmax(0, 1fr) auto;
        gap: 10px;
        align-items: center;
        padding: 7px 0;
        border-top: 1px solid rgba(255, 255, 255, 0.08);
      }
      .planet:first-child {
        border-top: 0;
      }
      .orbit {
        color: var(--sc-text-faint);
        font-size: var(--fs-label);
      }
      .p-main {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 0;
      }
      .p-name {
        font-size: var(--fs-sm);
      }
      .p-sub,
      .p-none {
        font-size: var(--fs-micro);
        color: var(--sc-text-faint);
      }
      .slots {
        font-size: var(--fs-label);
        color: var(--sc-text-dim);
        white-space: nowrap;
      }
    `,
  ],
})
export class SystemInspectorComponent {
  private readonly selection = inject(SelectionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly factions = inject(FactionStore);
  private readonly session = inject(MatchSessionStore);
  private readonly ownerView = inject(OwnerViewStore);
  private readonly rest = inject(MatchRestClientService);
  private readonly camera = inject(CameraStore);

  /** Immutable catalog detail, cached per `seed/starId` for the session. */
  private readonly cache = new Map<string, SystemDetail>();
  private seq = 0;

  protected readonly sel = this.selection.selectedSystem;
  protected readonly load = signal<Load>({ state: 'loading' });

  protected readonly ov = computed(() => {
    const s = this.sel();
    this.overlay.asOfTick(); // re-read as the overlay advances
    return s ? this.overlay.getSystem(s.systemId) : undefined;
  });
  protected readonly owner = computed(() => {
    const id = this.ov()?.ownerFactionId ?? this.sel()?.ownerFactionId ?? null;
    this.factions.factions();
    return id ? (this.factions.getById(id) ?? { name: id, colour: '#8b8b95' }) : null;
  });
  protected readonly mine = computed(() => {
    const s = this.sel();
    return s ? (this.ownerView.view()?.ownSystems.find((o) => o.id === s.systemId) ?? null) : null;
  });
  protected readonly starClass = computed(() => {
    const l = this.load();
    const k = l.state === 'ready' ? l.detail.spectral : (this.sel()?.starClass ?? '');
    return k ? `${SPECTRAL[k] ?? 'Star'} (class ${k})` : '';
  });
  protected readonly fleetNames = computed(() =>
    (this.ov()?.fleets ?? []).map((id) => this.factions.getById(id)?.name ?? id).join(', '),
  );
  protected readonly routeNames = computed(() => {
    const id = this.sel()?.systemId;
    if (!id) return '';
    return this.overlay
      .activeRoutes()
      .filter((r) => r.fromSystemId === id || r.toSystemId === id)
      .map((r) => systemName(r.fromSystemId === id ? r.toSystemId : r.fromSystemId))
      .filter((v, i, a) => a.indexOf(v) === i)
      .join(', ');
  });
  protected readonly planets = computed(() => {
    const l = this.load();
    if (l.state !== 'ready') return [];
    const sysId = this.sel()?.systemId ?? '';
    const mine = this.mine();
    return l.detail.planets.map((p) => {
      const total = p.groundSlots + p.orbitalSlots;
      const own = mine?.ownedPlanets.find((o) => o.id === `${sysId}-p${p.orbitIndex}`);
      const yields = Object.entries(p.baseYields ?? {})
        .map(([k, v]) => `${humanize(k)} +${v}`)
        .join(' · ');
      return {
        orbit: p.orbitIndex,
        roman: ROMAN[p.orbitIndex] ?? String(p.orbitIndex + 1),
        biome: humanize(p.biome),
        size: humanize(p.size),
        yields: yields || 'No base yield',
        slots: own ? `${own.slotsTotal - own.freeSlots}/${own.slotsTotal} built` : `${total} slots`,
        slotsTitle: own
          ? `${own.slotsTotal - own.freeSlots} of ${own.slotsTotal} building slots used (your colony)`
          : `${p.groundSlots} ground + ${p.orbitalSlots} orbital building slots`,
      };
    });
  });

  constructor() {
    effect(() => {
      const id = this.sel()?.systemId;
      const seed = this.session.seed();
      if (id) untracked(() => void this.fetch(seed, starIdOf(id)));
    });
  }

  protected retry(): void {
    const id = this.sel()?.systemId;
    if (id) void this.fetch(this.session.seed(), starIdOf(id));
  }

  protected close(): void {
    this.selection.clearSelection();
  }

  protected centre(): void {
    const o = this.ov();
    if (o?.x !== undefined && o.y !== undefined) {
      this.camera.jumpTo(o.x, o.y, Math.max(this.camera.state().tz, 6));
    }
  }

  private async fetch(seed: string, starId: string): Promise<void> {
    const key = `${seed}/${starId}`;
    const hit = this.cache.get(key);
    const seq = ++this.seq;
    if (hit) {
      this.load.set({ state: 'ready', detail: hit });
      return;
    }
    this.load.set({ state: 'loading' });
    try {
      const detail = await this.rest.fetchSystemDetail(seed, starId);
      if (this.cache.size > 200) this.cache.clear();
      this.cache.set(key, detail);
      if (seq === this.seq) this.load.set({ state: 'ready', detail });
    } catch {
      if (seq === this.seq) this.load.set({ state: 'error' });
    }
  }
}
