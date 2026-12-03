import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { FactionStore } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { humanize, reputation } from '../../util/format';
import { systemName } from '../../util/system-names';

/**
 * `/empire/trade` — diplomacy & trade: treaties, pending offers, the public
 * reputation ledger, the owner's trade routes (public overlay) and the inbox.
 */
@Component({
  selector: 'app-empire-diplomacy',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (view(); as v) {
      <div class="sc-grid sc-grid--2">
        <section class="sc-panel sc-panel--solid" aria-labelledby="dp-tr">
          <h2 class="sc-head" id="dp-tr">Treaties<span class="sc-head-rule"></span><span class="sc-num">{{ treaties().length }}</span></h2>
          <ul class="sc-list">
            @for (t of treaties(); track t.id) {
              <li class="sc-row" [title]="t.id">
                <span class="sc-swatch" [style.background]="t.colour"></span>
                <span class="sc-row-main"><span class="sc-truncate">{{ t.with }}</span><span class="sc-row-sub">{{ t.type }}</span></span>
                <span class="sc-chip" [class.sc-chip--good]="t.active" [class.sc-chip--info]="t.proposed">{{ t.status }}</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No treaties signed or proposed.</li>
            }
          </ul>
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="dp-of">
          <h2 class="sc-head" id="dp-of">Offers addressed to you<span class="sc-head-rule"></span><span class="sc-num">{{ offers().length }}</span></h2>
          <ul class="sc-list">
            @for (o of offers(); track o.id) {
              <li class="sc-row" [title]="o.id">
                <span class="sc-swatch" [style.background]="o.colour"></span>
                <span class="sc-row-main"><span class="sc-truncate">From {{ o.from }}</span>
                  <span class="sc-row-sub">{{ o.expires }}</span></span>
                <span class="sc-chip sc-chip--info">Pending</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No pending offers. Your Sovereign answers offers itself — you only watch.</li>
            }
          </ul>
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="dp-rep">
          <h2 class="sc-head" id="dp-rep">Reputation ledger<span class="sc-head-rule"></span></h2>
          <ul class="sc-list">
            @for (r of reps(); track r.id) {
              <li class="sc-row">
                <span class="sc-swatch" [style.background]="r.colour"></span>
                <span class="sc-row-main sc-truncate">{{ r.name }} @if (r.me) { <span class="sc-faint">(you)</span> }</span>
                <span class="sc-num" [class.sc-good]="r.value > 0" [class.sc-bad]="r.value < 0">{{ r.text }}</span>
              </li>
            }
          </ul>
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="dp-rt">
          <h2 class="sc-head" id="dp-rt">Trade routes<span class="sc-head-rule"></span><span class="sc-num">{{ routes().length }}</span></h2>
          <ul class="sc-list">
            @for (r of routes(); track r.id) {
              <li class="sc-row">
                <span class="sc-row-main sc-truncate">{{ r.from }} ⇄ {{ r.to }}</span>
                @if (r.contested) { <span class="sc-chip sc-chip--bad">Contested</span> }
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No active trade routes touch your systems.</li>
            }
          </ul>
        </section>
      </div>

      <section class="sc-panel sc-panel--solid" aria-labelledby="dp-in">
        <h2 class="sc-head" id="dp-in">Inbox<span class="sc-head-rule"></span><span class="sc-num">{{ inbox().length }}</span></h2>
        <ul class="sc-list">
          @for (m of inbox(); track $index) {
            <li class="sc-row msg">
              <span class="sc-row-sub">Tick {{ m.tick }} · from {{ m.from }}</span>
              <span class="text">{{ m.text }}</span>
            </li>
          } @empty {
            <li class="sc-empty sc-empty--compact">No messages received since you opened this match. Messages are delivered once, on the tick after they are sent.</li>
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
      .msg {
        flex-direction: column;
        align-items: flex-start;
        gap: 4px;
      }
      .text {
        overflow-wrap: anywhere;
      }
    `,
  ],
})
export class EmpireDiplomacyComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);

  protected readonly view = this.store.view;

  private who(id: string): { name: string; colour: string } {
    const f = this.factions.getById(id);
    return { name: f?.name ?? id, colour: f?.colour ?? '#8b8b95' };
  }

  protected readonly treaties = computed(() => {
    const v = this.view();
    this.factions.factions();
    return (v?.treaties ?? []).map((t) => {
      const other = this.who(t.parties.find((p) => p !== v?.self.id) ?? t.parties[0] ?? '');
      return {
        id: t.id,
        with: other.name,
        colour: other.colour,
        type: humanize(t.type),
        status: humanize(t.status),
        active: t.status === 'ACTIVE',
        proposed: t.status === 'PROPOSED',
      };
    });
  });
  protected readonly offers = computed(() => {
    const v = this.view();
    this.factions.factions();
    return (v?.pendingOffers ?? []).map((o) => {
      const from = this.who(o.from);
      const left = o.expiresTick === null ? null : o.expiresTick - (v?.tick ?? 0);
      return {
        id: o.id,
        from: from.name,
        colour: from.colour,
        expires: left === null ? 'No expiry' : left > 0 ? `Expires in ${left} ${left === 1 ? 'tick' : 'ticks'}` : 'Expiring now',
      };
    });
  });
  protected readonly reps = computed(() => {
    const v = this.view();
    this.factions.factions();
    return (v?.reputations ?? []).map((r) => ({
      id: r.factionId,
      ...this.who(r.factionId),
      me: r.factionId === v?.self.id,
      value: r.reputation,
      text: reputation(r.reputation),
    }));
  });
  protected readonly routes = computed(() => {
    const own = new Set((this.view()?.ownSystems ?? []).map((s) => s.id));
    return this.overlay
      .activeRoutes()
      .filter((r) => own.has(r.fromSystemId) || own.has(r.toSystemId))
      .map((r) => ({
        id: r.routeId,
        from: systemName(r.fromSystemId),
        to: systemName(r.toSystemId),
        contested: r.kind === 'contested',
      }));
  });
  protected readonly inbox = computed(() => {
    this.factions.factions();
    return this.store.inboxHistory().map((m) => ({ ...m, from: this.who(m.from).name }));
  });
}
