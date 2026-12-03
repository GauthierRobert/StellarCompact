import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { eventCategory, eventSentence } from '../../stores/event-format';
import { EventsStore, eventKey } from '../../stores/events.store';
import { FactionStore } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { compact, reputation } from '../../util/format';
import { fleetName, systemName } from '../../util/system-names';

/**
 * `/empire/wars` — who the owner is at war with, what of the enemy is in sight
 * (fog-limited: ownership + a rough strength only), which of their own systems
 * are contested or blockaded, which enemy trade routes a fleet can strike, and
 * the recent fighting.
 */
@Component({
  selector: 'app-empire-wars',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (view(); as v) {
      <section class="sc-panel sc-panel--solid" aria-labelledby="w-h">
        <h2 class="sc-head" id="w-h">At war with<span class="sc-head-rule"></span><span class="sc-num">{{ enemies().length }}</span></h2>
        @if (enemies().length > 0) {
          <ul class="foes">
            @for (e of enemies(); track e.id) {
              <li class="foe">
                <div class="sc-row-wrap">
                  <span class="sc-swatch" [style.background]="e.colour"></span>
                  <strong class="foe-name">{{ e.name }}</strong>
                  @if (e.out) { <span class="sc-chip">Eliminated</span> } @else { <span class="sc-chip sc-chip--bad">At war</span> }
                </div>
                <dl class="sc-kv">
                  <dt>Rank / score</dt><dd>{{ e.rank }} · {{ e.score }}</dd>
                  <dt>Systems (public)</dt><dd>{{ e.systems }}</dd>
                  <dt>Reputation</dt><dd>{{ e.rep }}</dd>
                  <dt>Their systems in your sight</dt><dd>{{ e.seen }}</dd>
                </dl>
              </li>
            }
          </ul>
        } @else {
          <div class="sc-empty"><span class="sc-empty-title">At peace</span><span>Your Sovereign is not at war with anyone.</span></div>
        }
      </section>

      <div class="sc-grid sc-grid--2">
        <section class="sc-panel sc-panel--solid" aria-labelledby="w-fr">
          <h2 class="sc-head" id="w-fr">Frontier in sight<span class="sc-head-rule"></span><span class="sc-num">{{ frontier().length }}</span></h2>
          <ul class="sc-list">
            @for (n of frontier(); track n.id) {
              <li class="sc-row" [title]="n.id">
                <span class="sc-swatch" [style.background]="n.colour"></span>
                <span class="sc-row-main"><span class="sc-truncate">{{ n.name }}</span>
                  <span class="sc-row-sub">{{ n.owner }} · seen tick {{ n.seen }}</span></span>
                @if (n.hostile) { <span class="sc-chip sc-chip--bad">Hostile</span> }
                <span class="sc-num str" title="Rough strength (fog-limited estimate)">≈{{ n.strength }}</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No neighbouring systems revealed yet.</li>
            }
          </ul>
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="w-th">
          <h2 class="sc-head" id="w-th">Your systems under pressure<span class="sc-head-rule"></span><span class="sc-num">{{ pressured().length }}</span></h2>
          <ul class="sc-list">
            @for (s of pressured(); track s.id) {
              <li class="sc-row" [title]="s.id">
                <span class="sc-row-main sc-truncate">{{ s.name }}</span>
                @if (s.battle) { <span class="sc-chip sc-chip--bad">Contested</span> }
                @if (s.blockaded) { <span class="sc-chip sc-chip--warn">Blockaded</span> }
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">None of your systems is contested or blockaded.</li>
            }
          </ul>
        </section>
      </div>

      <section class="sc-panel sc-panel--solid" aria-labelledby="w-rt">
        <h2 class="sc-head" id="w-rt">Enemy trade routes in strike range<span class="sc-head-rule"></span><span class="sc-num">{{ targets().length }}</span></h2>
        <ul class="sc-list">
          @for (r of targets(); track r.id) {
            <li class="sc-row" [title]="r.id">
              <span class="sc-swatch" [style.background]="r.colour"></span>
              <span class="sc-row-main"><span class="sc-truncate">{{ r.owner }} · at {{ r.at }}</span>
                <span class="sc-row-sub">In reach of {{ r.fleet }}</span></span>
              @if (r.blockaded) { <span class="sc-chip sc-chip--warn">Blockaded</span> }
              @else if (r.suspended) { <span class="sc-chip">Suspended</span> }
              @else if (r.escorted) { <span class="sc-chip" title="Raided recently: a raid ordered now would take nothing">Escorted</span> }
              @else { <span class="sc-chip sc-chip--good">Running</span> }
            </li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No enemy trade route is within reach of your fleets.</li>
          }
        </ul>
      </section>

      <section class="sc-panel sc-panel--solid" aria-labelledby="w-ev">
        <h2 class="sc-head" id="w-ev">Recent conflict involving you<span class="sc-head-rule"></span></h2>
        <ul class="sc-list">
          @for (e of fights(); track e.key) {
            <li class="sc-row"><span class="sc-num sc-faint tick">T{{ e.tick }}</span><span class="sc-row-main">{{ e.text }}</span></li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No wars, battles, captures, raids or blockades naming your Sovereign in the recent public log.</li>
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
      .foes {
        display: grid;
        grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
        gap: var(--sp-3);
        margin: 0;
        padding: 0 14px 14px;
        list-style: none;
      }
      .foe {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
        padding: var(--sp-3);
        border: 1px solid var(--sc-border);
        border-radius: var(--rounded-xs);
      }
      .foe-name {
        font: 600 var(--fs-md) / 1.1 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
      }
      .str {
        min-width: 5ch;
        text-align: right;
        color: var(--sc-text-dim);
      }
      .tick {
        min-width: 5ch;
      }
    `,
  ],
})
export class EmpireWarsComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly events = inject(EventsStore);

  protected readonly view = this.store.view;

  protected readonly enemies = computed(() => {
    const v = this.view();
    this.factions.factions();
    return (v?.atWarWith ?? []).map((id) => {
      const f = this.factions.getById(id);
      const rep = v?.reputations.find((r) => r.factionId === id)?.reputation;
      return {
        id,
        name: f?.name ?? id,
        colour: f?.colour ?? '#8b8b95',
        out: f?.eliminated ?? false,
        rank: f?.rank !== undefined ? `#${f.rank}` : '—',
        score: f?.score !== undefined ? compact(f.score) : '—',
        systems: f?.systemCount ?? '—',
        rep: rep === undefined ? '—' : reputation(rep),
        seen: v?.neighbours.filter((n) => n.owner === id).length ?? 0,
      };
    });
  });

  protected readonly frontier = computed(() => {
    const v = this.view();
    const foes = new Set(v?.atWarWith ?? []);
    this.factions.factions();
    return (v?.neighbours ?? [])
      .map((n) => {
        const f = n.owner ? this.factions.getById(n.owner) : undefined;
        return {
          id: n.systemId,
          name: systemName(n.systemId),
          owner: n.owner ? (f?.name ?? n.owner) : 'Unclaimed',
          colour: f?.colour ?? '#8b8b95',
          hostile: n.owner !== null && foes.has(n.owner),
          strength: compact(n.roughStrength),
          seen: n.lastSeenTick,
        };
      })
      .sort((a, b) => Number(b.hostile) - Number(a.hostile));
  });

  protected readonly pressured = computed(() => {
    this.overlay.asOfTick();
    return (this.view()?.ownSystems ?? [])
      .map((s) => {
        const o = this.overlay.getSystem(s.id);
        return { id: s.id, name: systemName(s.id), battle: o?.battle ?? false, blockaded: o?.blockaded ?? false };
      })
      .filter((s) => s.battle || s.blockaded);
  });

  /** Enemy routes a parked own fleet could raid or blockade right now. */
  protected readonly targets = computed(() => {
    this.factions.factions();
    return (this.view()?.sightedRoutes ?? []).map((r) => {
      const f = this.factions.getById(r.owner);
      return {
        id: r.id,
        owner: f?.name ?? r.owner,
        colour: f?.colour ?? '#8b8b95',
        at: systemName(r.at),
        fleet: fleetName(r.viaFleet),
        blockaded: r.status === 'BLOCKADED',
        suspended: r.status === 'SUSPENDED',
        escorted: r.escorted,
      };
    });
  });

  protected readonly fights = computed(() => {
    const me = this.view()?.self.id;
    this.factions.factions();
    const nameOf = (id: string): string => this.factions.getById(id)?.name ?? id;
    return this.events
      .newest(200)
      .filter((e) => {
        const c = eventCategory(e);
        return (
          me !== undefined &&
          e.parties.includes(me) &&
          (c === 'war' ||
            c === 'battle' ||
            c === 'elim' ||
            e.type === 'SystemCaptured' ||
            e.type === 'RouteRaided' ||
            e.type === 'RouteBlockaded')
        );
      })
      .slice(0, 10)
      .map((e) => ({ key: eventKey(e), tick: e.tick, text: eventSentence(e, nameOf) }));
  });
}
