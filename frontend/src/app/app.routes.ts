import { Routes } from '@angular/router';
import { authGuard } from './guards/auth.guard';

const T = ' · Stellar Compact';

export const routes: Routes = [
  { path: '', pathMatch: 'full', redirectTo: 'matches' },
  {
    path: 'matches',
    title: 'Matches' + T,
    loadComponent: () => import('./features/matches/matches.component').then((m) => m.MatchesComponent),
  },
  {
    // "Spectate" with no match: reopen the last match or find a running one.
    path: 'spectate',
    title: 'Spectate' + T,
    loadComponent: () =>
      import('./features/spectator/spectate-redirect.component').then((m) => m.SpectateRedirectComponent),
  },
  {
    // Live HUD for a match; `?replay=1` switches it to replay mode.
    path: 'spectate/:gameId',
    title: 'Live match' + T,
    loadComponent: () => import('./features/spectator/spectator.component').then((m) => m.SpectatorComponent),
  },
  {
    path: 'me',
    title: 'My Sovereigns' + T,
    canActivate: [authGuard],
    loadComponent: () => import('./features/dashboard/my-games.component').then((m) => m.MyGamesComponent),
  },
  {
    path: 'config',
    title: 'Brief a Sovereign' + T,
    canActivate: [authGuard],
    loadComponent: () => import('./features/config/config.component').then((m) => m.ConfigComponent),
  },
  {
    path: 'config/:gameId',
    title: 'Sovereign brief' + T,
    canActivate: [authGuard],
    loadComponent: () => import('./features/config/config.component').then((m) => m.ConfigComponent),
  },
  {
    // The owner's empire in one match, from the live owner WorldView.
    path: 'empire',
    canActivate: [authGuard],
    loadComponent: () => import('./features/empire/empire-shell.component').then((m) => m.EmpireShellComponent),
    children: [
      {
        path: '',
        title: 'Empire' + T,
        loadComponent: () =>
          import('./features/empire/empire-overview.component').then((m) => m.EmpireOverviewComponent),
      },
      {
        path: 'planets',
        title: 'Planets' + T,
        loadComponent: () =>
          import('./features/empire/empire-planets.component').then((m) => m.EmpirePlanetsComponent),
      },
      {
        path: 'planet/:id',
        title: 'Planet' + T,
        loadComponent: () =>
          import('./features/empire/empire-planet-detail.component').then((m) => m.EmpirePlanetDetailComponent),
      },
      {
        path: 'fleets',
        title: 'Fleets' + T,
        loadComponent: () =>
          import('./features/empire/empire-fleets.component').then((m) => m.EmpireFleetsComponent),
      },
      {
        path: 'trade',
        title: 'Diplomacy' + T,
        loadComponent: () =>
          import('./features/empire/empire-diplomacy.component').then((m) => m.EmpireDiplomacyComponent),
      },
      {
        path: 'wars',
        title: 'Wars' + T,
        loadComponent: () => import('./features/empire/empire-wars.component').then((m) => m.EmpireWarsComponent),
      },
      {
        path: 'tech',
        title: 'Technology' + T,
        loadComponent: () => import('./features/empire/empire-tech.component').then((m) => m.EmpireTechComponent),
      },
    ],
  },
  {
    // Scripted showcase world — clearly badged, never mixed with live data.
    path: 'demo',
    title: 'Demo' + T,
    loadComponent: () => import('./features/demo/demo.component').then((m) => m.DemoComponent),
  },
  {
    path: 'login',
    title: 'Sign in' + T,
    loadComponent: () => import('./features/auth/login.component').then((m) => m.LoginComponent),
  },
  // Legacy URLs.
  { path: 'galaxy', redirectTo: 'demo' },
  { path: 'spectator', redirectTo: 'spectate' },
  {
    path: '**',
    title: 'Not found' + T,
    loadComponent: () => import('./features/not-found/not-found.component').then((m) => m.NotFoundComponent),
  },
];
