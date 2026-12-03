import { computed, Injectable, signal } from '@angular/core';
import { compact, humanize } from '../util/format';

/**
 * Victory store — how the open match is won and who is on course to win it.
 *
 * Fed from the public `SpectatorView.victory` block of
 * `GET /api/games/{id}/state` (docs/specs/rest-api.md): the active condition
 * with its thresholds, the hold it must be kept for, the hard tick limit and
 * the hold timers running right now. Everything here is public balance
 * configuration or what `VictoryImminent` already announced; the store is
 * display-only and never derives a winner itself.
 */

/** The rule: balance configuration of the match, constant for its lifetime. */
export interface VictoryRule {
  /** `DOMINATION` | `ECONOMIC` | `DIPLOMATIC` | `SURVIVAL` | `WONDER` | `ASCENSION`. */
  readonly condition: string;
  /** Whether the condition is evaluated at all. */
  readonly enabled: boolean;
  /** The active condition's thresholds, by balance-config key. */
  readonly thresholds: Readonly<Record<string, number>>;
  /** Ticks the condition must be kept before it wins (0: wins when met). */
  readonly holdTicks: number;
  /** Tick at which the top-scored survivor wins regardless (0: none). */
  readonly hardTickLimit: number;
}

/** One running hold timer. */
export interface VictoryHold {
  /** `CONDITION` (the active condition) or `INFLUENCE_TOP` (the economic lead). */
  readonly kind: string;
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
  readonly heldTicks: number;
  readonly requiredTicks: number;
  /** 0..1 of the hold completed. */
  readonly fraction: number;
  /** Ticks still to hold (never negative). */
  readonly remaining: number;
}

const num = (v: unknown, d = 0): number => (typeof v === 'number' && Number.isFinite(v) ? v : d);

/** Parse the untrusted `victory` block; null when absent (older server). */
export function normalizeVictory(raw: unknown): VictoryState | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r['condition'] !== 'string' || r['condition'] === '') return null;
  const thresholds: Record<string, number> = {};
  if (typeof r['thresholds'] === 'object' && r['thresholds'] !== null) {
    for (const [k, v] of Object.entries(r['thresholds'] as Record<string, unknown>).slice(0, 16)) {
      if (typeof v === 'number' && Number.isFinite(v)) thresholds[k.slice(0, 64)] = v;
    }
  }
  const holds: VictoryHold[] = [];
  for (const h of Array.isArray(r['holds']) ? r['holds'].slice(0, 8) : []) {
    if (typeof h !== 'object' || h === null) continue;
    const o = h as Record<string, unknown>;
    const holders = Array.isArray(o['holders'])
      ? o['holders'].filter((x): x is string => typeof x === 'string').slice(0, 16)
      : [];
    if (typeof o['kind'] !== 'string' || holders.length === 0) continue;
    const requiredTicks = Math.max(0, num(o['requiredTicks']));
    holds.push({
      kind: o['kind'].slice(0, 32),
      holders,
      sinceTick: num(o['sinceTick']),
      heldTicks: Math.min(Math.max(0, num(o['heldTicks'])), requiredTicks),
      requiredTicks,
    });
  }
  return {
    rule: {
      condition: r['condition'].slice(0, 32),
      enabled: r['enabled'] !== false,
      thresholds,
      holdTicks: Math.max(0, num(r['holdTicks'])),
      hardTickLimit: Math.max(0, num(r['hardTickLimit'])),
    },
    holds,
  };
}

const pct = (v: number | undefined): string =>
  v === undefined ? '—' : `${Math.round(v * 1000) / 10}%`;
const ticks = (n: number): string => `${n} ${n === 1 ? 'tick' : 'ticks'}`;

/** Display name of a victory condition: "Domination". */
export function victoryConditionLabel(condition: string): string {
  return humanize(condition);
}

/** One plain sentence stating how the match is won, numbers from the rule. */
export function victoryRuleText(rule: VictoryRule): string {
  if (!rule.enabled) return 'No victory condition — the match runs until it is stopped';
  const t = rule.thresholds;
  const hold = rule.holdTicks > 0 ? `, held for ${ticks(rule.holdTicks)}` : '';
  switch (rule.condition) {
    case 'DOMINATION':
      return `Control ${pct(t['systemPct'])} of the active systems${hold}`;
    case 'ECONOMIC': {
      const lead =
        (t['orTopForTicks'] ?? 0) > 0
          ? `, or lead on Influence for ${ticks(t['orTopForTicks'])}`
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
      return `${humanize(rule.condition)}${hold}`;
  }
}

@Injectable({ providedIn: 'root' })
export class VictoryStore {
  private readonly _state = signal<VictoryState | null>(null);

  /** The victory rule of the open match; null until known (or on an older server). */
  readonly rule = computed<VictoryRule | null>(() => this._state()?.rule ?? null);
  /** Hold timers running right now (empty when nobody is on course to win). */
  readonly holds = computed<readonly VictoryHold[]>(() => this._state()?.holds ?? []);

  /** Running hold per faction id (a faction in several holds keeps the most advanced). */
  readonly progressByFaction = computed<ReadonlyMap<string, HoldProgress>>(() => {
    const out = new Map<string, HoldProgress>();
    for (const h of this.holds()) {
      const fraction = h.requiredTicks > 0 ? h.heldTicks / h.requiredTicks : 0;
      const progress: HoldProgress = {
        kind: h.kind,
        heldTicks: h.heldTicks,
        requiredTicks: h.requiredTicks,
        fraction,
        remaining: Math.max(0, h.requiredTicks - h.heldTicks),
      };
      for (const id of h.holders) {
        const prev = out.get(id);
        if (!prev || prev.fraction < fraction) out.set(id, progress);
      }
    }
    return out;
  });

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
