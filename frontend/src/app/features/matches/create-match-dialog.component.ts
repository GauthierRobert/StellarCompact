import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  inject,
  output,
  signal,
  viewChild,
} from '@angular/core';
import {
  MatchRestClientService,
  problemMessage,
  type CreateGameRequest,
  type GameSummary,
  type LlmStatus,
} from '../../services/match-rest-client.service';
import { interval } from '../../util/format';

export type SeatType = 'SCRIPTED' | 'AGGRESSIVE' | 'LLM';
const SEAT_TYPES: readonly { value: SeatType; label: string }[] = [
  { value: 'SCRIPTED', label: 'Scripted bot' },
  { value: 'AGGRESSIVE', label: 'Aggressive bot' },
  { value: 'LLM', label: 'LLM Sovereign' },
];
/** Server contract: factionCount is clamped to [2,8]; seed must survive JSON. */
export const MIN_FACTIONS = 2;
export const MAX_FACTIONS = 8;
const MAX_SEED = Number.MAX_SAFE_INTEGER;

/** Validate the optional seed field. Returns an error sentence or null. */
export function seedError(raw: string): string | null {
  const v = raw.trim();
  if (v === '') return null;
  if (!/^-?\d+$/.test(v)) return 'Seed must be a whole number.';
  if (Math.abs(Number(v)) > MAX_SEED) return 'Seed must be within ±9,007,199,254,740,991.';
  return null;
}

/**
 * "Create match" dialog (native <dialog>, modal, focus-trapped by the browser).
 * Emits the created match; the lobby decides where to navigate.
 */
@Component({
  selector: 'app-create-match-dialog',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <dialog #dlg class="sc-dialog" aria-labelledby="cm-title" (close)="onClosed()">
      <form (submit)="submit($event)" novalidate class="form">
        <div class="sc-dialog-head">
          <h2 id="cm-title" class="sc-h3">Create match</h2>
          <button type="button" class="sc-btn sc-btn--quiet sc-btn--icon sc-btn--sm" aria-label="Close" (click)="close()">✕</button>
        </div>
        <div class="sc-dialog-body sc-scroll">
          <div class="sc-field">
            <span class="sc-label" id="cm-count">Sovereigns</span>
            <div class="sc-seg" role="radiogroup" aria-labelledby="cm-count">
              @for (n of counts; track n) {
                <button type="button" class="sc-btn" role="radio" [attr.aria-checked]="seats().length === n"
                  [class.sc-btn--active]="seats().length === n" (click)="setCount(n)">{{ n }}</button>
              }
            </div>
          </div>

          <fieldset class="seats">
            <legend class="sc-label">Who plays each seat</legend>
            @for (s of seats(); track $index; let i = $index) {
              <label class="seat">
                <span class="seat-name sc-num">Seat {{ i + 1 }}</span>
                <select class="sc-select" [value]="s" (change)="setSeat(i, $any($event.target).value)"
                  [attr.aria-label]="'Seat ' + (i + 1) + ' type'">
                  @for (t of seatTypes; track t.value) {
                    <option [value]="t.value">{{ t.label }}</option>
                  }
                </select>
              </label>
            }
          </fieldset>

          @if (llmSeats() > 0) {
            @if (llm(); as l) {
              <div class="sc-notice" [class.sc-notice--warn]="!l.reachable" [class.sc-notice--good]="l.reachable" role="status">
                <span>
                  <strong>LLM provider {{ l.provider }}: {{ l.reachable ? 'reachable' : 'not reachable' }}.</strong>
                  @if (l.reachable) {
                    LLM seats will play at the {{ l.defaultTier }} tier unless their owner picks another.
                  } @else {
                    The match can still be created — an LLM seat simply Holds each tick until the provider answers.
                  }
                </span>
              </div>
            } @else {
              <div class="sc-notice" role="status"><span>Checking the LLM provider…</span></div>
            }
          }

          <div class="sc-field">
            <span class="sc-label" id="cm-tick">Tick interval</span>
            <div class="sc-seg" role="radiogroup" aria-labelledby="cm-tick">
              @for (ms of intervals; track ms) {
                <button type="button" class="sc-btn" role="radio" [attr.aria-checked]="tickMs() === ms"
                  [class.sc-btn--active]="tickMs() === ms" (click)="tickMs.set(ms)">{{ fmtInterval(ms) }}</button>
              }
            </div>
            <span class="sc-hint">Wall-clock pace only — it never changes how a tick resolves.</span>
          </div>

          <div class="two">
            <label class="sc-field">
              <span class="sc-label">Balance profile</span>
              <select class="sc-select" [value]="profile()" (change)="profile.set($any($event.target).value)">
                @for (p of profiles; track p) {
                  <option [value]="p">{{ p }}</option>
                }
              </select>
            </label>
            <label class="sc-field">
              <span class="sc-label">Galaxy size</span>
              <select class="sc-select" [value]="size()" (change)="size.set($any($event.target).value)">
                <option value="">Profile default</option>
                <option value="SMALL">Small</option>
                <option value="MEDIUM">Medium</option>
                <option value="LARGE">Large</option>
              </select>
            </label>
          </div>

          <label class="sc-field">
            <span class="sc-label">Seed <span class="sc-faint">(optional)</span></span>
            <input class="sc-input sc-num" inputmode="numeric" autocomplete="off" placeholder="Random"
              [value]="seed()" (input)="seed.set($any($event.target).value)"
              [attr.aria-invalid]="seedErr() ? 'true' : null" aria-describedby="cm-seed-help" />
            @if (seedErr(); as e) {
              <span id="cm-seed-help" class="sc-error" role="alert">{{ e }}</span>
            } @else {
              <span id="cm-seed-help" class="sc-hint">Same seed + same Sovereign decisions ⇒ the same match.</span>
            }
          </label>

          <label class="check">
            <input type="checkbox" [checked]="startNow()" (change)="startNow.set($any($event.target).checked)" />
            <span>Start ticking immediately</span>
          </label>

          @if (error(); as e) {
            <div class="sc-notice sc-notice--error" role="alert"><span>{{ e }}</span></div>
          }
        </div>
        <div class="sc-dialog-foot">
          <button type="button" class="sc-btn" (click)="close()">Cancel</button>
          <button type="submit" class="sc-btn sc-btn--primary" [disabled]="busy() || !!seedErr()">
            {{ busy() ? 'Creating…' : 'Create match' }}
          </button>
        </div>
      </form>
    </dialog>
  `,
  styles: [
    `
      .form {
        display: flex;
        flex-direction: column;
        min-height: 0;
        flex: 1;
      }
      .seats {
        border: 0;
        padding: 0;
        margin: 0;
        display: grid;
        grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
        gap: var(--sp-2);
      }
      .seats legend {
        padding: 0 0 6px;
      }
      .seat {
        display: flex;
        align-items: center;
        gap: var(--sp-3);
      }
      .seat-name {
        width: 52px;
        flex-shrink: 0;
        font-size: var(--fs-sm);
        color: var(--sc-text-dim);
      }
      .two {
        display: grid;
        grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
        gap: var(--sp-4);
      }
      .check {
        display: flex;
        align-items: center;
        gap: 10px;
        min-height: 44px;
        font-size: var(--fs-sm);
        cursor: pointer;
      }
      .check input {
        width: 20px;
        height: 20px;
        accent-color: #fff;
      }
    `,
  ],
})
export class CreateMatchDialogComponent {
  private readonly rest = inject(MatchRestClientService);
  private readonly dlg = viewChild.required<ElementRef<HTMLDialogElement>>('dlg');

  /** Emitted with the created (and, if requested, started) match. */
  readonly created = output<GameSummary>();

  protected readonly counts = [2, 3, 4, 5, 6, 7, 8];
  protected readonly seatTypes = SEAT_TYPES;
  protected readonly intervals = [1000, 2000, 5000, 10000, 30000];
  /** Balance profiles shipped with the engine (the server 404s an unknown one). */
  protected readonly profiles = ['small-default', 'large-persistent'];

  readonly seats = signal<SeatType[]>(['SCRIPTED', 'AGGRESSIVE', 'SCRIPTED', 'AGGRESSIVE']);
  readonly tickMs = signal(2000);
  readonly profile = signal('small-default');
  readonly size = signal('');
  readonly seed = signal('');
  readonly startNow = signal(true);
  readonly busy = signal(false);
  readonly error = signal<string | null>(null);
  readonly llm = signal<LlmStatus | null>(null);

  readonly seedErr = computed(() => seedError(this.seed()));
  readonly llmSeats = computed(() => this.seats().filter((s) => s === 'LLM').length);

  protected readonly fmtInterval = interval;

  open(): void {
    this.error.set(null);
    const el = this.dlg().nativeElement;
    if (typeof el.showModal === 'function') {
      if (!el.open) el.showModal();
    } else {
      el.setAttribute('open', '');
    }
    void this.rest
      .fetchLlmStatus()
      .then((s) => this.llm.set(s))
      .catch(() => this.llm.set({ provider: 'unknown', reachable: false, defaultTier: '—' }));
  }

  close(): void {
    const el = this.dlg().nativeElement;
    if (typeof el.close === 'function') el.close();
    else el.removeAttribute('open');
  }

  protected onClosed(): void {
    this.busy.set(false);
  }

  setCount(n: number): void {
    const count = Math.min(MAX_FACTIONS, Math.max(MIN_FACTIONS, n));
    this.seats.update((cur) => {
      const next = cur.slice(0, count);
      while (next.length < count) next.push(next.length % 2 === 0 ? 'SCRIPTED' : 'AGGRESSIVE');
      return next;
    });
  }

  setSeat(index: number, value: string): void {
    if (!SEAT_TYPES.some((t) => t.value === value)) return;
    this.seats.update((cur) => cur.map((s, i) => (i === index ? (value as SeatType) : s)));
  }

  /** The request body for the current form state. */
  request(): CreateGameRequest {
    const seed = this.seed().trim();
    return {
      factionCount: this.seats().length,
      seats: this.seats(),
      tickIntervalMs: this.tickMs(),
      balanceProfile: this.profile(),
      ...(this.size() ? { size: this.size() } : {}),
      ...(seed !== '' ? { seed: Number(seed) } : {}),
    };
  }

  async submit(e: Event): Promise<void> {
    e.preventDefault();
    if (this.busy() || this.seedErr()) return;
    this.busy.set(true);
    this.error.set(null);
    try {
      let game = await this.rest.createGame(this.request());
      if (this.startNow()) {
        try {
          game = await this.rest.startGame(game.gameId);
        } catch (err) {
          // Created but not started (e.g. 429 too many running): still a success.
          this.error.set(`Match created, but it could not be started: ${problemMessage(err)}`);
        }
      }
      this.created.emit(game);
      if (!this.error()) this.close();
    } catch (err) {
      this.error.set(
        (err as { status?: number })?.status === 401
          ? 'Sign in to create a match.'
          : problemMessage(err),
      );
    } finally {
      this.busy.set(false);
    }
  }
}
