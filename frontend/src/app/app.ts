import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';
import { NavigationEnd, Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { AuthService } from './services/auth.service';
import { MeRestClientService } from './services/me-rest-client.service';
import { MatchSessionStore } from './stores/match-session.store';

/**
 * App shell: the persistent top bar (brand, primary navigation, live
 * connection status, user menu) around the routed screen.
 *
 * `<main>` is the single scroll container for document-style screens; the
 * full-bleed HUD screens fill it and manage their own overflow.
 */
@Component({
  selector: 'app-root',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterOutlet, RouterLink, RouterLinkActive],
  template: `
    <a class="sc-btn sc-skip" href="#main" (click)="skipToMain($event)">Skip to content</a>
    <header class="bar">
      <a class="brand" routerLink="/matches" aria-label="Stellar Compact — matches lobby">
        <svg class="mark" viewBox="0 0 32 32" aria-hidden="true">
          <ellipse cx="16" cy="16" rx="13" ry="5.4" fill="none" stroke="currentColor"
            stroke-width="1.7" transform="rotate(-28 16 16)" />
          <circle cx="16" cy="16" r="3.6" fill="currentColor" />
          <circle cx="26.4" cy="10.2" r="1.8" fill="currentColor" />
        </svg>
        <span class="wordmark">Stellar Compact</span>
      </a>

      <button
        type="button"
        class="sc-btn sc-btn--quiet sc-btn--icon burger"
        [attr.aria-expanded]="navOpen()"
        aria-controls="primary-nav"
        aria-label="Menu"
        (click)="navOpen.set(!navOpen())"
      >
        <span aria-hidden="true">{{ navOpen() ? '✕' : '☰' }}</span>
      </button>

      <nav id="primary-nav" class="nav" [class.nav--open]="navOpen()" aria-label="Primary">
        <a class="nav-link" routerLink="/matches" routerLinkActive="on" ariaCurrentWhenActive="page">Matches</a>
        <a class="nav-link" [routerLink]="spectateLink()" [class.on]="onSpectate()"
          [attr.aria-current]="onSpectate() ? 'page' : null">Spectate</a>
        <a class="nav-link" routerLink="/me" routerLinkActive="on" ariaCurrentWhenActive="page">My Sovereign</a>
        @if (ownsSeat()) {
          <a class="nav-link" routerLink="/empire" routerLinkActive="on" ariaCurrentWhenActive="page">Empire</a>
        }
        <a class="nav-link" routerLink="/demo" routerLinkActive="on" ariaCurrentWhenActive="page">Demo</a>
      </nav>

      <div class="right">
        @if (session.gameId() && !session.isReplay()) {
          <span class="conn" role="status" [title]="connTitle()">
            <span class="conn-dot" [class]="'conn-dot conn-dot--' + session.connectionState()"></span>
            <span class="conn-text">{{ connLabel() }}</span>
          </span>
        }
        @if (auth.isAuthenticated()) {
          <div class="user">
            <button
              type="button"
              class="sc-btn sc-btn--sm user-btn"
              aria-haspopup="menu"
              [attr.aria-expanded]="userOpen()"
              (click)="userOpen.set(!userOpen())"
            >
              <span class="avatar" aria-hidden="true">{{ initial() }}</span>
              <span class="user-name sc-truncate">{{ auth.username() }}</span>
            </button>
            @if (userOpen()) {
              <div class="sc-menu user-menu" role="menu">
                <a class="sc-menu-item" role="menuitem" routerLink="/me" (click)="userOpen.set(false)">My Sovereigns</a>
                <button type="button" class="sc-menu-item" role="menuitem" (click)="signOut()">Sign out</button>
              </div>
            }
          </div>
        } @else {
          <a class="sc-btn sc-btn--sm" routerLink="/login" [queryParams]="{ returnUrl: url() }">Sign in</a>
        }
      </div>
    </header>
    <main id="main" class="main sc-scroll" tabindex="-1">
      <router-outlet />
    </main>
  `,
  styles: [
    `
      :host {
        display: grid;
        grid-template-rows: var(--shell-bar-h) minmax(0, 1fr);
        height: 100%;
      }
      .bar {
        position: relative;
        z-index: 50;
        display: flex;
        align-items: center;
        gap: var(--sp-4);
        padding: 0 var(--sp-4);
        background: #000;
        border-bottom: 1px solid var(--sc-border);
      }
      .brand {
        display: flex;
        align-items: center;
        gap: 10px;
        min-height: var(--tap);
        text-decoration: none;
        flex-shrink: 0;
      }
      .mark {
        width: 28px;
        height: 28px;
      }
      .wordmark {
        font: 700 17px/1 var(--din-display);
        letter-spacing: 2.2px;
        text-transform: uppercase;
        white-space: nowrap;
      }
      .nav {
        display: flex;
        align-items: stretch;
        gap: var(--sp-1);
        height: 100%;
        margin-left: var(--sp-3);
      }
      .nav-link {
        display: flex;
        align-items: center;
        padding: 0 12px;
        border-bottom: 2px solid transparent;
        border-top: 2px solid transparent;
        font: 600 var(--fs-label) / 1 var(--din-body);
        letter-spacing: 1.2px;
        text-transform: uppercase;
        text-decoration: none;
        white-space: nowrap;
        color: var(--sc-text-dim);
      }
      .nav-link:hover {
        color: #fff;
      }
      .nav-link.on {
        color: #fff;
        border-bottom-color: #fff;
      }
      .right {
        margin-left: auto;
        display: flex;
        align-items: center;
        gap: var(--sp-3);
        min-width: 0;
      }
      .conn {
        display: flex;
        align-items: center;
        gap: 8px;
        font: 600 var(--fs-micro) / 1 var(--din-body);
        letter-spacing: 1.2px;
        text-transform: uppercase;
        color: var(--sc-text-dim);
        white-space: nowrap;
      }
      .conn-dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        background: var(--sc-text-faint);
      }
      .conn-dot--connected {
        background: var(--sc-good);
      }
      .conn-dot--connecting {
        background: var(--sc-warn);
        animation: sc-pulse 1.2s ease-in-out infinite;
      }
      .conn-dot--error {
        background: var(--sc-bad);
      }
      .user {
        position: relative;
      }
      .user-btn {
        max-width: 190px;
        padding-left: 4px;
        text-transform: none;
        letter-spacing: 0.3px;
        font-size: var(--fs-label);
      }
      .avatar {
        display: grid;
        place-items: center;
        width: 24px;
        height: 24px;
        border-radius: 50%;
        background: #fff;
        color: #000;
        font: 700 12px/1 var(--din-display);
        text-transform: uppercase;
        flex-shrink: 0;
      }
      .user-menu {
        right: 0;
        top: calc(100% + 8px);
      }
      .burger {
        display: none;
      }
      .main {
        position: relative;
        overflow: auto;
        min-height: 0;
        outline: none;
      }
      @media (max-width: 900px) {
        .burger {
          display: inline-flex;
          order: 3;
        }
        .right {
          order: 2;
        }
        .nav {
          display: none;
          position: absolute;
          top: 100%;
          left: 0;
          right: 0;
          height: auto;
          margin: 0;
          padding: var(--sp-2);
          flex-direction: column;
          background: #000;
          border-bottom: 1px solid var(--sc-border-bright);
        }
        .nav--open {
          display: flex;
        }
        .nav-link {
          min-height: 48px;
          border: 0;
          border-left: 2px solid transparent;
        }
        .nav-link.on {
          border-left-color: #fff;
        }
      }
      @media (max-width: 520px) {
        .wordmark,
        .conn-text,
        .user-name {
          display: none;
        }
        .user-btn {
          padding: 0 4px;
        }
        .bar {
          gap: var(--sp-2);
          padding: 0 var(--sp-3);
        }
      }
    `,
  ],
  host: {
    '(document:click)': 'onDocClick($event)',
    '(document:keydown.escape)': 'closeMenus()',
  },
})
export class App {
  protected readonly auth = inject(AuthService);
  protected readonly session = inject(MatchSessionStore);
  private readonly me = inject(MeRestClientService);
  private readonly router = inject(Router);

  protected readonly navOpen = signal(false);
  protected readonly userOpen = signal(false);
  protected readonly url = signal('/matches');

  protected readonly initial = computed(() => (this.auth.username() ?? '?').charAt(0));
  protected readonly ownsSeat = computed(
    () => this.auth.isAuthenticated() && (this.me.myGames()?.length ?? 0) > 0,
  );
  protected readonly onSpectate = computed(() => this.url().startsWith('/spectate'));
  protected readonly spectateLink = computed<string[]>(() => {
    const id = this.session.gameId() || this.session.lastMatchId();
    return id ? ['/spectate', id] : ['/spectate'];
  });
  protected readonly connLabel = computed(() => {
    switch (this.session.connectionState()) {
      case 'connected':
        return 'Live';
      case 'connecting':
        return 'Connecting';
      case 'error':
        return 'Reconnecting';
      default:
        return 'Offline';
    }
  });
  protected readonly connTitle = computed(
    () => `Live stream: ${this.connLabel().toLowerCase()} · tick ${this.session.tick()}`,
  );

  constructor() {
    this.router.events.subscribe((e) => {
      if (e instanceof NavigationEnd) {
        this.url.set(e.urlAfterRedirects.split('?')[0]);
        this.closeMenus();
      }
    });
    // Know whether the user owns any seat (drives the Empire nav entry).
    effect(() => {
      if (this.auth.isAuthenticated()) {
        untracked(() => void this.me.fetchMyGames().catch(() => undefined));
      } else {
        untracked(() => this.me.reset());
      }
    });
  }

  protected signOut(): void {
    this.auth.logout();
    this.userOpen.set(false);
    void this.router.navigate(['/matches']);
  }

  protected closeMenus(): void {
    this.navOpen.set(false);
    this.userOpen.set(false);
  }

  protected onDocClick(e: Event): void {
    const t = e.target as HTMLElement | null;
    if (this.userOpen() && !t?.closest?.('.user')) this.userOpen.set(false);
    if (this.navOpen() && !t?.closest?.('.nav, .burger')) this.navOpen.set(false);
  }

  /** In-page skip link without touching the router URL. */
  protected skipToMain(e: Event): void {
    e.preventDefault();
    document.getElementById('main')?.focus();
  }
}
