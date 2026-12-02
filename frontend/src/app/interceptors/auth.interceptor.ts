import { HttpErrorResponse, HttpInterceptorFn } from '@angular/common/http';
import { inject } from '@angular/core';
import { Router } from '@angular/router';
import { tap } from 'rxjs';
import { AuthService } from '../services/auth.service';

/** Routes that cannot be shown without a session (kept in sync with app.routes). */
const PROTECTED_ROUTE_PREFIXES = ['/me'];

/** True for same-origin API calls that should carry the bearer token. */
export function needsBearer(url: string): boolean {
  // Relative `/api/...` only: the token must never be attached to an absolute
  // (possibly cross-origin) URL, nor to look-alike paths such as `/apix`.
  if (url !== '/api' && !url.startsWith('/api/') && !url.startsWith('/api?')) {
    return false;
  }
  // The login endpoint itself mints the token (no chicken-and-egg).
  return !url.startsWith('/api/auth/login');
}

/**
 * Functional HTTP interceptor that attaches the JWT Bearer token to outbound
 * API requests (feat/dev-jwt-auth).
 *
 * Rules:
 *  - The header is added only while AuthService holds a NON-EXPIRED token. An
 *    expired token is never sent: the resource server answers 401 to a bad
 *    bearer even on public endpoints, which would break anonymous spectating.
 *  - Targets same-origin `/api/...` requests, EXCEPT `/api/auth/login`.
 *  - A `401` on a request that carried the token means the server no longer
 *    accepts it (expired / revoked / secret rotated): the session is cleared,
 *    and if the user is on a protected page they are sent to /login with a
 *    `returnUrl` so they land back where they were after signing in.
 */
export const authInterceptor: HttpInterceptorFn = (req, next) => {
  const auth = inject(AuthService);
  const router = inject(Router);

  if (!needsBearer(req.url) || !auth.isAuthenticated()) {
    return next(req);
  }
  const token = auth.token();
  if (!token) {
    return next(req);
  }

  const authed = req.clone({
    setHeaders: { Authorization: `Bearer ${token}` },
  });
  return next(authed).pipe(
    tap({
      error: (err: unknown) => {
        if (!(err instanceof HttpErrorResponse) || err.status !== 401) {
          return;
        }
        // Only invalidate if the rejected token is still the current one (a
        // concurrent re-login must not be undone by a stale 401).
        if (auth.token() === token) {
          auth.logout();
        }
        const url = router.url;
        if (
          PROTECTED_ROUTE_PREFIXES.some(
            (p) => url === p || url.startsWith(p + '/') || url.startsWith(p + '?'),
          )
        ) {
          void router.navigate(['/login'], { queryParams: { returnUrl: url } });
        }
      },
    }),
  );
};
