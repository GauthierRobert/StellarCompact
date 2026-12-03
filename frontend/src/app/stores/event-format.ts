import type { PublicEvent } from './events.store';
import { humanize } from '../util/format';
import { systemName } from '../util/system-names';

/**
 * Shared, display-only formatting for public events. One place for the
 * type → label/category mapping so every feed (spectator timeline, HUD ticker,
 * event strip) covers the full closed set identically.
 *
 * Everything returned here is plain text assembled from server-supplied
 * identifiers. It is rendered exclusively through Angular interpolation
 * (auto-escaped) — never bind it with [innerHTML].
 */

/** Visual category of an event (drives the row/chip colour class). */
export type EventCategory =
  | 'war'
  | 'treaty'
  | 'battle'
  | 'capture'
  | 'route'
  | 'victory'
  | 'elim'
  | 'default';

export function eventCategory(e: PublicEvent): EventCategory {
  switch (e.type) {
    case 'WarDeclared':
      return 'war';
    case 'TreatySigned':
    case 'AllianceFormed':
    case 'TreatyBroken':
      return 'treaty';
    case 'BattleResolved':
      return 'battle';
    case 'SystemCaptured':
    case 'ColonyFounded':
    case 'PlanetTerraformed':
      return 'capture';
    case 'RouteEstablished':
    case 'RouteRaided':
    case 'RouteBlockaded':
    case 'TradeCompleted':
      return 'route';
    case 'VictoryAchieved':
    case 'VictoryImminent':
      return 'victory';
    case 'FactionEliminated':
      return 'elim';
    default:
      return 'default';
  }
}

/** Short upper-case word for the event kind. */
export function eventTypeLabel(e: PublicEvent): string {
  switch (e.type) {
    case 'WarDeclared':
      return 'WAR';
    case 'TreatySigned':
      return 'TREATY';
    case 'TreatyBroken':
      return 'BROKEN';
    case 'AllianceFormed':
      return 'ALLIANCE';
    case 'SystemCaptured':
      return 'CAPTURED';
    case 'BattleResolved':
      return 'BATTLE';
    case 'RouteEstablished':
      return 'ROUTE';
    case 'RouteRaided':
      return 'RAID';
    case 'FactionEliminated':
      return 'ELIMINATED';
    case 'VictoryAchieved':
      return 'VICTORY';
    case 'ColonyFounded':
      return 'COLONY';
    case 'FirstContact':
      return 'CONTACT';
    case 'TechUnlocked':
      return 'TECH';
    case 'RouteBlockaded':
      return 'BLOCKADE';
    case 'TradeCompleted':
      return 'TRADE';
    case 'PlanetTerraformed':
      return 'TERRAFORM';
    case 'VictoryImminent':
      return 'CLOSING IN';
    default:
      // Unknown kind from a newer server: show it rather than hide the event.
      return String(e.type).toUpperCase();
  }
}

/** Resolve a faction id to a display name (identity when unknown). */
export type FactionNameLookup = (factionId: string) => string;

const identity: FactionNameLookup = (id) => id;

/** Who / where, for the event kind. */
export function eventDetail(e: PublicEvent, nameOf: FactionNameLookup = identity): string {
  const p0 = e.parties[0] !== undefined ? nameOf(e.parties[0]) : '?';
  const p1 = e.parties[1] !== undefined ? nameOf(e.parties[1]) : null;
  const sys = e.systemId ? systemName(e.systemId) : '?';
  switch (e.type) {
    case 'WarDeclared':
      return `${p0} vs ${p1 ?? '?'}`;
    case 'TreatySigned':
    case 'AllianceFormed':
      return `${p0} + ${p1 ?? '?'}`;
    case 'SystemCaptured':
      return `${sys} by ${p0}`;
    case 'ColonyFounded':
      return `${sys} by ${p0}`;
    case 'BattleResolved':
      return e.systemId ? `@ ${sys}` : `${p0} vs ${p1 ?? '?'}`;
    case 'RouteRaided':
      return p1 ? `${p0} raided ${p1}` : p0;
    case 'FirstContact':
      return `${p0} met ${p1 ?? '?'}`;
    case 'RouteBlockaded':
      return p1 ? `${p0} blockades ${p1}` : p0;
    case 'TradeCompleted':
      return `${p0} + ${p1 ?? '?'}`;
    case 'PlanetTerraformed':
      return `${sys} by ${p0}`;
    default:
      return p0;
  }
}

/** Single-line label: "KIND: detail". */
export function eventLabel(e: PublicEvent, nameOf: FactionNameLookup = identity): string {
  return `${eventTypeLabel(e)}: ${eventDetail(e, nameOf)}`;
}

/** Long-form tooltip text. */
export function eventTitle(e: PublicEvent): string {
  return `T${e.tick} ${e.type} — ${e.parties.join(', ')}${e.systemId ? ` @ ${e.systemId}` : ''}`;
}

/**
 * One plain-English sentence for an event: faction display names, pretty
 * system names (see util/system-names), no raw ids. The single formatter
 * behind the ticker, the event log, the replay timeline and the screen-reader
 * live region.
 */
export function eventSentence(e: PublicEvent, nameOf: FactionNameLookup = identity): string {
  const a = e.parties[0] !== undefined ? nameOf(e.parties[0]) : 'An unknown power';
  const b = e.parties[1] !== undefined ? nameOf(e.parties[1]) : null;
  const sys = e.systemId ? systemName(e.systemId) : null;
  switch (e.type) {
    case 'WarDeclared':
      return b ? `${a} declared war on ${b}` : `${a} declared war`;
    case 'TreatySigned':
      return b ? `${a} and ${b} signed a treaty` : `${a} signed a treaty`;
    case 'TreatyBroken':
      return b ? `${a} broke its treaty with ${b}` : `${a} broke a treaty`;
    case 'AllianceFormed':
      return b ? `${a} and ${b} formed an alliance` : `${a} formed an alliance`;
    case 'SystemCaptured':
      return `${a} captured ${sys ?? 'a system'}${b ? ` from ${b}` : ''}`;
    case 'ColonyFounded':
      return `${a} founded a colony at ${sys ?? 'a new system'}`;
    case 'BattleResolved':
      return `Battle${sys ? ` at ${sys}` : ''}: ${a}${b ? ` vs ${b}` : ''}`;
    case 'RouteEstablished':
      return b ? `${a} opened a trade route with ${b}` : `${a} opened a trade route`;
    case 'RouteRaided':
      return b ? `${a} raided a trade route of ${b}` : `${a} raided a trade route`;
    case 'FactionEliminated':
      return `${a} was eliminated`;
    case 'VictoryAchieved':
      return `${a} achieved victory`;
    case 'FirstContact':
      return b ? `${a} made first contact with ${b}` : `${a} made first contact`;
    case 'TechUnlocked':
      return `${a} unlocked a new technology`;
    case 'RouteBlockaded':
      return `${a} blockaded a trade route${b ? ` of ${b}` : ''}${sys ? ` at ${sys}` : ''}`;
    case 'TradeCompleted':
      return b ? `${a} and ${b} completed a trade` : `${a} completed a trade`;
    case 'PlanetTerraformed':
      return `${a} terraformed a planet${sys ? ` at ${sys}` : ''}`;
    case 'VictoryImminent':
      return `${a} is closing in on victory`;
    default:
      return `${humanize(String(e.type))}: ${e.parties.map(nameOf).join(', ') || '—'}`;
  }
}

/** Events worth a marker on the replay timeline. */
export function isMilestone(e: PublicEvent): boolean {
  switch (e.type) {
    case 'WarDeclared':
    case 'SystemCaptured':
    case 'FactionEliminated':
    case 'VictoryAchieved':
    case 'AllianceFormed':
    case 'TreatyBroken':
    case 'VictoryImminent':
      return true;
    default:
      return false;
  }
}
