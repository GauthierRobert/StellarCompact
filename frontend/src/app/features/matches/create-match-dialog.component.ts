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
  type CreatedGame,
  type GameSummary,
  type JoinPolicy,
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

const JOIN_POLICIES: readonly { value: JoinPolicy; label: string; hint: string }[] = [
  {
    value: 'invite',
    label: 'Invite only',
    hint: 'Only you, and people you give the join code to, can claim a seat.',
  },
  { value: 'open', label: 'Open', hint: 'Anyone signed in can claim a free seat before the match starts.' },
];

/**
 * "Create match" dialog (native <dialog>, modal, focus-trapped by the browser).
 * Emits the created match; the lobby decides where to navigate. An invite-only
 * match first shows its join code — the creator's one prompt to pass it on
 * (it stays readable on the match's Sovereign page, for the creator only).
 */
@Component({
  selector: 'app-create-match-dialog',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <dialog #dlg class="sc-dialog" aria-labelledby="cm-title" (close)="onClosed()">
      @if (invite(); as made) {
        <div class="form">
          <div class="sc-dialog-head">
            <h2 id="cm-title" class="sc-h3">Match created</h2>
            <button type="button" class="sc-btn sc-btn--quiet sc-btn--icon sc-btn--sm" aria-label="Close" (click)="close()">✕</button>
          </div>
          <div class="sc-dialog-body sc-scroll">
            <div class="sc-field">
              <span class="sc-label" id="cm-code-label">Join code</span>
              <div class="code-row">
                <output class="code sc-num" aria-labelledby="cm-code-label">{{ made.joinCode }}</output>
                <button type="button" class="sc-btn sc-btn--sm" (click)="copyCode(made.joinCode ?? '')">
                  {{ copied() ? 'Copied' : 'Copy' }}
                </button>
              </div>
              <span class="sc-hint">
                This match is invite only. Give the code to the people who should brief a Sovereign in it —
                they enter it when they claim a seat. You do not need it yourself, and you can read it again
                on the match's Sovereign page.
              </span>
            </div>
            <div class="sc-notice" role="status">
              <span>Seats can only be claimed before the match first starts, and briefs lock at that moment.</span>
            </div>
            @if (error(); as e) {
              <div class="sc-notice sc-notice--error" role="alert"><span>{{ e }}</span></div>
            }
          </div>
          <div class="sc-dialog-foot">
            <button type="button" class="sc-btn sc-btn--primary" (click)="close()">Open match</button>
          </div>
        </div>
      } @else {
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
            <span class="sc-label" id="cm-join">Who can claim a seat</span>
            <div class="sc-seg" role="radiogroup" aria-labelledby="cm-join">
              @for (p of joinPolicies; track p.value) {
                <button type="button" class="sc-btn" role="radio" [attr.aria-checked]="joinPolicy() === p.value"
                  [class.sc-btn--active]="joinPolicy() === p.value" (click)="joinPolicy.set(p.value)">{{ p.label }}</button>
              }
            </div>
            <span class="sc-hint">{{ joinHint() }} Only you can start, pause and resume the match.</span>
          </div>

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
          @if (startNow()) {
            <span class="sc-hint">Nobody can claim a seat once the match has started — untick this to brief Sovereigns first.</span>
          }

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
      }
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
      .code-row {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: var(--sp-3);
      }
      .code {
        font: 600 var(--fs-xl) / 1.2 var(--din-display);
        letter-spacing: 3px;
        overflow-wrap: anywhere;
        user-select: all;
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
  /** Seat policy; `invite` mirrors the server default. */
  readonly joinPolicy = signal<JoinPolicy>('invite');
  /** The invite-only match just created, while its join code is on screen. */
  readonly invite = signal<CreatedGame | null>(null);
  readonly copied = signal(false);
  readonly busy = signal(false);
  readonly error = signal<string | null>(null);
  readonly llm = signal<LlmStatus | null>(null);

  readonly seedErr = computed(() => seedError(this.seed()));
  readonly llmSeats = computed(() => this.seats().filter((s) => s === 'LLM').length);

  protected readonly fmtInterval = interval;
  protected readonly joinPolicies = JOIN_POLICIES;
  protected readonly joinHint = computed(
    () => JOIN_POLICIES.find((p) => p.value === this.joinPolicy())?.hint ?? '',
  );

  open(): void {
    this.error.set(null);
    this.invite.set(null);
    this.copied.set(false);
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

  /** Closing the join-code step (button, ✕ or Escape) hands the match to the lobby. */
  protected onClosed(): void {
    this.busy.set(false);
    const made = this.invite();
    if (made) {
      this.invite.set(null);
      this.created.emit(summaryOf(made));
    }
  }

  protected async copyCode(code: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(code);
      this.copied.set(true);
    } catch {
      // Clipboard unavailable (permissions, insecure context): the code stays selectable.
      this.copied.set(false);
    }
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
      joinPolicy: this.joinPolicy(),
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
      const made = await this.rest.createGame(this.request());
      let game: GameSummary = summaryOf(made);
      if (this.startNow()) {
        try {
          game = await this.rest.startGame(game.gameId);
        } catch (err) {
          // Created but not started (e.g. 429 too many running): still a success.
          this.error.set(`Match created, but it could not be started: ${problemMessage(err)}`);
        }
      }
      if (made.joinCode) {
        // Show the code first; the match is handed over when this step closes.
        this.invite.set({ ...game, joinCode: made.joinCode });
        return;
      }
      this.created.emit(game);
      if (!this.error()) this.close();
    } catch (err) {
      this.error.set(createError(err));
    } finally {
      this.busy.set(false);
    }
  }
}

/** The public summary of a created match (the join code never leaves the dialog). */
function summaryOf(made: CreatedGame): GameSummary {
  const summary: Record<string, unknown> = { ...made };
  delete summary['joinCode'];
  return summary as unknown as GameSummary;
}

/** Why a create was refused, in the user's terms. */
export function createError(err: unknown): string {
  switch ((err as { status?: number } | null)?.status) {
    case 401:
      return 'Sign in to create a match.';
    case 429:
      return `You have reached a limit: ${problemMessage(err, 'too many matches or requests.')} Finish or wait for one of your matches, then try again.`;
    default:
      return problemMessage(err);
  }
}
