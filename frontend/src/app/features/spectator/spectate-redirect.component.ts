import { ChangeDetectionStrategy, Component, OnInit, inject, signal } from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import { MatchRestClientService } from '../../services/match-rest-client.service';
import { MatchSessionStore } from '../../stores/match-session.store';

/** Pick the match the bare "Spectate" entry should open. */
export function pickMatch(
  games: readonly { gameId: string; status: string }[],
  lastId: string,
): string | null {
  const last = games.find((g) => g.gameId === lastId);
  if (last) return last.gameId;
  return (
    games.find((g) => g.status === 'RUNNING')?.gameId ??
    games.find((g) => g.status === 'PAUSED')?.gameId ??
    games[0]?.gameId ??
    null
  );
}

/**
 * `/spectate` with no match id: open the last match the user watched if it
 * still exists, else the first running one. Falls back to an explanation with
 * a way forward — never a blank screen.
 */
@Component({
  selector: 'app-spectate-redirect',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <div class="sc-page sc-page--narrow">
      @switch (state()) {
        @case ('loading') {
          <div class="sc-empty" role="status" aria-busy="true">
            <span class="sc-empty-title">Finding a match…</span>
            <span class="sc-skel" style="width: 220px"></span>
          </div>
        }
        @case ('none') {
          <div class="sc-panel sc-panel--solid sc-empty">
            <span class="sc-empty-title">No match to watch</span>
            <span>There are no matches on this server yet.</span>
            <a class="sc-btn sc-btn--primary" routerLink="/matches">Go to the lobby</a>
          </div>
        }
        @case ('error') {
          <div class="sc-panel sc-panel--solid sc-empty" role="alert">
            <span class="sc-empty-title">Server unreachable</span>
            <span>The match list could not be loaded.</span>
            <button type="button" class="sc-btn sc-btn--primary" (click)="discover()">Retry</button>
          </div>
        }
      }
    </div>
  `,
})
export class SpectateRedirectComponent implements OnInit {
  private readonly rest = inject(MatchRestClientService);
  private readonly session = inject(MatchSessionStore);
  private readonly router = inject(Router);

  readonly state = signal<'loading' | 'none' | 'error'>('loading');

  ngOnInit(): void {
    void this.discover();
  }

  async discover(): Promise<void> {
    this.state.set('loading');
    try {
      const id = pickMatch(await this.rest.fetchGameList(), this.session.lastMatchId());
      if (id) await this.router.navigate(['/spectate', id], { replaceUrl: true });
      else this.state.set('none');
    } catch {
      this.state.set('error');
    }
  }
}
