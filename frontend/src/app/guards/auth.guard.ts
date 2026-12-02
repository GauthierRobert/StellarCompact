import { inject } from '@angular/core';
import { CanActivateFn, Router } from '@angular/router';
import { AuthService } from '../services/auth.service';

/**
 * Functional route guard that requires a valid (non-expired) JWT.
 *
 * If the user is not authenticated, redirects to /login with a `returnUrl`
 * query parameter so the login component can bounce back after a successful
 * sign-in.  Returns a UrlTree (not a boolean) so the Router handles the
 * redirect atomically without a double navigation.
 */
export const authGuard: CanActivateFn = (_route, state) => {
  const auth = inject(AuthService);
  const router = inject(Router);

  if (auth.isAuthenticated()) {
    return true;
  }

  // The full attempted URL (leading slash, nested segments and query string
  // included) so login can redirect back to exactly where the user was going.
  return router.createUrlTree(['/login'], {
    queryParams: { returnUrl: safeReturnUrl(state.url) },
  });
};

/**
 * Accept only an in-app absolute path as a post-login destination. Anything
 * else (absolute URLs, protocol-relative `//host`, backslash tricks, the login
 * page itself) falls back to the dashboard — `returnUrl` is attacker-controllable
 * through a crafted link.
 */
export function safeReturnUrl(url: string | null | undefined, fallback = '/me'): string {
  if (
    typeof url !== 'string' ||
    !url.startsWith('/') ||
    url.startsWith('//') ||
    url.includes('\\') ||
    url.includes('://') ||
    url === '/login' ||
    url.startsWith('/login?')
  ) {
    return fallback;
  }
  return url;
}
