import { HttpErrorResponse } from '@angular/common/http';

/**
 * Sovereign display names — the client-side mirror of the server's rules
 * (`docs/specs/rest-api.md`, *Sovereign display names*; server module
 * `matches::names`). The server is the authority: this exists only so a typo is
 * reported next to the field before a round trip. Reserved words are server
 * configuration and are only ever reported by the server.
 *
 * A display name is untrusted text typed by another person. Render it with
 * Angular interpolation only — never `[innerHTML]`.
 */
export const MIN_NAME_CHARS = 3;
export const MAX_NAME_CHARS = 24;

/** The server's refusal codes (`detail` ends in `[code]`). */
export type DisplayNameCode =
  | 'too_short'
  | 'too_long'
  | 'invisible_character'
  | 'character'
  | 'no_letter'
  | 'reserved'
  | 'imitates_default'
  | 'taken'
  | 'locked';

const MESSAGES: Record<DisplayNameCode, string> = {
  too_short: `Use at least ${MIN_NAME_CHARS} characters.`,
  too_long: `Use at most ${MAX_NAME_CHARS} characters.`,
  invisible_character: 'Remove invisible, control or text-direction characters.',
  character: 'Only letters, digits, spaces, hyphens and apostrophes are allowed.',
  no_letter: 'Include at least one letter or digit.',
  reserved: 'That name contains a reserved word. Choose another.',
  imitates_default: 'A name cannot look like a default seat name (Sovereign-N) or a seat id.',
  taken: 'Another Sovereign in this match already has that name.',
  locked: 'A Sovereign can only be named before its match first starts.',
};

export function displayNameMessage(code: DisplayNameCode): string {
  return MESSAGES[code];
}

/**
 * Control, format, bidirectional, zero-width and blank-rendering characters —
 * refused outright (same set as the server's).
 */
const INVISIBLE_RANGES: readonly (readonly [number, number])[] = [
  [0x0000, 0x001f], [0x007f, 0x009f], [0x00ad, 0x00ad], [0x034f, 0x034f], [0x061c, 0x061c],
  [0x115f, 0x1160], [0x17b4, 0x17b5], [0x180b, 0x180f], [0x200b, 0x200f], [0x2028, 0x202e],
  [0x2060, 0x206f], [0x2800, 0x2800], [0x3164, 0x3164], [0xfe00, 0xfe0f], [0xfeff, 0xfeff],
  [0xffa0, 0xffa0], [0xfff0, 0xffff], [0x1d173, 0x1d17a], [0xe0000, 0xe0fff],
];
function hasInvisible(text: string): boolean {
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    if (INVISIBLE_RANGES.some(([lo, hi]) => cp >= lo && cp <= hi)) return true;
  }
  return false;
}
const ALLOWED = /^[\p{L}\p{N} '-]+$/u;

/** NFKC, trimmed, runs of spaces collapsed — the form the server stores. */
export function normalizeDisplayName(raw: string): string {
  return raw.normalize('NFKC').split(' ').filter((w) => w !== '').join(' ');
}

/** Comparison key: lower-cased letters and digits only. */
export function displayNameKey(name: string): string {
  return Array.from(normalizeDisplayName(name).toLowerCase())
    .filter((c) => /[\p{L}\p{N}]/u.test(c))
    .join('');
}

/** `Sovereign-N` for the 1-based seat number of a seat id like `faction-3`. */
export function defaultSeatName(seatId: string | null | undefined): string | null {
  const m = /^faction-(\d+)$/.exec(seatId ?? '');
  return m ? `Sovereign-${Number(m[1])}` : null;
}

export interface NameContext {
  /** The caller's own seat id, when they have one. */
  readonly seatId?: string | null;
  /** Names of the *other* seats of the match (as listed by the server). */
  readonly otherNames?: readonly string[];
}

/**
 * Why `raw` would be refused, or `null` when it is acceptable. An empty (or
 * blank) name is acceptable: it means "use the default name".
 */
export function validateDisplayName(raw: string, ctx: NameContext = {}): DisplayNameCode | null {
  if (raw.trim() === '') return null;
  if (hasInvisible(raw)) return 'invisible_character';
  const name = normalizeDisplayName(raw);
  if (hasInvisible(name)) return 'invisible_character';
  if (!ALLOWED.test(name)) return 'character';
  const length = Array.from(name).length;
  if (length < MIN_NAME_CHARS) return 'too_short';
  if (length > MAX_NAME_CHARS) return 'too_long';
  const key = displayNameKey(name);
  if (key === '') return 'no_letter';
  // A seat's own default name is fine: it clears the name.
  if (name === defaultSeatName(ctx.seatId)) return null;
  if (/^(sovereign|faction)\d+$/u.test(key)) return 'imitates_default';
  if ((ctx.otherNames ?? []).some((other) => displayNameKey(other) === key)) return 'taken';
  return null;
}

/**
 * The display-name refusal carried by a server error, if it is one: a `400` /
 * `409` problem whose `detail` starts with `displayName:`. The server's wording
 * is not shown; its code is mapped onto ours.
 */
export function displayNameProblem(err: unknown): DisplayNameCode | null {
  if (!(err instanceof HttpErrorResponse) || (err.status !== 400 && err.status !== 409)) return null;
  const detail = (err.error as { detail?: unknown } | null)?.detail;
  if (typeof detail !== 'string' || !detail.startsWith('displayName:')) return null;
  const code = /\[([a-z_]+)\]\s*$/.exec(detail)?.[1];
  if (code && code in MESSAGES && code !== 'locked') return code as DisplayNameCode;
  // No code: the name lock (`409`), or a wording this client does not know.
  return err.status === 409 ? 'locked' : 'character';
}
