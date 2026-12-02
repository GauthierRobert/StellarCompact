import type { PublicEvent } from './events.store';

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
      return 'capture';
    case 'RouteEstablished':
    case 'RouteRaided':
      return 'route';
    case 'VictoryAchieved':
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
  const sys = e.systemId ?? '?';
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
