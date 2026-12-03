import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { CameraStore } from '../../stores/camera.store';
import {
  eventCategory,
  eventSentence,
  eventTypeLabel,
  type EventCategory,
} from '../../stores/event-format';
import { EventsStore, eventKey, type PublicEvent } from '../../stores/events.store';
import { FactionStore } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { SelectionStore } from '../../stores/selection.store';
import { VictoryStore } from '../../stores/victory.store';
import { systemName } from '../../util/system-names';

/** Rows kept in the expanded log (the store itself is bounded at 500). */
export const EVENT_LOG_MAX = 200;
/** Chips shown in the one-line ticker. */
export const EVENT_TICKER_MAX = 12;
/** Minimum gap between screen-reader announcements. */
export const ANNOUNCE_THROTTLE_MS = 6000;

type LogFilter = 'all' | 'conflict' | 'diplomacy' | 'territory';

interface Row {
  readonly key: string;
  readonly e: PublicEvent;
  readonly cat: EventCategory;
  readonly label: string;
  readonly text: string;
}

/**
 * Bottom event bar: a one-line ticker of the newest public events plus an
 * expandable, filterable log. Rows are keyed by event identity, so a tick that
 * appends one event renders one row — never the whole list.
 *
 * Accessibility: the visual feed is NOT a live region (it would be far too
 * chatty); a separate visually-hidden polite region announces at most one
 * summary every {@link ANNOUNCE_THROTTLE_MS}.
 */
@Component({
  selector: 'app-event-bar',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <section class="wrap" aria-label="Public events">
      @if (open() || phone()) {
        <div class="log sc-panel sc-panel--solid" id="event-log">
          <div class="log-head">
            <h2 class="sc-eyebrow">Event log</h2>
            <div class="sc-seg" role="radiogroup" aria-label="Filter events">
              @for (f of filters; track f.id) {
                <button type="button" class="sc-btn sc-btn--sm" role="radio" [attr.aria-checked]="filter() === f.id"
                  [class.sc-btn--active]="filter() === f.id" (click)="filter.set(f.id)">{{ f.label }}</button>
              }
            </div>
          </div>
          <ol class="rows sc-scroll">
            @for (r of logRows(); track r.key) {
              <li class="row">
                <span class="tick sc-num">T{{ r.e.tick }}</span>
                <span class="cat" [class]="'cat cat--' + r.cat">{{ r.label }}</span>
                @if (r.e.systemId) {
                  <button type="button" class="link" (click)="focus(r.e)" [title]="'Show ' + sysName(r.e.systemId) + ' on the map'">{{ r.text }}</button>
                } @else {
                  <span class="text">{{ r.text }}</span>
                }
              </li>
            } @empty {
              <li class="sc-empty sc-empty--compact">
                {{ total() === 0 ? 'No public events yet. They appear here as Sovereigns act.' : 'No events match this filter.' }}
              </li>
            }
          </ol>
        </div>
      }
      <div class="bar">
        <button type="button" class="sc-btn sc-btn--sm toggle" [attr.aria-expanded]="open()" aria-controls="event-log"
          (click)="open.set(!open())">
          Events <span class="sc-num count">{{ total() }}</span>
          <span aria-hidden="true">{{ open() ? '▾' : '▴' }}</span>
        </button>
        <ul class="ticker" aria-hidden="true">
          @for (r of tickerRows(); track r.key) {
            <li class="chip" [title]="'Tick ' + r.e.tick + ' — ' + r.text">
              <span class="dot" [class]="'dot cat--' + r.cat"></span>
              <span class="chip-text">{{ r.text }}</span>
              <span class="chip-tick sc-num">T{{ r.e.tick }}</span>
            </li>
          } @empty {
            <li class="chip chip--empty">Waiting for the first public event…</li>
          }
        </ul>
      </div>
      <p class="sc-sr-only" aria-live="polite" aria-atomic="true">{{ announcement() }}</p>
    </section>
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .wrap {
        position: relative;
      }
      .bar {
        display: flex;
        align-items: center;
        gap: var(--sp-3);
        height: 44px;
        padding: 0 8px;
        background: rgba(0, 0, 0, 0.9);
        border-top: 1px solid var(--sc-border);
      }
      .toggle {
        flex-shrink: 0;
      }
      .count {
        min-width: 3ch;
        text-align: right;
        color: var(--sc-text-dim);
      }
      .ticker {
        display: flex;
        gap: 8px;
        margin: 0;
        padding: 0;
        list-style: none;
        overflow: hidden;
        min-width: 0;
        mask-image: linear-gradient(90deg, #000 92%, transparent);
      }
      .chip {
        display: flex;
        align-items: center;
        gap: 8px;
        height: 28px;
        padding: 0 12px;
        border: 1px solid var(--sc-border);
        border-radius: var(--rounded-pill);
        font-size: var(--fs-label);
        white-space: nowrap;
        flex-shrink: 0;
      }
      .chip--empty {
        border-color: transparent;
        color: var(--sc-text-faint);
      }
      .chip-tick {
        color: var(--sc-text-faint);
        font-size: var(--fs-micro);
      }
      .dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        background: currentColor;
      }
      .cat--war,
      .cat--battle,
      .cat--elim {
        color: var(--sc-bad);
      }
      .cat--treaty {
        color: var(--sc-good);
      }
      .cat--capture {
        color: var(--sc-info);
      }
      .cat--route,
      .cat--victory {
        color: var(--sc-warn);
      }
      .cat--default {
        color: var(--sc-text-dim);
      }
      .log {
        position: absolute;
        left: 8px;
        bottom: calc(100% + 8px);
        width: min(560px, calc(100vw - 16px));
        max-height: min(52vh, 480px);
        display: flex;
        flex-direction: column;
      }
      .log-head {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: var(--sp-2);
        padding: 10px 12px;
        border-bottom: 1px solid var(--sc-border);
      }
      .rows {
        margin: 0;
        padding: 0;
        list-style: none;
        overflow-y: auto;
        overscroll-behavior: contain;
      }
      .row {
        display: grid;
        grid-template-columns: 5ch 9ch 1fr;
        align-items: baseline;
        gap: 10px;
        padding: 8px 12px;
        border-top: 1px solid rgba(255, 255, 255, 0.08);
        font-size: var(--fs-sm);
      }
      .row:first-child {
        border-top: 0;
      }
      .tick {
        color: var(--sc-text-faint);
        font-size: var(--fs-label);
      }
      .cat {
        font: 600 var(--fs-micro) / 1.2 var(--din-body);
        letter-spacing: 1px;
      }
      .link {
        all: unset;
        cursor: pointer;
        color: #fff;
        text-decoration: underline;
        text-decoration-color: var(--sc-border-bright);
        text-underline-offset: 3px;
      }
      .link:focus-visible {
        outline: var(--focus-ring);
        outline-offset: 2px;
      }
      @media (max-width: 767px) {
        .bar {
          display: none;
        }
        .log {
          position: static;
          width: 100%;
          height: 100%;
          max-height: none;
          border: 0;
          border-radius: 0;
        }
        .wrap {
          height: 100%;
        }
        :host {
          height: 100%;
        }
        .row {
          padding: 12px;
        }
      }
    `,
  ],
})
export class EventBarComponent implements OnDestroy {
  private readonly eventsStore = inject(EventsStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly camera = inject(CameraStore);
  private readonly selection = inject(SelectionStore);
  private readonly victory = inject(VictoryStore);

  /**
   * Optional explicit event list, NEWEST FIRST (replay passes the log up to the
   * cursor). When null the live EventsStore window is shown.
   */
  readonly source = input<readonly PublicEvent[] | null>(null);

  protected readonly filters: readonly { id: LogFilter; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'conflict', label: 'Conflict' },
    { id: 'diplomacy', label: 'Diplomacy' },
    { id: 'territory', label: 'Territory' },
  ];
  protected readonly open = signal(false);
  /** Phone layout: the log IS the Events sheet, so it is always rendered. */
  protected readonly phone = signal(isPhone());
  protected readonly filter = signal<LogFilter>('all');
  protected readonly announcement = signal('');

  private readonly newest = computed<readonly PublicEvent[]>(
    () => this.source() ?? this.eventsStore.newest(EVENT_LOG_MAX),
  );
  protected readonly total = computed(() => this.source()?.length ?? this.eventsStore.events().length);

  private readonly rows = computed<readonly Row[]>(() => {
    // Reading the roster makes names refresh when it loads; rows stay keyed.
    this.factions.factions();
    const nameOf = (id: string): string => this.factions.getById(id)?.name ?? id;
    // The hold a VictoryImminent announced, while it is still running (reactive:
    // the sentence sharpens when the public victory block arrives).
    const imminent = (leader: string, tick: number) => this.victory.holdStartedAt(leader, tick);
    return this.newest()
      .slice(0, EVENT_LOG_MAX)
      .map((e) => ({
        key: eventKey(e),
        e,
        cat: eventCategory(e),
        label: eventTypeLabel(e),
        text: eventSentence(e, nameOf, imminent),
      }));
  });
  protected readonly tickerRows = computed(() => this.rows().slice(0, EVENT_TICKER_MAX));
  protected readonly logRows = computed(() => {
    const f = this.filter();
    return f === 'all' ? this.rows() : this.rows().filter((r) => matches(f, r.cat));
  });

  protected readonly sysName = systemName;

  private lastAnnounced = 0;
  private lastKey = '';
  private pending: ReturnType<typeof setTimeout> | null = null;

  private readonly mq =
    typeof matchMedia === 'function' ? matchMedia('(max-width: 767px)') : null;
  private readonly onMq = (e: MediaQueryListEvent): void => this.phone.set(e.matches);

  constructor() {
    this.mq?.addEventListener?.('change', this.onMq);
    effect(() => {
      const top = this.rows()[0];
      if (!top || top.key === this.lastKey) return;
      this.lastKey = top.key;
      untracked(() => this.announce());
    });
  }

  ngOnDestroy(): void {
    if (this.pending !== null) clearTimeout(this.pending);
    this.mq?.removeEventListener?.('change', this.onMq);
  }

  /** Centre the map on the event's system and select it. */
  protected focus(e: PublicEvent): void {
    if (!e.systemId) return;
    const sys = this.overlay.getSystem(e.systemId);
    if (!sys || sys.x === undefined || sys.y === undefined) return;
    this.camera.jumpTo(sys.x, sys.y, Math.max(this.camera.state().tz, 5));
    this.selection.selectSystem({
      systemId: sys.systemId,
      name: systemName(sys.systemId),
      ownerFactionId: sys.ownerFactionId,
      starClass: '',
      planets: [],
      blockaded: sys.blockaded,
      battle: sys.battle,
    });
  }

  /** Throttled polite announcement of the newest event. */
  private announce(): void {
    const now = Date.now();
    const wait = this.lastAnnounced + ANNOUNCE_THROTTLE_MS - now;
    if (this.pending !== null) return; // one is already scheduled; it reads the latest
    const say = (): void => {
      this.pending = null;
      this.lastAnnounced = Date.now();
      const top = this.rows()[0];
      if (top) this.announcement.set(`Tick ${top.e.tick}: ${top.text}`);
    };
    if (wait <= 0) say();
    else this.pending = setTimeout(say, wait);
  }
}

function matches(f: LogFilter, cat: EventCategory): boolean {
  switch (f) {
    case 'conflict':
      return cat === 'war' || cat === 'battle' || cat === 'elim';
    case 'diplomacy':
      return cat === 'treaty' || cat === 'route';
    case 'territory':
      return cat === 'capture' || cat === 'victory';
    default:
      return true;
  }
}

function isPhone(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(max-width: 767px)').matches;
}
