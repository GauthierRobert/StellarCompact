import { ChangeDetectionStrategy, Component } from '@angular/core';
import { RouterLink } from '@angular/router';

/** Catch-all route: an unknown URL always has a way back. */
@Component({
  selector: 'app-not-found',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <div class="sc-page sc-page--narrow">
      <div class="sc-empty">
        <span class="sc-eyebrow">Error 404</span>
        <h1 class="sc-display">Lost in space</h1>
        <p class="sc-lead">There is nothing at this address. The match may have ended, or the link is mistyped.</p>
        <a class="sc-btn sc-btn--primary" routerLink="/matches">Back to matches</a>
      </div>
    </div>
  `,
})
export class NotFoundComponent {}
