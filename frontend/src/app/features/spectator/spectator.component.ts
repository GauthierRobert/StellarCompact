import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  computed,
  effect,
  inject,
  untracked,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { map } from 'rxjs';
import { GalaxyMinimapComponent } from '../dashboard/galaxy-minimap.component';
import { StandingsPanelComponent } from '../dashboard/standings-panel.component';
import { EventBarComponent } from '../hud/event-bar.component';
import { HudShellComponent } from '../hud/hud-shell.component';
import { MatchInfoPanelComponent } from '../hud/match-info-panel.component';
import { MatchStripComponent } from '../hud/match-strip.component';
import { OwnerRailComponent } from '../hud/owner-rail.component';
import { ReplayBarComponent } from '../hud/replay-bar.component';
import { SystemInspectorComponent } from '../hud/system-inspector.component';
import { ReplayClientService } from '../../services/replay-client.service';
import { CameraStore } from '../../stores/camera.store';
import type { PublicEvent } from '../../stores/events.store';
import { MatchSessionStore } from '../../stores/match-session.store';
import { OverlayStore, type SystemOverlay } from '../../stores/overlay.store';
import { SelectionStore } from '../../stores/selection.store';
import { EVENT_LOG_MAX } from '../hud/event-bar.component';

/** Camera target (centre + zoom) that frames the given systems; null if none are placed. */
export function frameSystems(
  systems: readonly SystemOverlay[],
  rMax: number,
): { x: number; y: number; z: number } | null {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const s of systems) {
    if (s.x === undefined || s.y === undefined) continue;
    minX = Math.min(minX, s.x);
    maxX = Math.max(maxX, s.x);
    minY = Math.min(minY, s.y);
    maxY = Math.max(maxY, s.y);
  }
  if (!Number.isFinite(minX)) return null;
  const span = Math.max(maxX - minX, maxY - minY, rMax * 0.02);
  // The camera shows 2.4·rMax across the short side at z = 0, halving per level.
  // Leave ~2.8× the span so the side rails do not cover the territory.
  const z = Math.log2((2.4 * rMax) / (span * 2.8));
  return { x: (minX + maxX) / 2, y: (minY + maxY) / 2, z: Math.max(0, Math.min(7, z)) };
}

/**
 * Live spectator / owner HUD for one match (`/spectate/:gameId`), and its
 * replay (`?replay=1`). A thin page: the {@link MatchSessionStore} owns the
 * data flow, the {@link HudShellComponent} owns layout + responsiveness, and
 * this component only wires route → session and composes the panels.
 */
@Component({
  selector: 'app-spectator',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [
    RouterLink,
    HudShellComponent,
    MatchStripComponent,
    GalaxyMinimapComponent,
    StandingsPanelComponent,
    SystemInspectorComponent,
    OwnerRailComponent,
    MatchInfoPanelComponent,
    EventBarComponent,
    ReplayBarComponent,
  ],
  template: `
    <h1 class="sc-sr-only">{{ session.isReplay() ? 'Replay of match' : 'Live match' }} {{ session.gameId() }}</h1>
    <app-hud-shell [seed]="galaxySeed()" [rMax]="rMax()" [leftLabel]="session.isOwner() ? 'Empire' : 'Match'" rightLabel="Standings">
      <app-match-strip hudTop (fit)="fit()" />

      <ng-container hudLeft>
        <section class="sc-panel map" aria-label="Minimap"><app-galaxy-minimap /></section>
        @if (session.isOwner()) {
          <app-owner-rail />
        } @else {
          <app-match-info-panel />
        }
      </ng-container>

      <ng-container hudRight>
        @if (hasSelection()) {
          <app-system-inspector />
        }
        <app-standings-panel [youId]="session.mySeat() ?? ''" />
      </ng-container>

      <ng-container hudBanner>
        @if (session.isReplay()) {
          @if (replay.error(); as e) {
            <div class="sc-notice sc-notice--error" role="alert">
              <span>{{ e }}</span>
              <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', session.gameId()]">Watch live</a>
            </div>
          } @else if (replay.active()) {
            <app-replay-bar />
            <p class="hint">Territory is reconstructed from the public event log; fleets and blockades are not part of replay history.</p>
          }
        } @else {
          @switch (session.loadError()) {
            @case ('not-found') {
              <div class="sc-notice sc-notice--error" role="alert">
                <span>This match does not exist. It may have been archived, or the server restarted.</span>
                <a class="sc-btn sc-btn--sm" routerLink="/matches">All matches</a>
              </div>
            }
            @case ('unreachable') {
              <div class="sc-notice sc-notice--warn" role="status">
                <span>Cannot reach the game server. Showing the last known state; retrying…</span>
              </div>
            }
          }
          @switch (session.status()) {
            @case ('PAUSED') {
              <div class="sc-notice sc-notice--warn" role="status"><span><strong>Match paused</strong> at tick {{ session.tick() }}.</span></div>
            }
            @case ('CREATED') {
              <div class="sc-notice" role="status"><span><strong>In the lobby.</strong> The match has not started ticking yet.</span></div>
            }
            @case ('LOBBY') {
              <div class="sc-notice" role="status"><span><strong>In the lobby.</strong> The match has not started ticking yet.</span></div>
            }
            @case ('CONCLUDED') {
              <div class="sc-notice sc-notice--good" role="status">
                <span>
                  <strong>Match concluded</strong> at tick {{ session.tick() }}.
                  @if (session.winner(); as w) { Winner: <strong>{{ w.name }}</strong>. }
                </span>
                <a class="sc-btn sc-btn--sm" [routerLink]="['/spectate', session.gameId()]" [queryParams]="{ replay: 1 }">Watch replay</a>
              </div>
            }
          }
          @if (session.controlError(); as e) {
            <div class="sc-notice sc-notice--error" role="alert"><span>{{ e }}</span></div>
          }
        }
      </ng-container>

      <app-event-bar hudBottom [source]="replayEvents()" />
    </app-hud-shell>
  `,
  styles: [
    `
      :host {
        display: block;
        position: absolute;
        inset: 0;
      }
      .map {
        padding: 6px;
        flex-shrink: 0;
      }
      .hint {
        padding: 4px 10px;
        border-radius: var(--rounded-pill);
        background: rgba(0, 0, 0, 0.7);
        font-size: var(--fs-micro);
        color: var(--sc-text-dim);
        text-align: center;
      }
      .sc-notice {
        max-width: 640px;
        align-items: center;
      }
    `,
  ],
})
export class SpectatorComponent implements OnDestroy {
  private readonly route = inject(ActivatedRoute);
  protected readonly session = inject(MatchSessionStore);
  protected readonly replay = inject(ReplayClientService);
  private readonly overlay = inject(OverlayStore);
  private readonly camera = inject(CameraStore);
  private readonly selection = inject(SelectionStore);

  /**
   * Galaxy radius in world units: the match's galaxy shape (`GameSummary.galaxy`),
   * 1000 (the small galaxy) until the summary arrives or for an older server.
   */
  protected readonly rMax = computed<number>(() => this.session.summary()?.galaxy?.rMax ?? 1000);
  /**
   * Seed handed to the galaxy view: empty (= draw nothing yet, fetch nothing)
   * until the match summary or a load error is known, so the view never fetches
   * a screenful of tiles for the placeholder seed first.
   */
  protected readonly galaxySeed = computed<string>(() =>
    this.session.summary() || this.session.loadError() || this.session.isReplay()
      ? this.session.seed()
      : '',
  );

  private readonly params = toSignal(
    this.route.paramMap.pipe(map((p) => p.get('gameId') ?? '')),
    { initialValue: this.route.snapshot.paramMap.get('gameId') ?? '' },
  );
  private readonly replayParam = toSignal(
    this.route.queryParamMap.pipe(map((q) => isOn(q.get('replay')))),
    { initialValue: isOn(this.route.snapshot.queryParamMap.get('replay')) },
  );

  protected readonly hasSelection = this.selection.hasSystemSelection;

  /** Replay: the public log up to the cursor, newest first (null = live store). */
  protected readonly replayEvents = computed<readonly PublicEvent[] | null>(() => {
    if (!this.session.isReplay()) return null;
    const tick = this.replay.currentTick();
    const log = this.session.replayLog();
    const out: PublicEvent[] = [];
    for (let i = log.length - 1; i >= 0 && out.length < EVENT_LOG_MAX; i--) {
      if (log[i].tick <= tick) out.push(log[i]);
    }
    return out;
  });

  /** Game the camera was last auto-framed for (frame once per match). */
  private framedFor = '';

  constructor() {
    // Route → session (also handles switching match / toggling replay in place).
    effect(() => {
      const gameId = this.params();
      const replay = this.replayParam();
      untracked(() => this.session.open(gameId, replay));
    });
    // First overlay of a match: dive from the galaxy to the claimed territory.
    effect(() => {
      const systems = this.overlay.allSystems();
      const gameId = this.session.gameId();
      if (!gameId || this.framedFor === gameId || systems.length === 0) return;
      untracked(() => {
        if (this.fit()) this.framedFor = gameId;
      });
    });
  }

  ngOnDestroy(): void {
    this.session.close();
  }

  /** Frame the active systems. Returns false when none carries a position yet. */
  protected fit(): boolean {
    const target = frameSystems(this.overlay.allSystems(), this.rMax());
    if (!target) return false;
    this.camera.jumpTo(target.x, target.y, target.z);
    return true;
  }
}

function isOn(v: string | null): boolean {
  return v !== null && v !== '0' && v !== 'false';
}
