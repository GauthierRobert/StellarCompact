import { Injectable, inject, signal } from '@angular/core';
import { MatchRestClientService, type SystemDetail } from './match-rest-client.service';

/** Upper bound on cached system details (each is a few hundred bytes). */
export const CATALOG_CACHE_MAX = 256;

/**
 * Session cache of immutable procedural system details
 * (`GET /api/galaxy/{seed}/system/{starId}`), exposed as a signal so views
 * re-render as details arrive. A detail is a pure function of (seed, starId),
 * so it never needs invalidating; the cache is bounded and requests are
 * de-duplicated.
 */
@Injectable({ providedIn: 'root' })
export class SystemCatalogService {
  private readonly rest = inject(MatchRestClientService);
  private readonly _details = signal<ReadonlyMap<string, SystemDetail>>(new Map());
  private readonly inFlight = new Set<string>();

  /** `seed/starId` → detail, for everything loaded so far. */
  readonly details = this._details.asReadonly();

  get(seed: string, starId: string): SystemDetail | undefined {
    return this._details().get(`${seed}/${starId}`);
  }

  /** Make sure the given stars are (being) loaded. Safe to call every render. */
  ensure(seed: string, starIds: readonly string[]): void {
    for (const starId of starIds) {
      const key = `${seed}/${starId}`;
      if (this._details().has(key) || this.inFlight.has(key)) continue;
      this.inFlight.add(key);
      void this.rest
        .fetchSystemDetail(seed, starId)
        .then((d) => {
          this._details.update((m) => {
            const next = new Map(m.size >= CATALOG_CACHE_MAX ? [] : m);
            next.set(key, d);
            return next;
          });
        })
        .catch(() => undefined) // a failed detail simply stays absent; ensure() retries later
        .finally(() => this.inFlight.delete(key));
    }
  }
}
