import {
  ChangeDetectionStrategy,
  Component,
  OnInit,
  computed,
  inject,
  signal,
} from '@angular/core';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { AuthService } from '../../services/auth.service';
import { safeReturnUrl } from '../../guards/auth.guard';

/** Regex that must match the backend username validation rule (^[A-Za-z0-9_.-]{1,32}$). */
const USERNAME_REGEX = /^[A-Za-z0-9_.-]{1,32}$/;

/**
 * Login component -- username-only dev auth (feat/dev-jwt-auth).
 *
 * Mounted at /login. On successful POST /api/auth/login the user is bounced
 * to the returnUrl query param (default: /me). Client-side regex validation
 * mirrors the backend rule so the user gets immediate feedback before the
 * round-trip.
 *
 * Constraints (angular21-signals skill):
 * - Standalone component; no NgModules.
 * - All state in signals; zoneless CD.
 * - inject() not constructor DI.
 */
@Component({
  selector: 'app-login',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <div class="sc-page sc-page--narrow wrap">
      <form class="sc-panel sc-panel--solid card" (submit)="$event.preventDefault(); onSubmit()" novalidate>
        <span class="sc-eyebrow">Development sign-in</span>
        <h1 class="sc-h1">Sign in</h1>
        <p class="sc-lead">
          Pick a commander name to own Sovereigns and create matches. There is no password in this
          development build — watching matches never needs an account.
        </p>
        <label class="sc-field" for="username-input">
          <span class="sc-label">Commander name</span>
          <input
            id="username-input"
            class="sc-input"
            type="text"
            name="username"
            autocomplete="username"
            autocapitalize="off"
            spellcheck="false"
            maxlength="32"
            placeholder="e.g. ada"
            [value]="usernameValue()"
            (input)="onUsernameChange($any($event.target).value)"
            [attr.aria-invalid]="validationError() ? 'true' : null"
            aria-describedby="username-help"
          />
          @if (validationError(); as e) {
            <span id="username-help" class="sc-error login-error" role="alert">{{ e }}</span>
          } @else {
            <span id="username-help" class="sc-hint">1–32 characters: letters, digits, underscore, dot or hyphen.</span>
          }
        </label>
        <button type="submit" class="sc-btn sc-btn--primary" [disabled]="!canSubmit()">
          {{ loading() ? 'Signing in…' : 'Sign in' }}
        </button>
        <a class="back" routerLink="/matches">Continue without signing in →</a>
      </form>
    </div>
  `,
  styles: [
    `
      .wrap {
        min-height: 100%;
        justify-content: center;
      }
      .card {
        display: flex;
        flex-direction: column;
        gap: var(--sp-4);
        padding: var(--sp-6);
      }
      .back {
        font-size: var(--fs-sm);
        color: var(--sc-text-dim);
      }
      @media (max-width: 520px) {
        .card {
          padding: var(--sp-5) var(--sp-4);
        }
      }
    `,
  ],
})
export class LoginComponent implements OnInit {
  private readonly auth = inject(AuthService);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);

  /** Current value of the username text field. */
  readonly usernameValue = signal<string>('');
  /** True while the login HTTP call is in flight. */
  readonly loading = signal<boolean>(false);
  /** Inline validation / API error message, or null when clean. */
  readonly validationError = signal<string | null>(null);

  /** True when the field passes the regex and we are not already loading. */
  readonly canSubmit = computed(() => USERNAME_REGEX.test(this.usernameValue()) && !this.loading());

  ngOnInit(): void {
    // Skip straight to the destination if already authenticated.
    if (this.auth.isAuthenticated()) {
      const returnUrl = safeReturnUrl(this.route.snapshot.queryParamMap.get('returnUrl'));
      void this.router.navigateByUrl(returnUrl);
    }
  }

  onUsernameChange(value: string): void {
    this.usernameValue.set(value);
    // Clear the error as the user edits so they get fresh feedback.
    if (this.validationError()) {
      this.validationError.set(null);
    }
  }

  async onSubmit(): Promise<void> {
    const username = this.usernameValue().trim();

    // Client-side guard -- mirrors backend regex to give immediate feedback.
    if (!USERNAME_REGEX.test(username)) {
      this.validationError.set('Username must be 1-32 characters: letters, digits, _ . -');
      return;
    }

    this.loading.set(true);
    this.validationError.set(null);

    try {
      await this.auth.login(username);
      const returnUrl = safeReturnUrl(this.route.snapshot.queryParamMap.get('returnUrl'));
      void this.router.navigateByUrl(returnUrl);
    } catch (err: unknown) {
      const status = (err as { status?: number }).status;
      if (status === 400) {
        this.validationError.set('Invalid username. Use 1-32 characters: letters, digits, _ . -');
      } else {
        this.validationError.set('Could not reach the authentication service. Try again.');
      }
    } finally {
      this.loading.set(false);
    }
  }
}
