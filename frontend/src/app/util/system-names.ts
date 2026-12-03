/**
 * Deterministic, display-only names for star systems.
 *
 * The server identifies an active system as `sys-<starId>` where `starId` is a
 * 64-bit unsigned decimal string, and has no human name for it (the WorldView's
 * `name` is the placeholder "System <id>"). Showing 20 raw digits is unreadable,
 * so every screen derives the SAME catalogue-style name from the id here:
 * a pronounceable stem + a 3-digit designation taken from the id's last digits,
 * e.g. `sys-11619982535950463576` → "Velkara 576".
 *
 * Pure function of the id: identical on every client, in live and replay.
 * It is presentation only — ids stay the join key and are always available in
 * a `title` tooltip.
 */

const ONSETS = ['Al', 'Ar', 'Bel', 'Cas', 'Cor', 'Dra', 'El', 'Fen', 'Gal', 'Hel', 'Ix', 'Jor',
  'Kel', 'Lyr', 'Mer', 'Nar', 'Or', 'Pel', 'Qua', 'Rhe', 'Sol', 'Tal', 'Ul', 'Vel', 'Wyn', 'Xan',
  'Yar', 'Zep', 'Tho', 'Sar', 'Nym', 'Ker'];
const MIDS = ['a', 'e', 'i', 'o', 'u', 'ae', 'ia', 'or', 'an', 'en', 'ar', 'is', 'on', 'yr', 'el', 'um'];
const CODAS = ['ra', 'dis', 'nos', 'tar', 'lon', 'mir', 'ven', 'thos', 'ris', 'nia', 'gard', 'phon',
  'kara', 'dor', 'lus', 'bris'];

const ROMAN = ['I', 'II', 'III', 'IV', 'V', 'VI', 'VII', 'VIII', 'IX', 'X', 'XI', 'XII'];

/** FNV-1a over the id's characters → uint32. */
function hash(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

/** Strip the `sys-` prefix (and any `-pN` planet suffix) → the bare star id. */
export function starIdOf(systemOrPlanetId: string): string {
  return String(systemOrPlanetId)
    .replace(/^sys-/, '')
    .replace(/-p\d+$/, '');
}

/** Display name of a system from its id (`sys-<starId>` or the bare star id). */
export function systemName(systemId: string | number | null | undefined): string {
  if (systemId === null || systemId === undefined || systemId === '') return 'Unknown system';
  const id = starIdOf(String(systemId));
  const h = hash(id);
  const stem =
    ONSETS[h % ONSETS.length] +
    MIDS[(h >>> 5) % MIDS.length] +
    CODAS[(h >>> 9) % CODAS.length];
  const digits = id.replace(/\D/g, '');
  const desig = digits.length >= 3 ? digits.slice(-3) : String(h % 1000).padStart(3, '0');
  return `${stem} ${desig}`;
}

/** Orbit index (0-based) of a planet id `sys-<starId>-p<orbit>`; null when absent. */
export function planetOrbitOf(planetId: string): number | null {
  const m = /-p(\d+)$/.exec(planetId);
  return m ? Number(m[1]) : null;
}

/** Display name of a planet: system name + roman orbit numeral ("Velkara 576 III"). */
export function planetName(planetId: string): string {
  const orbit = planetOrbitOf(planetId);
  const base = systemName(planetId);
  if (orbit === null) return base;
  return `${base} ${ROMAN[orbit] ?? orbit + 1}`;
}

/** Fleet ids are `fleet-N` → "Fleet N". */
export function fleetName(fleetId: string): string {
  const m = /^fleet-(\d+)$/.exec(fleetId);
  return m ? `Fleet ${m[1]}` : fleetId;
}
