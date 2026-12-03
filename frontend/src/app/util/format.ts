/**
 * Shared number / label formatters. Pure functions, no Angular.
 * All numeric output is meant to be rendered with `font-variant-numeric:
 * tabular-nums` (class `sc-num`) so ticking values never shift layout.
 */

/** Compact number: 950 → "950", 1 240 → "1.2k", 3 400 000 → "3.4M". */
export function compact(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return '—';
  const abs = Math.abs(n);
  if (abs >= 1e9) return trim(n / 1e9) + 'B';
  if (abs >= 1e6) return trim(n / 1e6) + 'M';
  if (abs >= 1e4) return trim(n / 1e3) + 'k';
  if (abs >= 1e3) return (n / 1e3).toFixed(2).replace(/\.?0+$/, '') + 'k';
  return String(Math.round(n));
}

function trim(v: number): string {
  return v.toFixed(1).replace(/\.0$/, '');
}

/** Signed per-tick delta: "+12", "−3.5", "±0". Uses a real minus sign. */
export function signed(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return '';
  const abs = Math.abs(n);
  const r = abs >= 100 ? Math.round(abs) : Math.round(abs * 10) / 10;
  if (r === 0) return '±0';
  return (n > 0 ? '+' : '−') + (r >= 1000 ? compact(r) : String(r));
}

/** 0..1 → "42%". */
export function percent(v: number, digits = 0): string {
  if (!Number.isFinite(v)) return '—';
  return (v * 100).toFixed(digits) + '%';
}

/** Short, stable handle for a UUID match id: "71426937". */
export function shortId(id: string | null | undefined): string {
  if (!id) return '—';
  return id.length > 8 ? id.slice(0, 8) : id;
}

/** UPPER_SNAKE / camelCase → "Title case words". */
export function humanize(token: string | null | undefined): string {
  if (!token) return '—';
  const spaced = token
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[_-]+/g, ' ')
    .trim()
    .toLowerCase();
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

/**
 * A resource bundle as a short list of its non-zero parts:
 * `{ minerals: 10, food: 2.5 }` → "10 Minerals · 2.5 Food"; "Nothing" when empty.
 */
export function bundleText(bundle: Readonly<Record<string, number>> | null | undefined): string {
  if (!bundle) return 'Nothing';
  const parts: string[] = [];
  for (const [key, value] of Object.entries(bundle)) {
    if (typeof value !== 'number' || !Number.isFinite(value) || value === 0) continue;
    const shown = Math.abs(value) >= 1000 ? compact(value) : String(Math.round(value * 10) / 10);
    parts.push(`${shown} ${humanize(key)}`);
  }
  return parts.length > 0 ? parts.join(' · ') : 'Nothing';
}

/** "in 3 ticks" / "in 1 tick" / "now" for a tick count. */
export function inTicks(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return 'now';
  return `in ${n} ${n === 1 ? 'tick' : 'ticks'}`;
}

/** Reputation with explicit sign, one decimal at most. */
export function reputation(v: number): string {
  if (!Number.isFinite(v)) return '—';
  const r = Math.round(v * 10) / 10;
  return (r > 0 ? '+' : r < 0 ? '−' : '') + Math.abs(r);
}

/** Tick interval in ms → "1s", "500ms", "2.5s". */
export function interval(ms: number): string {
  return ms >= 1000 ? `${trim(ms / 1000)}s` : `${ms}ms`;
}
