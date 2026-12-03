import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { FactionStore } from '../../stores/faction.store';
import { OwnerViewStore } from '../../stores/owner-view.store';
import { bundleText, compact, humanize, inTicks, reputation } from '../../util/format';
import { systemName } from '../../util/system-names';

/**
 * `/empire/trade` — diplomacy & trade: treaties, open trade offers (both legs),
 * the owner's market orders and trade routes, the public reputation ledger and
 * the inbox. Everything is the owner's own WorldView.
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
          <h2 class="sc-head" id="dp-of">Trade offers<span class="sc-head-rule"></span><span class="sc-num">{{ offers().length }}</span></h2>
          <ul class="sc-list">
            @for (o of offers(); track o.id) {
              <li class="sc-row" [title]="o.id">
                <span class="sc-swatch" [style.background]="o.colour"></span>
                <span class="sc-row-main"><span class="sc-truncate">{{ o.incoming ? 'From' : 'To' }} {{ o.who }}</span>
                  @if (o.terms) { <span class="sc-row-sub terms">{{ o.terms }}</span> }
                  <span class="sc-row-sub">{{ o.expires }}</span></span>
                <span class="sc-chip" [class.sc-chip--info]="o.incoming">{{ o.incoming ? 'Received' : 'Sent' }}</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">No open trade offers. Your Sovereign makes and answers offers itself — you only watch.</li>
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
              <li class="sc-row" [title]="r.id">
                <span class="sc-row-main"><span class="sc-truncate">{{ r.from }} ⇄ {{ r.to }}</span>
                  <span class="sc-row-sub">Volume {{ r.volume }}</span></span>
                <span class="sc-chip" [class.sc-chip--good]="r.status === 'ACTIVE'" [class.sc-chip--bad]="r.status === 'BLOCKADED'"
                  [class.sc-chip--warn]="r.status === 'SUSPENDED'">{{ r.statusLabel }}</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">Your Sovereign runs no trade routes.</li>
            }
          </ul>
          @if (routeSlots(); as s) { <p class="foot">{{ s }}</p> }
        </section>

        <section class="sc-panel sc-panel--solid" aria-labelledby="dp-or">
          <h2 class="sc-head" id="dp-or">Market orders<span class="sc-head-rule"></span><span class="sc-num">{{ orders().length }}</span></h2>
          <ul class="sc-list">
            @for (o of orders(); track o.id) {
              <li class="sc-row" [title]="o.id">
                <span class="sc-row-main"><span class="sc-truncate">{{ o.what }}</span>
                  <span class="sc-row-sub">At {{ o.hub }} · {{ o.expires }}</span></span>
                <span class="sc-chip" [class.sc-chip--good]="o.sell" [class.sc-chip--info]="!o.sell">{{ o.sell ? 'Sell' : 'Buy' }}</span>
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">{{ ordersEmpty() }}</li>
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
      .terms {
        color: var(--sc-text-dim);
        overflow-wrap: anywhere;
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
export class EmpireDiplomacyComponent {
  private readonly store = inject(OwnerViewStore);
  private readonly factions = inject(FactionStore);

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
  private expiry(expiresTick: number | null): string {
    if (expiresTick === null) return 'No expiry';
    const left = expiresTick - (this.view()?.tick ?? 0);
    return left > 0 ? `Expires ${inTicks(left)}` : 'Expiring now';
  }

  /**
   * Open offers either way, with both legs. A server that predates
   * `tradeOffers` only lists the received ones (`pendingOffers`, no terms).
   */
  protected readonly offers = computed(() => {
    const v = this.view();
    this.factions.factions();
    if (!v) return [];
    if (v.tradeOffers.length > 0) {
      return v.tradeOffers.map((o) => {
        const incoming = o.to === v.self.id;
        const other = this.who(incoming ? o.from : o.to);
        // Always from the owner's side of the table.
        const [youGive, youGet] = incoming ? [o.receive, o.give] : [o.give, o.receive];
        return {
          id: o.id,
          incoming,
          who: other.name,
          colour: other.colour,
          terms: `You give ${bundleText(youGive)} · you get ${bundleText(youGet)}`,
          expires: this.expiry(o.expiresTick),
        };
      });
    }
    return v.pendingOffers.map((o) => {
      const from = this.who(o.from);
      return {
        id: o.id,
        incoming: true,
        who: from.name,
        colour: from.colour,
        terms: '',
        expires: this.expiry(o.expiresTick),
      };
    });
  });
  protected readonly orders = computed(() => {
    const v = this.view();
    const currency = v?.rules?.marketCurrency ? humanize(v.rules.marketCurrency) : '';
    return (v?.orders ?? []).map((o) => ({
      id: o.id,
      sell: o.side === 'SELL',
      what:
        `${compact(o.quantity)} ${humanize(o.resource)} at ${Math.round(o.price * 100) / 100}` +
        (currency ? ` ${currency} each` : ' each'),
      hub: systemName(o.hub),
      expires: this.expiry(o.expiresTick),
    }));
  });
  /** Why the book is empty: no hub in reach, or simply no orders. */
  protected readonly ordersEmpty = computed(() =>
    (this.view()?.tradeHubs.length ?? 0) > 0
      ? 'No orders resting on a market book.'
      : 'No market hub in reach — orders need your own hub or a trade partner\u2019s.',
  );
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
  protected readonly routes = computed(() =>
    (this.view()?.routes ?? []).map((r) => ({
      id: r.id,
      from: systemName(r.systemA),
      to: systemName(r.systemB),
      status: r.status,
      statusLabel: humanize(r.status),
      volume: Math.round(r.volume * 10) / 10,
    })),
  );
  protected readonly routeSlots = computed(() => {
    const r = this.view()?.rules;
    if (!r) return '';
    const free = r.routeSlotsFree;
    return free > 0 ? `${free} more ${free === 1 ? 'route' : 'routes'} can be opened` : 'Route limit reached';
  });
  protected readonly inbox = computed(() => {
    this.factions.factions();
    return this.store.inboxHistory().map((m) => ({ ...m, from: this.who(m.from).name }));
  });
}
