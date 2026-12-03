import { computed, Injectable, signal } from '@angular/core';
import { compact, humanize } from '../util/format';

/**
 * Victory store — how the open match is won and who is on course to win it.
 *
 * Fed from the public `SpectatorView.victory` block of
 * `GET /api/games/{id}/state` (docs/specs/rest-api.md): the primary condition
 * with its thresholds and hold, the alternate condition when the match has one
 * (a second way to win), the hard tick limit and the hold timers running right
 * now. Everything here is public balance configuration or what
 * `VictoryImminent` already announced; the store is display-only and never
 * derives a winner itself. The demo feeds it from its script.
 */

/** One way to win: a condition, its thresholds and how long it must be kept. */
export interface VictoryWay {
  /** `DOMINATION` | `ECONOMIC` | `DIPLOMATIC` | `SURVIVAL` | `WONDER` | `ASCENSION`. */
  readonly condition: string;
  /** The condition's thresholds, by balance-config key. */
  readonly thresholds: Readonly<Record<string, number>>;
  /** Ticks the condition must be kept before it wins (0: wins when met). */
  readonly holdTicks: number;
}

/**
 * The rule: balance configuration of the match, constant for its lifetime.
 * The primary condition's fields are inline (the wire shape); `alternate` is
 * the second way to win, null when the match has only one.
 */
export interface VictoryRule extends VictoryWay {
  /** Whether the conditions are evaluated at all. */
  readonly enabled: boolean;
  /** Tick at which the top-scored survivor wins regardless (0: none). */
  readonly hardTickLimit: number;
  /** The alternate condition (`victory.alternate`), if the match has one. */
  readonly alternate: VictoryWay | null;
}

/** One running hold timer. */
export interface VictoryHold {
  /** `CONDITION` (primary), `ALTERNATE` (alternate) or `INFLUENCE_TOP` (the Influence lead). */
  readonly kind: string;
  /** The condition the hold is about (`DOMINATION`, `ECONOMIC`, ...). */
  readonly condition: string;
  readonly holders: readonly string[];
  readonly sinceTick: number;
  readonly heldTicks: number;
  readonly requiredTicks: number;
}

export interface VictoryState {
  readonly rule: VictoryRule;
  readonly holds: readonly VictoryHold[];
}

/** A faction's place in a running hold, ready for a standings row. */
export interface HoldProgress {
  readonly kind: string;
  readonly condition: string;
  /** Plain words for the row: "Holding Domination", "Leading on Influence". */
  readonly label: string;
  readonly heldTicks: number;
  readonly requiredTicks: number;
  /** 0..1 of the hold completed. */
  readonly fraction: number;
  /** Ticks still to hold (never negative). */
  readonly remaining: number;
}

const num = (v: unknown, d = 0): number => (typeof v === 'number' && Number.isFinite(v) ? v : d);

function parseThresholds(raw: unknown): Record<string, number> {
  const thresholds: Record<string, number> = {};
  if (typeof raw === 'object' && raw !== null) {
    for (const [k, v] of Object.entries(raw as Record<string, unknown>).slice(0, 16)) {
      if (typeof v === 'number' && Number.isFinite(v)) thresholds[k.slice(0, 64)] = v;
    }
  }
  return thresholds;
}

/** One condition block (`victory` itself, or `victory.alternate`); null if malformed. */
function parseWay(raw: unknown): VictoryWay | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r['condition'] !== 'string' || r['condition'] === '') return null;
  return {
    condition: r['condition'].slice(0, 32),
    thresholds: parseThresholds(r['thresholds']),
    holdTicks: Math.max(0, num(r['holdTicks'])),
  };
}

/** The condition a hold is about, for a server that does not say (older). */
function conditionOfHold(kind: string, primary: VictoryWay, alternate: VictoryWay | null): string {
  if (kind === 'INFLUENCE_TOP') return 'ECONOMIC';
  if (kind === 'ALTERNATE') return alternate?.condition ?? '';
  return primary.condition;
}

/** Parse the untrusted `victory` block; null when absent (older server). */
export function normalizeVictory(raw: unknown): VictoryState | null {
  const primary = parseWay(raw);
  if (!primary) return null;
  const r = raw as Record<string, unknown>;
  const alternate = parseWay(r['alternate']);
  const holds: VictoryHold[] = [];
  for (const h of Array.isArray(r['holds']) ? r['holds'].slice(0, 8) : []) {
    if (typeof h !== 'object' || h === null) continue;
    const o = h as Record<string, unknown>;
    const holders = Array.isArray(o['holders'])
      ? o['holders'].filter((x): x is string => typeof x === 'string').slice(0, 16)
      : [];
    if (typeof o['kind'] !== 'string' || holders.length === 0) continue;
    const requiredTicks = Math.max(0, num(o['requiredTicks']));
    const kind = o['kind'].slice(0, 32);
    holds.push({
      kind,
      condition:
        typeof o['condition'] === 'string' && o['condition'] !== ''
          ? o['condition'].slice(0, 32)
          : conditionOfHold(kind, primary, alternate),
      holders,
      sinceTick: num(o['sinceTick']),
      heldTicks: Math.min(Math.max(0, num(o['heldTicks'])), requiredTicks),
      requiredTicks,
    });
  }
  return {
    rule: {
      ...primary,
      enabled: r['enabled'] !== false,
      hardTickLimit: Math.max(0, num(r['hardTickLimit'])),
      alternate,
    },
    holds,
  };
}

const pct = (v: number | undefined): string =>
  v === undefined ? '—' : `${Math.round(v * 1000) / 10}%`;
const ticks = (n: number): string => `${n} ${n === 1 ? 'tick' : 'ticks'}`;

/**
 * Display name of a victory condition: "Domination". The economic condition
 * is won on Influence and is called "Prestige" everywhere a person reads it.
 */
export function victoryConditionLabel(condition: string): string {
  return condition === 'ECONOMIC' ? 'Prestige' : humanize(condition);
}

/** One plain sentence stating how one condition is won, numbers from the rule. */
export function victoryWayText(way: VictoryWay): string {
  const t = way.thresholds;
  const hold = way.holdTicks > 0 ? `, held for ${ticks(way.holdTicks)}` : '';
  switch (way.condition) {
    case 'DOMINATION':
      return `Control ${pct(t['systemPct'])} of the active systems${hold}`;
    case 'ECONOMIC': {
      const floor = (t['influenceTarget'] ?? 0) * (t['orTopMinShare'] ?? 0);
      const least = floor > 0 ? ` with at least ${compact(floor)}` : '';
      const lead =
        (t['orTopForTicks'] ?? 0) > 0
          ? `, or lead on Influence${least} for ${ticks(t['orTopForTicks'])}`
          : '';
      return `Reach ${compact(t['influenceTarget'])} Influence${lead}`;
    }
    case 'DIPLOMATIC':
      return `An alliance controls ${pct(t['allianceMajorityPct'])} of the active systems${hold}`;
    case 'SURVIVAL':
      return `Top score at tick ${t['tickLimit'] ?? '—'}, or the last Sovereign standing`;
    case 'WONDER':
      return `Complete a ${t['stages'] ?? '—'}-stage Wonder${hold}`;
    case 'ASCENSION':
      return `Reach Kardashev tier ${t['ascensionRequiredTier'] ?? '—'}${hold}`;
    default:
      return `${humanize(way.condition)}${hold}`;
  }
}

/** One plain sentence stating how the match is won by its primary condition. */
export function victoryRuleText(rule: VictoryRule): string {
  if (!rule.enabled) return 'No victory condition — the match runs until it is stopped';
  return victoryWayText(rule);
}

/** Every way to win the match, primary first (empty when victory is off). */
export function victoryWays(rule: VictoryRule): readonly VictoryWay[] {
  if (!rule.enabled) return [];
  return rule.alternate ? [rule, rule.alternate] : [rule];
}

/** Short name of the match's victory rule: "Domination or Prestige". */
export function victoryRuleLabel(rule: VictoryRule): string {
  const ways = victoryWays(rule);
  return ways.length === 0 ? 'None' : ways.map((w) => victoryConditionLabel(w.condition)).join(' or ');
}

/** What a running hold means for its holder, in plain words. */
export function holdLabel(hold: Pick<VictoryHold, 'kind' | 'condition'>): string {
  if (hold.kind === 'INFLUENCE_TOP') return 'Leading on Influence';
  switch (hold.condition) {
    case 'DOMINATION':
      return 'Holding Domination';
    case 'DIPLOMATIC':
      return 'Holding an alliance majority';
    case 'WONDER':
      return 'Holding a completed Wonder';
    case 'ASCENSION':
      return 'Holding the Ascension tier';
    default:
      return 'Closing in on victory';
  }
}

/** Does a hold count toward this way to win? (The Influence lead is the economic way.) */
export function holdIsFor(hold: Pick<VictoryHold, 'kind' | 'condition'>, way: VictoryWay): boolean {
  return hold.condition === way.condition;
}

/** A hold as a meter: fraction done, ticks to go, and its label. */
export function holdProgress(h: VictoryHold): HoldProgress {
  return {
    kind: h.kind,
    condition: h.condition,
    label: holdLabel(h),
    heldTicks: h.heldTicks,
    requiredTicks: h.requiredTicks,
    fraction: h.requiredTicks > 0 ? h.heldTicks / h.requiredTicks : 0,
    remaining: Math.max(0, h.requiredTicks - h.heldTicks),
  };
}

@Injectable({ providedIn: 'root' })
export class VictoryStore {
  private readonly _state = signal<VictoryState | null>(null);

  /** The victory rule of the open match; null until known (or on an older server). */
  readonly rule = computed<VictoryRule | null>(() => this._state()?.rule ?? null);
  /** Hold timers running right now (empty when nobody is on course to win). */
  readonly holds = computed<readonly VictoryHold[]>(() => this._state()?.holds ?? []);

  /**
   * Running holds per faction id, most advanced first. A faction can be on
   * course by both ways at once (holding the map and leading on Influence).
   */
  readonly progressByFaction = computed<ReadonlyMap<string, readonly HoldProgress[]>>(() => {
    const out = new Map<string, HoldProgress[]>();
    for (const h of this.holds()) {
      const progress = holdProgress(h);
      for (const id of h.holders) {
        const list = out.get(id) ?? [];
        list.push(progress);
        out.set(id, list);
      }
    }
    for (const list of out.values()) list.sort((a, b) => b.fraction - a.fraction);
    return out;
  });

  /**
   * The hold a `VictoryImminent` event announced: the one `leader` is part of
   * that started on `tick`. Undefined once the hold is gone (or in replay).
   */
  holdStartedAt(leader: string, tick: number): VictoryHold | undefined {
    return this.holds().find((h) => h.sinceTick === tick && h.holders.includes(leader));
  }

  /**
   * Apply a raw `victory` block. `withHolds = false` keeps the rule but drops
   * the timers (replay: the timers describe the live head, not the cursor).
   */
  apply(raw: unknown, withHolds = true): void {
    const next = normalizeVictory(raw);
    if (!next) return;
    this._state.set(withHolds ? next : { rule: next.rule, holds: [] });
  }

  reset(): void {
    this._state.set(null);
  }
}
