import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { CameraStore } from '../../stores/camera.store';
import { FactionStore } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { SelectionStore } from '../../stores/selection.store';
import { humanize, reputation } from '../../util/format';
import { fleetName, systemName } from '../../util/system-names';

/** Rows shown per list in the rail; the Empire pages show everything. */
export const RAIL_ROWS = 5;

/**
 * Owner-mode left rail: the viewer's OWN empire, straight from the live
 * WorldView (OwnerViewStore). No field is invented — what the view does not
 * carry is simply not shown.
 */
@Component({
  selector: 'app-owner-rail',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    @if (view(); as v) {
      <section class="sc-panel" aria-labelledby="or-emp">
        <h2 class="sc-head" id="or-emp">
          <span class="sc-swatch" [style.background]="tint()"></span>
          <span class="sc-truncate" [title]="selfName()">{{ selfName() }}</span>
          <span class="sc-head-rule"></span>
          <a class="more" routerLink="/empire">Empire →</a>
        </h2>
        <div class="pad">
          <div class="sc-stats tiles">
            <div class="sc-stat"><span class="sc-stat-value">{{ totals().systems }}</span><span class="sc-stat-label">Systems</span></div>
            <div class="sc-stat"><span class="sc-stat-value">{{ totals().planets }}</span><span class="sc-stat-label">Planets</span></div>
            <div class="sc-stat"><span class="sc-stat-value">{{ totals().ships }}</span><span class="sc-stat-label">Ships</span></div>
            <div class="sc-stat" [title]="totals().slotsUsed + ' of ' + totals().slotsTotal + ' building slots used'">
              <span class="sc-stat-value">{{ totals().slotsUsed }}<small>/{{ totals().slotsTotal }}</small></span>
              <span class="sc-stat-label">Slots built</span>
            </div>
          </div>
          <dl class="sc-kv">
            <dt>Reputation</dt><dd>{{ rep(v.self.reputation) }}</dd>
          </dl>
        </div>
      </section>

      <section class="sc-panel" aria-labelledby="or-sys">
        <h2 class="sc-head" id="or-sys">Systems<span class="sc-head-rule"></span>
          <a class="more" routerLink="/empire/planets">All →</a></h2>
        <ul class="sc-list">
          @for (s of systems(); track s.id) {
            <li class="sc-row">
              <button type="button" class="pick" (click)="focus(s.id)" [title]="'Show ' + s.name + ' on the map'">
                <span class="sc-row-main">
                  <span class="sc-truncate">{{ s.name }}</span>
                  <span class="sc-row-sub">{{ s.planets }} {{ s.planets === 1 ? 'planet' : 'planets' }} · {{ s.used }}/{{ s.total }} slots</span>
                </span>
                @if (s.shipyard) { <span class="sc-tag">Shipyard</span> }
              </button>
            </li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No systems held.</li>
          }
        </ul>
      </section>

      <section class="sc-panel" aria-labelledby="or-fl">
        <h2 class="sc-head" id="or-fl">Fleets<span class="sc-head-rule"></span>
          <a class="more" routerLink="/empire/fleets">All →</a></h2>
        <ul class="sc-list">
          @for (f of fleets(); track f.id) {
            <li class="sc-row">
              <span class="sc-row-main">
                <span class="sc-truncate">{{ f.name }}</span>
                <span class="sc-row-sub sc-truncate">{{ f.where }}</span>
              </span>
              <span class="sc-num ships" title="Ships">{{ f.ships }}</span>
              <span class="sc-tag" [class.tag-warn]="f.moving">{{ f.state }}</span>
            </li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No fleets.</li>
          }
        </ul>
      </section>

      <section class="sc-panel" aria-labelledby="or-dip">
        <h2 class="sc-head" id="or-dip">Diplomacy<span class="sc-head-rule"></span>
          <a class="more" routerLink="/empire/trade">All →</a></h2>
        <ul class="sc-list">
          @for (w of wars(); track w.id) {
            <li class="sc-row">
              <span class="sc-swatch" [style.background]="w.colour"></span>
              <span class="sc-row-main sc-truncate">{{ w.name }}</span>
              <span class="sc-chip sc-chip--bad">At war</span>
            </li>
          }
          @for (t of treaties(); track t.id) {
            <li class="sc-row">
              <span class="sc-swatch" [style.background]="t.colour"></span>
              <span class="sc-row-main">
                <span class="sc-truncate">{{ t.with }}</span>
                <span class="sc-row-sub">{{ t.type }}</span>
              </span>
              <span class="sc-chip" [class.sc-chip--good]="t.active">{{ t.status }}</span>
            </li>
          }
          @if (v.pendingOffers.length > 0) {
            <li class="sc-row">
              <span class="sc-row-main">{{ v.pendingOffers.length }} pending trade {{ v.pendingOffers.length === 1 ? 'offer' : 'offers' }}</span>
              <a class="more" routerLink="/empire/trade">Review →</a>
            </li>
          }
          @if (wars().length === 0 && treaties().length === 0 && v.pendingOffers.length === 0) {
            <li class="sc-empty sc-empty--compact">No wars, treaties or offers.</li>
          }
        </ul>
      </section>

      <section class="sc-panel" aria-labelledby="or-res">
        <h2 class="sc-head" id="or-res">Research<span class="sc-head-rule"></span>
          <span class="sc-num">{{ v.self.techKnown.length }} known</span></h2>
        <ul class="sc-list">
          @for (t of v.self.techResearching; track t) {
            <li class="sc-row"><span class="sc-row-main sc-truncate">{{ human(t) }}</span><span class="sc-chip sc-chip--info">In the lab</span></li>
          } @empty {
            <li class="sc-empty sc-empty--compact">Nothing in the lab.</li>
          }
        </ul>
      </section>

      <section class="sc-panel" aria-labelledby="or-in">
        <h2 class="sc-head" id="or-in">Inbox<span class="sc-head-rule"></span>
          <span class="sc-num">{{ inboxCount() }}</span></h2>
        <ul class="sc-list">
          @for (m of inbox(); track $index) {
            <li class="sc-row msg">
              <span class="sc-row-sub">T{{ m.tick }} · {{ m.from }}</span>
              <span class="msg-text">{{ m.text }}</span>
            </li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No messages from other Sovereigns yet.</li>
          }
        </ul>
      </section>
    } @else {
      <section class="sc-panel" aria-busy="true" aria-label="Loading your empire">
        <div class="pad skel">
          <span class="sc-skel"></span><span class="sc-skel sc-skel--row"></span><span class="sc-skel"></span>
        </div>
      </section>
    }
  `,
  styles: [
    `
      :host {
        display: contents;
      }
      .pad {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
        padding: 0 14px 14px;
      }
      .skel {
        padding-top: 14px;
      }
      .tiles {
        grid-template-columns: repeat(2, 1fr);
      }
      .sc-stat-value small {
        font-size: 13px;
        color: var(--sc-text-faint);
      }
      .more {
        font: 600 var(--fs-micro) / 1 var(--din-body);
        letter-spacing: 1px;
        color: var(--sc-text-dim);
        text-decoration: none;
        white-space: nowrap;
      }
      .more:hover {
        color: #fff;
        text-decoration: underline;
      }
      .pick {
        all: unset;
        display: flex;
        align-items: center;
        gap: var(--sp-3);
        width: 100%;
        min-width: 0;
        cursor: pointer;
      }
      .pick:focus-visible {
        outline: var(--focus-ring);
        outline-offset: 4px;
      }
      .pick:hover .sc-truncate {
        text-decoration: underline;
      }
      .ships {
        min-width: 3ch;
        text-align: right;
      }
      .tag-warn {
        color: var(--sc-warn);
        border-color: var(--sc-warn);
      }
      .msg {
        flex-direction: column;
        align-items: flex-start;
        gap: 4px;
      }
      .msg-text {
        overflow-wrap: anywhere;
      }
    `,
  ],
})
export class OwnerRailComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly camera = inject(CameraStore);
  private readonly selection = inject(SelectionStore);

  protected readonly view = this.store.view;
  protected readonly totals = this.store.totals;
  protected readonly rep = reputation;
  protected readonly human = humanize;

  protected readonly tint = computed(() => {
    this.factions.factions();
    return this.factions.getById(this.view()?.self.id ?? '')?.colour ?? '#8b8b95';
  });

  protected readonly systems = computed(() =>
    (this.view()?.ownSystems ?? []).slice(0, RAIL_ROWS).map((s) => {
      let total = 0;
      let free = 0;
      for (const p of s.ownedPlanets) {
        total += p.slotsTotal;
        free += p.freeSlots;
      }
      return {
        id: s.id,
        name: systemName(s.id),
        planets: s.ownedPlanets.length,
        total,
        used: total - free,
        shipyard: s.hasActiveShipyard,
      };
    }),
  );

  /**
   * The owner's Sovereign under its display name (the public roster's `name`);
   * the WorldView's own `self.name` is the engine's fixed name — the server never
   * puts a display name into an agent's view.
   */
  protected readonly selfName = computed(() => {
    this.factions.factions();
    const self = this.view()?.self;
    return self ? (this.factions.getById(self.id)?.name ?? self.name) : '';
  });

  protected readonly fleets = computed(() =>
    (this.view()?.ownFleets ?? []).slice(0, RAIL_ROWS).map((f) => ({
      id: f.id,
      name: fleetName(f.id),
      where: f.enRoute ? 'In transit' : f.location ? systemName(f.location) : 'Deep space',
      ships: f.totalShips,
      moving: f.enRoute,
      state: f.enRoute ? 'Moving' : f.idle ? 'Idle' : humanize(f.stance),
    })),
  );

  protected readonly wars = computed(() => {
    this.factions.factions();
    return (this.view()?.atWarWith ?? []).map((id) => ({
      id,
      name: this.factions.getById(id)?.name ?? id,
      colour: this.factions.getById(id)?.colour ?? '#8b8b95',
    }));
  });

  protected readonly treaties = computed(() => {
    const v = this.view();
    if (!v) return [];
    this.factions.factions();
    return v.treaties.slice(0, RAIL_ROWS).map((t) => {
      const other = t.parties.find((p) => p !== v.self.id) ?? t.parties[0] ?? '';
      return {
        id: t.id,
        with: this.factions.getById(other)?.name ?? other,
        colour: this.factions.getById(other)?.colour ?? '#8b8b95',
        type: humanize(t.type),
        status: humanize(t.status),
        active: t.status === 'ACTIVE',
      };
    });
  });

  protected readonly inboxCount = computed(() => this.store.inboxHistory().length);
  protected readonly inbox = computed(() => {
    this.factions.factions();
    return this.store
      .inboxHistory()
      .slice(0, 3)
      .map((m) => ({ ...m, from: this.factions.getById(m.from)?.name ?? m.from }));
  });

  /** Centre the map on one of the viewer's systems and select it. */
  protected focus(systemId: string): void {
    const sys = this.overlay.getSystem(systemId);
    if (sys?.x !== undefined && sys.y !== undefined) {
      this.camera.jumpTo(sys.x, sys.y, Math.max(this.camera.state().tz, 6));
    }
    this.selection.selectSystem({
      systemId,
      name: systemName(systemId),
      ownerFactionId: this.view()?.self.id ?? null,
      starClass: '',
      planets: [],
      blockaded: sys?.blockaded ?? false,
      battle: sys?.battle ?? false,
    });
  }
}
