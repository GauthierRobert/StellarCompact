import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { map } from 'rxjs';
import {
  FactionConfigService,
  type CreateFactionRequest,
  type ModelTier,
} from '../../services/faction-config.service';
import {
  MatchRestClientService,
  problemMessage,
  type FactionRow,
  type GameSummary,
  type LlmStatus,
  type MatchAccess,
} from '../../services/match-rest-client.service';
import { MeRestClientService } from '../../services/me-rest-client.service';
import {
  MAX_NAME_CHARS,
  defaultSeatName,
  displayNameMessage,
  displayNameProblem,
  normalizeDisplayName,
  validateDisplayName,
  type NameContext,
} from '../../util/display-name';
import { shortId } from '../../util/format';
import { seatTypeLabel, statusChip } from '../../util/status';

/** Server caps (`stellar-agent` SovereignConfig) — keep in sync with rest-api.md. */
export const MAX_PERSONA_CHARS = 2000;
export const MAX_LIST_ENTRIES = 12;
export const MAX_ENTRY_CHARS = 280;

export interface PersonaPreset {
  readonly id: string;
  readonly label: string;
  readonly description: string;
}
/** The server's closed preset list; `id` is what `personaPreset` carries. */
export const PERSONA_PRESETS: readonly PersonaPreset[] = [
  { id: 'expansionist', label: 'Expansionist', description: 'Prioritises rapid territorial growth, colonises aggressively and contests frontier systems.' },
  { id: 'merchant', label: 'Merchant', description: 'Builds wealth through trade pacts and commercial routes, and avoids open conflict.' },
  { id: 'diplomat', label: 'Diplomat', description: 'Pursues alliances and reputation, and negotiates from a position of goodwill.' },
  { id: 'warlord', label: 'Warlord', description: 'Projects military force, takes what it needs and breaks treaties when convenient.' },
  { id: 'isolationist', label: 'Isolationist', description: 'Fortifies its own systems and engages diplomatically only when threatened.' },
];
const TIERS: readonly { value: ModelTier; label: string; desc: string }[] = [
  { value: 'SMALL', label: 'Small', desc: 'Fastest — answers well inside the tick deadline' },
  { value: 'MEDIUM', label: 'Medium', desc: 'Balanced reasoning and speed' },
  { value: 'LARGE', label: 'Large', desc: 'Deepest reasoning; may miss short tick deadlines' },
];

export interface Brief {
  readonly preset: string; // a PERSONA_PRESETS id, or 'custom'
  readonly customPersona: string;
  readonly goals: readonly string[];
  readonly constraints: readonly string[];
  readonly tier: ModelTier;
  /** The Sovereign's display name; empty = the default `Sovereign-N`. */
  readonly displayName: string;
}
export const EMPTY_BRIEF: Brief = {
  displayName: '',
  preset: 'expansionist',
  customPersona: '',
  goals: [''],
  constraints: [''],
  tier: 'SMALL',
};

export interface BriefErrors {
  displayName?: string;
  persona?: string;
  goals?: string;
  constraints?: string;
}

const clean = (list: readonly string[]): string[] => list.map((s) => s.trim()).filter((s) => s !== '');

/** Client-side mirror of the server caps (the server stays the authority). */
export function validateBrief(b: Brief, names: NameContext = {}): BriefErrors {
  const e: BriefErrors = {};
  const name = validateDisplayName(b.displayName, names);
  if (name) e.displayName = displayNameMessage(name);
  if (b.preset === 'custom') {
    const n = b.customPersona.trim().length;
    if (n === 0) e.persona = 'Describe the persona, or pick a preset.';
    else if (n > MAX_PERSONA_CHARS) e.persona = `Persona must be at most ${MAX_PERSONA_CHARS} characters.`;
  }
  const check = (list: readonly string[], what: string): string | undefined => {
    const c = clean(list);
    if (c.length > MAX_LIST_ENTRIES) return `At most ${MAX_LIST_ENTRIES} ${what}.`;
    if (c.some((s) => s.length > MAX_ENTRY_CHARS)) return `Each entry must be at most ${MAX_ENTRY_CHARS} characters.`;
    return undefined;
  };
  const g = check(b.goals, 'goals');
  if (g) e.goals = g;
  const c = check(b.constraints, 'hard constraints');
  if (c) e.constraints = c;
  return e;
}

/** Brief → `POST /api/games/{id}/factions` body. */
export function toRequest(b: Brief): CreateFactionRequest {
  return {
    ...(b.preset === 'custom' ? { customPersona: b.customPersona.trim() } : { personaPreset: b.preset }),
    goals: clean(b.goals),
    hardConstraints: clean(b.constraints),
    modelTier: b.tier,
    // Always explicit: an emptied field clears the name (`null`).
    displayName: normalizeDisplayName(b.displayName) || null,
  };
}

/** Server cap on a join code (rest-api.md); real codes are 16 characters. */
export const MAX_JOIN_CODE_CHARS = 64;

/**
 * Why a save was refused, in the user's terms. `claiming` = this was a
 * first-time seat claim (not a re-brief of a seat already owned).
 */
export function saveError(status: number | undefined, claiming: boolean, invite: boolean): string | null {
  switch (status) {
    case 409:
      return claiming
        ? 'This match has already started, so its seats can no longer be claimed.'
        : 'The match has started, so this brief is locked until the match concludes.';
    case 403:
      return invite
        ? 'That join code is not valid for this match. Check it with the match creator and try again.'
        : 'No seat is free in this match.';
    case 401:
      return 'Your session expired. Sign in again to save.';
    case 429:
      return 'Too many requests, or a seat limit was reached. Wait a moment and try again.';
    default:
      return null;
  }
}

/** Which seat the server will hand a new owner: a free LLM seat, else any free seat. */
export function predictSeat(roster: readonly FactionRow[]): FactionRow | null {
  const free = roster.filter((r) => !r.configured && r.status !== 'ELIMINATED');
  return free.find((r) => r.seatType === 'LLM') ?? free[0] ?? null;
}

/**
 * Sovereign configuration (`/config/:gameId`): brief the Sovereign of the seat
 * you own in a match, or claim a seat by saving a first brief. `/config`
 * without a match shows a picker (never a free-text game id).
 *
 * Saving is optimistic: the form flips to "saved" at once and rolls back with
 * the server's message if the write is refused. Seats are claimed, and briefs
 * edited, only BEFORE the match first starts: from then until it concludes the
 * server answers 409, and the screen says so up front (`GET …/access`). An
 * invite-only match asks everyone but its creator for the join code.
 */
@Component({
  selector: 'app-config',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <div class="sc-page">
      <nav class="sc-crumbs" aria-label="Breadcrumb">
        <a routerLink="/matches">Matches</a><span aria-hidden="true">/</span>
        @if (gameId()) {
          <a [routerLink]="['/spectate', gameId()]">Match {{ short(gameId()) }}</a><span aria-hidden="true">/</span>
        }
        <span aria-current="page">Sovereign</span>
      </nav>

      @if (!gameId()) {
        <header class="sc-page-head">
          <div>
            <h1 class="sc-h1">Brief a Sovereign</h1>
            <p class="sc-lead">Pick the match in which you want to own a seat.</p>
          </div>
        </header>
        @if (pickerError()) {
          <div class="sc-notice sc-notice--error" role="alert"><span>{{ pickerError() }}</span>
            <button type="button" class="sc-btn sc-btn--sm" (click)="loadPicker()">Retry</button></div>
        } @else if (openGames() === null) {
          <span class="sc-skel sc-skel--row"></span><span class="sc-skel sc-skel--row"></span>
        } @else {
          <ul class="sc-list picker">
            @for (g of openGames(); track g.gameId) {
              <li class="sc-panel sc-panel--solid pick">
                <span class="sc-chip" [class]="'sc-chip ' + chip(g.status).cls">{{ chip(g.status).label }}</span>
                <span class="sc-row-main">
                  <span class="pick-name">Match {{ short(g.gameId) }}</span>
                  <span class="sc-row-sub">Tick {{ g.tick }} · {{ g.factions.length }} Sovereigns · {{ g.balanceProfile }}</span>
                </span>
                <a class="sc-btn sc-btn--sm sc-btn--primary" [routerLink]="['/config', g.gameId]">
                  {{ ownedSeat(g.gameId) ? 'Edit brief' : 'Claim a seat' }}
                </a>
              </li>
            } @empty {
              <li class="sc-panel sc-panel--solid sc-empty">
                <span class="sc-empty-title">No open matches</span>
                <span>Create a match in the lobby, then come back to brief a Sovereign.</span>
                <a class="sc-btn sc-btn--primary" routerLink="/matches">Go to the lobby</a>
              </li>
            }
          </ul>
        }
      } @else {
        <header class="sc-page-head">
          <div>
            <span class="sc-eyebrow">{{ seatId() ? 'Your seat · ' + seatName() : 'Claim a seat' }}</span>
            <h1 class="sc-h1">Sovereign brief</h1>
            <p class="sc-lead">
              You do not play — your Sovereign does. Give it a character, goals to pursue and lines it
              must never cross; the engine referees everything it tries.
            </p>
          </div>
          <a class="sc-btn" [routerLink]="['/spectate', gameId()]">Watch match</a>
        </header>

        @if (loadError(); as e) {
          <div class="sc-notice sc-notice--error" role="alert"><span>{{ e }}</span>
            <a class="sc-btn sc-btn--sm" routerLink="/config">Pick another match</a></div>
        }
        @if (locked()) {
          <div class="sc-notice sc-notice--warn" role="status">
            <span><strong>Locked since the match started.</strong> A brief is fixed from the first start until the match
              concludes, so no one can re-steer a Sovereign mid-match — pausing does not unlock it.</span>
          </div>
        }
        @if (finished()) {
          <div class="sc-notice" role="status"><span>This match has concluded; its briefs are read-only.</span></div>
        }
        @if (closed()) {
          <div class="sc-notice sc-notice--warn" role="status">
            <span><strong>Seats are closed.</strong> This match has already started; a seat can only be claimed before the first start.</span>
            <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', gameId()]">Watch match</a>
          </div>
        }
        @if (noSeat()) {
          <div class="sc-notice sc-notice--warn" role="status"><span>Every seat in this match already has an owner.</span></div>
        }

        <div class="layout">
          <form class="form" (submit)="save($event)" novalidate>
            <fieldset class="sc-panel sc-panel--solid block" [disabled]="readOnly()">
              <legend class="sc-h3">Name</legend>
              <label class="sc-field">
                <span class="sc-label">Display name</span>
                <input class="sc-input name-input" type="text" name="displayName" autocomplete="off" spellcheck="false"
                  [attr.maxlength]="maxNameInput" [value]="brief().displayName" [placeholder]="defaultName()"
                  (input)="setName($any($event.target).value)"
                  [attr.aria-invalid]="nameError() ? 'true' : null" aria-describedby="name-foot" />
                <span class="sc-field-foot" id="name-foot">
                  @if (nameError(); as e) {
                    <span class="sc-error" role="alert" data-testid="name-error">{{ e }}</span>
                  } @else {
                    <span class="sc-hint">Shown to everyone watching: standings, the event feed, the map legend and replays.
                      Leave it empty to stay {{ defaultName() }}. It is fixed once the match starts.</span>
                  }
                  <span class="sc-hint sc-num">{{ nameLength() }} / {{ maxName }}</span>
                </span>
              </label>
            </fieldset>

            <fieldset class="sc-panel sc-panel--solid block" [disabled]="readOnly()">
              <legend class="sc-h3">Persona</legend>
              <div class="presets" role="radiogroup" aria-label="Persona preset">
                @for (p of presets; track p.id) {
                  <button type="button" class="preset" role="radio" [attr.aria-checked]="brief().preset === p.id"
                    [class.preset--on]="brief().preset === p.id" (click)="patch({ preset: p.id })">
                    <span class="preset-name">{{ p.label }}</span>
                    <span class="preset-desc">{{ p.description }}</span>
                  </button>
                }
                <button type="button" class="preset" role="radio" [attr.aria-checked]="brief().preset === 'custom'"
                  [class.preset--on]="brief().preset === 'custom'" (click)="patch({ preset: 'custom' })">
                  <span class="preset-name">Custom</span>
                  <span class="preset-desc">Write the character yourself.</span>
                </button>
              </div>
              @if (brief().preset === 'custom') {
                <label class="sc-field">
                  <span class="sc-label">Custom persona</span>
                  <textarea class="sc-textarea" rows="5" [attr.maxlength]="maxPersona" [value]="brief().customPersona"
                    (input)="patch({ customPersona: $any($event.target).value })"
                    [attr.aria-invalid]="shown().persona ? 'true' : null" aria-describedby="persona-foot"
                    placeholder="A patient trading republic that never strikes first but never forgets a betrayal…"></textarea>
                  <span class="sc-field-foot" id="persona-foot">
                    <span class="sc-error" role="alert">{{ shown().persona }}</span>
                    <span class="sc-hint sc-num">{{ brief().customPersona.length }} / {{ maxPersona }}</span>
                  </span>
                </label>
              }
            </fieldset>

            @for (l of lists; track l.key) {
              <fieldset class="sc-panel sc-panel--solid block" [disabled]="readOnly()">
                <legend class="sc-h3">{{ l.title }}</legend>
                <p class="sc-caption">{{ l.help }}</p>
                <ol class="entries">
                  @for (v of brief()[l.key]; track $index; let i = $index) {
                    <li class="entry">
                      <input class="sc-input" [attr.maxlength]="maxEntry" [value]="v" [placeholder]="l.placeholder"
                        [attr.aria-label]="l.single + ' ' + (i + 1)" (input)="setEntry(l.key, i, $any($event.target).value)" />
                      <span class="sc-hint sc-num count">{{ v.length }}/{{ maxEntry }}</span>
                      <button type="button" class="sc-btn sc-btn--quiet sc-btn--icon sc-btn--sm"
                        [attr.aria-label]="'Remove ' + l.single + ' ' + (i + 1)" (click)="removeEntry(l.key, i)">✕</button>
                    </li>
                  }
                </ol>
                <div class="sc-field-foot">
                  <button type="button" class="sc-btn sc-btn--sm" [disabled]="brief()[l.key].length >= maxEntries"
                    (click)="addEntry(l.key)">Add {{ l.single }}</button>
                  <span class="sc-hint sc-num">{{ brief()[l.key].length }} / {{ maxEntries }}</span>
                </div>
                @if (shown()[l.key]; as e) { <span class="sc-error" role="alert">{{ e }}</span> }
              </fieldset>
            }

            <fieldset class="sc-panel sc-panel--solid block" [disabled]="readOnly()">
              <legend class="sc-h3">Model tier</legend>
              <div class="tiers" role="radiogroup" aria-label="Model tier">
                @for (t of tiers; track t.value) {
                  <button type="button" class="preset" role="radio" [attr.aria-checked]="brief().tier === t.value"
                    [class.preset--on]="brief().tier === t.value" (click)="patch({ tier: t.value })">
                    <span class="preset-name">{{ t.label }}</span>
                    <span class="preset-desc">{{ t.desc }}</span>
                  </button>
                }
              </div>
              <p class="sc-caption">
                A tier is a size class, not a vendor: the server maps it to whichever model its provider is configured with.
                @if (llm(); as l) {
                  Provider <strong>{{ l.provider }}</strong> is
                  <strong [class.sc-good]="l.reachable" [class.sc-warn]="!l.reachable">{{ l.reachable ? 'reachable' : 'not reachable' }}</strong>.
                }
              </p>
            </fieldset>

            @if (needsCode()) {
              <fieldset class="sc-panel sc-panel--solid block" [disabled]="readOnly()">
                <legend class="sc-h3">Join code</legend>
                <label class="sc-field">
                  <span class="sc-label">Code from the match creator</span>
                  <input class="sc-input sc-num code-input" autocomplete="off" autocapitalize="characters" spellcheck="false"
                    [attr.maxlength]="maxJoinCode" [value]="joinCode()" (input)="setJoinCode($any($event.target).value)"
                    [attr.aria-invalid]="codeError() ? 'true' : null" aria-describedby="code-help" placeholder="XXXXXXXXXXXXXXXX" />
                  @if (codeError(); as e) {
                    <span id="code-help" class="sc-error" role="alert">{{ e }}</span>
                  } @else {
                    <span id="code-help" class="sc-hint">This match is invite only: its creator shares a join code with the people who may claim a seat.</span>
                  }
                </label>
              </fieldset>
            }

            @if (error(); as e) {
              <div class="sc-notice sc-notice--error" role="alert"><span>{{ e }}</span></div>
            }
            @if (saved()) {
              <div class="sc-notice sc-notice--good" role="status">
                <span><strong>{{ saving() ? 'Saving…' : 'Brief saved.' }}</strong>
                  @if (!saving()) { Your Sovereign plays seat {{ seatName() }}. }</span>
                <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', gameId()]">Watch it play</a>
              </div>
            }
            <div class="submit">
              <button type="submit" class="sc-btn sc-btn--primary" [disabled]="readOnly() || saving() || !dirty()">
                {{ saving() ? 'Saving…' : seatId() ? 'Save brief' : 'Claim seat & save' }}
              </button>
              @if (dirty() && seatId() && !readOnly()) {
                <button type="button" class="sc-btn" (click)="revert()">Discard changes</button>
              }
            </div>
          </form>

          <aside class="side" aria-label="Match and seat">
            <section class="sc-panel sc-panel--solid">
              <h2 class="sc-head">Match<span class="sc-head-rule"></span></h2>
              <div class="pad">
                @if (game(); as g) {
                  <dl class="sc-kv">
                    <dt>Status</dt><dd>{{ chip(g.status).label }}</dd>
                    <dt>Tick</dt><dd>{{ g.tick }}</dd>
                    <dt>Profile</dt><dd>{{ g.balanceProfile }}</dd>
                    <dt>Seats</dt><dd>{{ policyLabel() }}</dd>
                  </dl>
                  @if (access()?.joinCode; as code) {
                    <div class="sc-field">
                      <span class="sc-label" id="side-code">Join code</span>
                      <output class="sc-num side-code" aria-labelledby="side-code">{{ code }}</output>
                      <span class="sc-hint">Only you can see this. Share it with the people who may claim a seat before you start the match.</span>
                    </div>
                  }
                } @else if (!loadError()) {
                  <span class="sc-skel"></span><span class="sc-skel"></span>
                }
              </div>
            </section>
            <section class="sc-panel sc-panel--solid">
              <h2 class="sc-head">Seats<span class="sc-head-rule"></span></h2>
              <ul class="sc-list">
                @for (r of roster(); track r.factionId) {
                  <li class="sc-row">
                    <span class="sc-swatch" [style.background]="r.tint"></span>
                    <span class="sc-row-main">
                      <span class="sc-truncate" [title]="r.name">{{ r.name }}</span>
                      <span class="sc-row-sub">{{ seatLabel(r.seatType) }}</span>
                    </span>
                    @if (r.factionId === seatId()) {
                      <span class="sc-chip sc-chip--solid">Yours</span>
                    } @else if (!seatId() && r.factionId === predicted()?.factionId) {
                      <span class="sc-chip sc-chip--info" title="The server assigns a free LLM seat first, else any free seat">Likely yours</span>
                    } @else if (r.configured) {
                      <span class="sc-chip">Taken</span>
                    } @else {
                      <span class="sc-chip">Free</span>
                    }
                  </li>
                }
              </ul>
              <p class="sc-caption pad">
                The server assigns the seat: a free LLM seat first, otherwise any free seat.
                @if (mySeatType() && mySeatType() !== 'LLM') {
                  <strong class="sc-warn">Your seat is played by a {{ seatLabel(mySeatType()).toLowerCase() }}</strong> — it
                  follows its script; only LLM seats read the brief.
                }
              </p>
            </section>
          </aside>
        </div>
      }
    </div>
  `,
  styles: [
    `
      .layout {
        display: grid;
        grid-template-columns: minmax(0, 1fr) 320px;
        gap: var(--sp-5);
        align-items: start;
      }
      .form,
      .side {
        display: flex;
        flex-direction: column;
        gap: var(--sp-4);
        min-width: 0;
      }
      .block {
        margin: 0;
        padding: var(--sp-4);
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
      }
      .block legend {
        float: left;
        width: 100%;
        padding: 0;
      }
      .block:disabled {
        opacity: 0.6;
      }
      .presets,
      .tiers {
        display: grid;
        grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
        gap: var(--sp-2);
        clear: both;
      }
      .preset {
        display: flex;
        flex-direction: column;
        gap: 6px;
        padding: 12px;
        min-height: 44px;
        text-align: left;
        cursor: pointer;
        background: transparent;
        border: 1px solid var(--sc-border);
        border-radius: var(--rounded-xs);
      }
      .preset:hover:not(:disabled) {
        border-color: var(--sc-border-bright);
      }
      .preset--on {
        border-color: #fff;
        background: var(--sc-hover);
        box-shadow: inset 0 0 0 1px #fff;
      }
      .preset-name {
        font: 600 15px/1.1 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
      }
      .preset-desc {
        font-size: var(--fs-label);
        color: var(--sc-text-dim);
      }
      .entries {
        display: flex;
        flex-direction: column;
        gap: var(--sp-2);
        margin: 0;
        padding: 0;
        list-style: none;
        clear: both;
      }
      .entry {
        display: grid;
        grid-template-columns: minmax(0, 1fr) 7ch auto;
        align-items: center;
        gap: var(--sp-2);
      }
      .count {
        text-align: right;
      }
      .submit {
        display: flex;
        flex-wrap: wrap;
        gap: var(--sp-2);
      }
      .pad {
        display: flex;
        flex-direction: column;
        gap: var(--sp-2);
        padding: 0 14px 14px;
      }
      p.pad {
        display: block;
        padding-top: 10px;
        border-top: 1px solid var(--sc-border);
      }
      .picker {
        gap: var(--sp-3);
      }
      .code-input {
        letter-spacing: 2px;
        text-transform: uppercase;
      }
      .side-code {
        font-weight: 600;
        letter-spacing: 2px;
        overflow-wrap: anywhere;
        user-select: all;
      }
      .pick {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: var(--sp-3);
        padding: var(--sp-4);
      }
      .pick-name {
        font: 600 var(--fs-lg) / 1.2 var(--din-display);
        letter-spacing: 0.8px;
        text-transform: uppercase;
      }
      @media (max-width: 960px) {
        .layout {
          grid-template-columns: minmax(0, 1fr);
        }
        .side {
          order: -1;
        }
      }
      @media (max-width: 520px) {
        .entry {
          grid-template-columns: minmax(0, 1fr) auto;
        }
        .count {
          display: none;
        }
      }
    `,
  ],
})
export class ConfigComponent implements OnDestroy {
  private readonly route = inject(ActivatedRoute);
  private readonly svc = inject(FactionConfigService);
  private readonly rest = inject(MatchRestClientService);
  private readonly me = inject(MeRestClientService);

  protected readonly presets = PERSONA_PRESETS;
  protected readonly tiers = TIERS;
  protected readonly maxPersona = MAX_PERSONA_CHARS;
  protected readonly maxEntry = MAX_ENTRY_CHARS;
  protected readonly maxEntries = MAX_LIST_ENTRIES;
  protected readonly maxJoinCode = MAX_JOIN_CODE_CHARS;
  protected readonly lists = [
    { key: 'goals', title: 'Goals', single: 'goal', help: 'What it should work toward, in priority order.', placeholder: 'Control the richest mineral systems in reach' },
    { key: 'constraints', title: 'Hard constraints', single: 'constraint', help: 'Lines it must never cross, whatever the opportunity.', placeholder: 'Never break a signed treaty' },
  ] as const;
  protected readonly short = shortId;
  protected readonly chip = statusChip;
  protected readonly seatLabel = seatTypeLabel;

  readonly gameId = toSignal(this.route.paramMap.pipe(map((p) => p.get('gameId') ?? '')), {
    initialValue: this.route.snapshot.paramMap.get('gameId') ?? '',
  });

  // ---- match picker (no gameId) ----
  readonly openGames = signal<readonly GameSummary[] | null>(null);
  readonly pickerError = signal<string | null>(null);

  // ---- brief editor ----
  readonly game = signal<GameSummary | null>(null);
  readonly roster = signal<readonly FactionRow[]>([]);
  readonly seatId = signal<string | null>(null);
  /** What the server lets the caller do here (null until known). */
  readonly access = signal<MatchAccess | null>(null);
  readonly joinCode = signal('');
  readonly llm = signal<LlmStatus | null>(null);
  readonly loadError = signal<string | null>(null);
  readonly brief = signal<Brief>(EMPTY_BRIEF);
  /** Last brief the server accepted (the rollback point of an optimistic save). */
  private readonly committed = signal<Brief>(EMPTY_BRIEF);
  readonly saving = signal(false);
  readonly saved = signal(false);
  readonly error = signal<string | null>(null);
  private readonly touched = signal(false);
  /** The server refused a write with 409 (authoritative: the match has started). */
  private readonly serverLocked = signal(false);

  /** What the name is checked against: the caller's seat and the other seats' names. */
  private readonly nameContext = computed<NameContext>(() => {
    const mine = this.seatId();
    return {
      seatId: mine,
      otherNames: this.roster()
        .filter((r) => r.factionId !== mine)
        .map((r) => r.name),
    };
  });
  readonly errors = computed(() => validateBrief(this.brief(), this.nameContext()));
  protected readonly shown = computed<BriefErrors>(() => (this.touched() ? this.errors() : {}));
  /** The server's refusal of the name last sent (cleared when the field is edited). */
  private readonly serverNameError = signal<string | null>(null);
  /**
   * The name's inline error: the server's word first; else the local check —
   * shown as soon as something is typed, since a name is a single short field.
   */
  readonly nameError = computed<string | null>(() => {
    const server = this.serverNameError();
    if (server) return server;
    const local = this.errors().displayName ?? null;
    return this.brief().displayName.trim() !== '' || this.touched() ? local : null;
  });
  protected readonly nameLength = computed(
    () => Array.from(normalizeDisplayName(this.brief().displayName)).length,
  );
  /** The name the seat has when none is chosen (known once the seat is). */
  protected readonly defaultName = computed(() => {
    return defaultSeatName(this.seatId() ?? this.predicted()?.factionId) ?? 'Sovereign-N';
  });
  protected readonly maxName = MAX_NAME_CHARS;
  /** Room for stray spaces the server collapses; the rule itself is `maxName`. */
  protected readonly maxNameInput = MAX_NAME_CHARS * 2;
  readonly dirty = computed(
    () => !this.seatId() || JSON.stringify(this.brief()) !== JSON.stringify(this.committed()),
  );
  readonly finished = computed(() => ['CONCLUDED', 'ARCHIVED'].includes(this.game()?.status ?? ''));
  /**
   * Has the match started (and not concluded)? The server's `/access` answer
   * when known; else inferred from the status (RUNNING/PAUSED imply a start) or
   * a 409 it already gave us.
   */
  private readonly started = computed(() => {
    if (this.finished()) return false;
    const status = this.game()?.status ?? '';
    return (
      (this.access()?.directivesLocked ?? false) ||
      status === 'RUNNING' ||
      status === 'PAUSED' ||
      this.serverLocked()
    );
  });
  /** An owned seat's brief is frozen from the first start until the match concludes. */
  readonly locked = computed(() => this.seatId() !== null && this.started());
  /** Without a seat, a started match can no longer be joined. */
  readonly closed = computed(() => this.seatId() === null && this.started());
  readonly predicted = computed(() => predictSeat(this.roster()));
  readonly noSeat = computed(
    () =>
      !this.seatId() && !this.closed() && this.roster().length > 0 && this.predicted() === null && !this.finished(),
  );
  readonly readOnly = computed(
    () => this.locked() || this.closed() || this.finished() || this.noSeat() || !!this.loadError(),
  );
  /** `invite` unless the server (or the summary) says the match is open. */
  private readonly invite = computed(
    () => (this.access()?.joinPolicy ?? this.game()?.joinPolicy ?? 'open') === 'invite',
  );
  /** A first-time claim of an invite-only match needs the code — except for its creator. */
  readonly needsCode = computed(
    () => this.invite() && this.seatId() === null && !(this.access()?.isCreator ?? false) && !this.closed() && !this.finished(),
  );
  protected readonly codeError = computed(() =>
    this.touched() && this.needsCode() && this.joinCode().trim() === ''
      ? 'Enter the join code you were given.'
      : null,
  );
  protected readonly policyLabel = computed(() => (this.invite() ? 'Invite only' : 'Open to anyone signed in'));
  protected readonly seatName = computed(
    () => this.roster().find((r) => r.factionId === this.seatId())?.name ?? this.seatId() ?? '',
  );
  protected readonly mySeatType = computed(
    () => this.roster().find((r) => r.factionId === (this.seatId() ?? this.predicted()?.factionId))?.seatType ?? '',
  );

  private timer: ReturnType<typeof setInterval> | null = null;
  private epoch = 0;

  constructor() {
    effect(() => {
      const id = this.gameId();
      untracked(() => (id ? void this.load(id) : void this.loadPicker()));
    });
    this.timer = setInterval(() => void this.refreshPublic(), 5000);
  }

  ngOnDestroy(): void {
    if (this.timer !== null) clearInterval(this.timer);
  }

  protected ownedSeat(gameId: string): string | null {
    return this.me.myGames()?.find((g) => g.gameId === gameId)?.seatId ?? null;
  }

  async loadPicker(): Promise<void> {
    this.pickerError.set(null);
    try {
      const [list] = await Promise.all([
        this.rest.fetchGameList(),
        this.me.fetchMyGames().catch(() => null),
      ]);
      this.openGames.set(list.filter((g) => g.status !== 'CONCLUDED' && g.status !== 'ARCHIVED'));
    } catch (err) {
      this.pickerError.set(problemMessage(err, 'Cannot reach the game server.'));
    }
  }

  /** Load match, roster, the caller's seat and (if owned) the stored brief. */
  async load(gameId: string): Promise<void> {
    const epoch = ++this.epoch;
    this.loadError.set(null);
    this.saved.set(false);
    this.error.set(null);
    this.serverLocked.set(false);
    this.seatId.set(null);
    this.access.set(null);
    this.joinCode.set('');
    this.serverNameError.set(null);
    this.brief.set(EMPTY_BRIEF);
    this.committed.set(EMPTY_BRIEF);
    void this.rest.fetchLlmStatus().then((s) => epoch === this.epoch && this.llm.set(s)).catch(() => undefined);
    try {
      const [list, roster, mine, access] = await Promise.all([
        this.rest.fetchGameList(),
        this.rest.fetchFactions(gameId),
        this.me.fetchMyGames().catch(() => null),
        this.rest.fetchAccess(gameId).catch(() => null),
      ]);
      if (epoch !== this.epoch) return;
      this.access.set(access);
      const game = list.find((g) => g.gameId === gameId) ?? null;
      if (!game) {
        this.loadError.set('This match does not exist (it may have been archived).');
        return;
      }
      this.game.set(game);
      this.roster.set(roster);
      const seat = mine?.games.find((g) => g.gameId === gameId)?.seatId ?? null;
      this.seatId.set(seat);
      if (seat) {
        const view = await this.svc.getConfig(`${gameId}:${seat}`);
        if (epoch !== this.epoch || !view.owner) return;
        const preset = PERSONA_PRESETS.find((p) => personaMatches(view.persona, p));
        const brief: Brief = {
          preset: preset?.id ?? 'custom',
          customPersona: preset ? '' : (view.persona ?? ''),
          goals: view.goals.length > 0 ? view.goals : [''],
          constraints: view.hardConstraints.length > 0 ? view.hardConstraints : [''],
          tier: view.modelTier ?? 'SMALL',
          displayName: view.displayName ?? '',
        };
        this.brief.set(brief);
        this.committed.set(brief);
      }
    } catch (err) {
      if (epoch === this.epoch) {
        this.loadError.set(
          (err as { status?: number })?.status === 404
            ? 'This match does not exist (it may have been archived).'
            : problemMessage(err, 'Cannot reach the game server.'),
        );
      }
    }
  }

  private async refreshPublic(): Promise<void> {
    const id = this.gameId();
    if (!id || this.loadError()) return;
    const epoch = this.epoch;
    try {
      const [list, roster, access] = await Promise.all([
        this.rest.fetchGameList(),
        this.rest.fetchFactions(id),
        this.rest.fetchAccess(id).catch(() => null),
      ]);
      if (epoch !== this.epoch) return;
      const game = list.find((g) => g.gameId === id);
      if (game) this.game.set(game);
      this.roster.set(roster);
      if (access) {
        this.access.set(access);
        // The server's word replaces an earlier 409 (e.g. once the match concluded).
        this.serverLocked.set(false);
      }
    } catch {
      // keep the last known state; the next poll retries
    }
  }

  patch(p: Partial<Brief>): void {
    this.brief.update((b) => ({ ...b, ...p }));
    this.saved.set(false);
    this.error.set(null);
  }
  setEntry(key: 'goals' | 'constraints', i: number, value: string): void {
    this.patch({ [key]: this.brief()[key].map((v, j) => (j === i ? value : v)) });
  }
  addEntry(key: 'goals' | 'constraints'): void {
    if (this.brief()[key].length < MAX_LIST_ENTRIES) this.patch({ [key]: [...this.brief()[key], ''] });
  }
  removeEntry(key: 'goals' | 'constraints', i: number): void {
    const next = this.brief()[key].filter((_, j) => j !== i);
    this.patch({ [key]: next.length > 0 ? next : [''] });
  }
  setName(value: string): void {
    this.serverNameError.set(null);
    this.patch({ displayName: value });
  }
  revert(): void {
    this.brief.set(this.committed());
    this.error.set(null);
    this.serverNameError.set(null);
  }
  setJoinCode(value: string): void {
    this.joinCode.set(value.slice(0, MAX_JOIN_CODE_CHARS));
    this.error.set(null);
  }

  async save(e?: Event): Promise<void> {
    e?.preventDefault();
    this.touched.set(true);
    if (this.readOnly() || this.saving() || Object.keys(this.errors()).length > 0) return;
    const needsCode = this.needsCode();
    const code = this.joinCode().trim().toUpperCase();
    if (needsCode && code === '') return;
    const gameId = this.gameId();
    const next = this.brief();
    const before = this.committed();
    const seatBefore = this.seatId();
    // Optimistic: show the saved state now, roll back if the server refuses.
    this.committed.set(next);
    this.saved.set(true);
    this.saving.set(true);
    this.error.set(null);
    try {
      const res = await this.svc.attach(gameId, toRequest(next), needsCode ? code : undefined);
      this.seatId.set(res.seatId);
      // The server stores the normalised name; show exactly that (unless edited meanwhile).
      const stored = res.displayName ?? normalizeDisplayName(next.displayName);
      this.committed.set({ ...next, displayName: stored });
      if (this.brief() === next) this.brief.set(this.committed());
      this.joinCode.set('');
      void this.me.fetchMyGames().catch(() => undefined);
      void this.refreshPublic();
    } catch (err) {
      this.committed.set(before);
      this.seatId.set(seatBefore);
      this.saved.set(false);
      const status = (err as { status?: number })?.status;
      const name = displayNameProblem(err);
      if (name) {
        // The name was refused (taken, reserved, …): say so at the field. A `taken` 409
        // is not the lifecycle lock.
        this.serverNameError.set(displayNameMessage(name));
        if (name === 'locked') this.serverLocked.set(true);
        this.error.set('The display name was not accepted — see the Name field.');
        void this.refreshPublic();
        return;
      }
      if (status === 409) this.serverLocked.set(true);
      this.error.set(
        saveError(status, seatBefore === null, needsCode) ??
          problemMessage(err, 'The brief could not be saved. Check your connection and try again.'),
      );
    } finally {
      this.saving.set(false);
    }
  }
}

/** The server stores a preset as its expanded persona text; map it back. */
function personaMatches(persona: string | null, p: PersonaPreset): boolean {
  if (!persona) return false;
  const tail = p.description.toLowerCase().replace(/\.$/, '');
  const text = persona.toLowerCase();
  return text === p.id || text.includes(tail.slice(0, 40));
}
