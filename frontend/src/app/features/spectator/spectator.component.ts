import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  OnInit,
  computed,
  inject,
  signal,
} from '@angular/core';
import { CommonModule } from '@angular/common';
import { ActivatedRoute, Router } from '@angular/router';
import { GalaxyComponent } from '../galaxy/galaxy.component';
import { EventsStore, eventKey, type PublicEvent } from '../../stores/events.store';
import { eventCategory, eventLabel } from '../../stores/event-format';
import { FactionStore, type FactionSnapshot } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { StompClientService } from '../../services/stomp-client.service';
import {
  MatchRestClientService,
  type LeaderboardEntry,
} from '../../services/match-rest-client.service';
import { ReplayClientService } from '../../services/replay-client.service';
import { MatchPickerComponent } from './match-picker.component';

/** Most event rows kept in the timeline DOM (the store itself caps at 500). */
const TIMELINE_MAX_ROWS = 200;

/**
 * Spectator view — "AI as sport" mode (E7-06).
 *
 * Layout:
 *   - Galaxy renderer (<app-galaxy>) fills the viewport as the base layer.
 *   - Left panel: scrolling public event timeline (newest-first).
 *   - Right panel: leaderboard standings + victory-progress.
 *   - Top bar: game status + tick counter.
 *
 * Data sources:
 *   - STOMP public topics (ticks / events / overlay) via StompClientService.
 *     No owner faction => NO subscription to /user/queue/faction/{id}/view.
 *   - REST leaderboard polled after each tick heartbeat.
 *   - EventsStore (fed by STOMP) drives the event timeline signal.
 *   - FactionStore (fed by STOMP tick payloads) drives the standings.
 *
 * Constraints:
 *   - Display-only; never mutates game state.
 *   - Never requests or renders hidden faction state.
 *   - Standalone, signals, zoneless.
 */
@Component({
  selector: 'app-spectator',
  changeDetection: ChangeDetectionStrategy.OnPush,
  standalone: true,
  imports: [CommonModule, GalaxyComponent, MatchPickerComponent],
  template: `
    <div class="spectator-root">
      <!-- Base layer: galaxy renderer -->
      <app-galaxy class="galaxy-layer" [seed]="seed()" [rMax]="rMax()" />

      <!-- Top bar -->
      <div class="spec-top-bar">
        <h1 class="spec-title">SPECTATING</h1>
        <span class="spec-game-id" [title]="gameId()">{{ gameId() }}</span>
        <span class="spec-status" [class]="'spec-status--' + statusClass()">
          {{ status() }}
        </span>
        @if (latestTick(); as t) {
          <span class="spec-tick">T{{ t.tick }}</span>
        }
        @if (!replayMode()) {
          <span class="spec-conn" role="status" [class]="'spec-conn--' + connectionState()">
            {{ connectionLabel() }}
          </span>
        }
        <!-- Match-picker toggle (E11-08) -->
        <button
          type="button"
          class="spec-matches-btn"
          [class.spec-matches-btn--open]="matchPickerOpen()"
          aria-haspopup="dialog"
          aria-controls="spec-match-picker"
          [attr.aria-expanded]="matchPickerOpen()"
          (click)="toggleMatchPicker()"
        >
          Matches
        </button>
      </div>

      <!-- Data problems are said out loud, never swallowed -->
      @if (notice(); as n) {
        <div class="spec-notice" role="alert">{{ n }}</div>
      }

      <!-- Match-picker dropdown panel (E11-08) -->
      @if (matchPickerOpen()) {
        <div class="spec-match-picker-anchor" id="spec-match-picker">
          <app-match-picker [activeGameId]="gameId()" (matchSelected)="onMatchSelected($event)" />
        </div>
      }

      <!-- Left panel: event timeline -->
      <div class="spec-events-panel">
        <h2 class="spec-panel-header">Public Events</h2>
        <div
          class="spec-events-list"
          role="log"
          aria-live="polite"
          aria-label="Public event timeline"
        >
          @for (evt of spectatorEvents(); track evtKey(evt)) {
            <div class="spec-event-row" [class]="'spec-event-row--' + evtClass(evt)">
              <span class="spec-event-tick">T{{ evt.tick }}</span>
              <span class="spec-event-label">{{ evtLabel(evt) }}</span>
            </div>
          } @empty {
            <div class="spec-events-empty">Waiting for events...</div>
          }
        </div>
      </div>

      <!-- Right panel: leaderboard + victory progress -->
      <div class="spec-right-panel">
        <h2 class="spec-panel-header">Standings</h2>
        <div class="spec-leaderboard" role="list" aria-label="Faction standings">
          @if (leaderboardEntries().length > 0) {
            @for (entry of leaderboardEntries(); track entry.factionId) {
              <div class="spec-lb-row" role="listitem">
                <span class="spec-lb-rank">#{{ entry.rank }}</span>
                <span
                  class="spec-lb-swatch"
                  [style.background]="factionColour(entry.factionId)"
                  aria-hidden="true"
                ></span>
                <span class="spec-lb-name" [title]="entry.factionId">
                  {{ factionName(entry.factionId) }}
                </span>
                <span class="spec-lb-score">{{ entry.score | number: '1.0-0' }}</span>
              </div>
            }
          } @else {
            @for (f of factionStandings(); track f.factionId) {
              <div class="spec-lb-row spec-lb-row--live" role="listitem">
                <span class="spec-lb-rank">{{ factionRank(f) }}</span>
                <span
                  class="spec-lb-swatch"
                  [style.background]="f.colour"
                  aria-hidden="true"
                ></span>
                <span
                  class="spec-lb-name"
                  [class.spec-lb-name--elim]="f.eliminated"
                  [title]="f.factionId"
                >
                  {{ f.name }}
                </span>
                <span class="spec-lb-systems">{{ f.systemCount }} sys</span>
              </div>
            }
          }
        </div>

        <!-- Replay mode badge -->
        @if (replayMode()) {
          <div class="spec-replay-badge">REPLAY</div>
        }

        <!-- Victory progress bars -->
        @if (factionStandings().length > 0) {
          <div class="spec-victory-section">
            <div class="spec-panel-subheader">Victory Progress</div>
            @for (f of factionStandings(); track f.factionId) {
              <div class="spec-vp-row" [title]="f.factionId">
                <span class="spec-vp-name">{{ f.name }}</span>
                <div
                  class="spec-vp-bar-track"
                  role="progressbar"
                  aria-valuemin="0"
                  aria-valuemax="100"
                  [attr.aria-valuenow]="victoryProgressPct(f) | number: '1.0-0'"
                  [attr.aria-label]="f.name + ' share of controlled systems'"
                >
                  <div
                    class="spec-vp-bar-fill"
                    [style.width]="victoryProgressPct(f) + '%'"
                    [style.background]="f.colour"
                  ></div>
                </div>
                <span class="spec-vp-pct">{{ victoryProgressPct(f) | number: '1.0-0' }}%</span>
              </div>
            }
          </div>
        }
      </div>

      <!-- Replay scrub/seek bar (only in replay mode) -->
      @if (replayMode() && replayActive()) {
        <div class="spec-replay-bar" role="group" aria-label="Replay controls">
          <button
            type="button"
            class="spec-replay-btn"
            aria-label="Step back one tick"
            (click)="onStepBack()"
          >
            <span aria-hidden="true">⏮</span>
          </button>
          <button
            type="button"
            class="spec-replay-btn spec-replay-btn--play"
            [attr.aria-label]="replayPlaying() ? 'Pause' : 'Play'"
            (click)="onTogglePlay()"
          >
            <span aria-hidden="true">{{ replayPlaying() ? '⏸' : '▶' }}</span>
          </button>
          <button
            type="button"
            class="spec-replay-btn"
            aria-label="Step forward one tick"
            (click)="onStepForward()"
          >
            <span aria-hidden="true">⏭</span>
          </button>
          <input
            type="range"
            class="spec-replay-scrub"
            aria-label="Seek to tick"
            [min]="replayFirstTick()"
            [max]="replayLastTick()"
            [value]="replayTick()"
            [attr.aria-valuetext]="'Tick ' + replayTick() + ' of ' + replayLastTick()"
            (input)="onScrub($event)"
          />
          <span class="spec-replay-tick"> T{{ replayTick() }} / {{ replayLastTick() }} </span>
        </div>
      }
    </div>
  `,
  styles: [
    `
      :host {
        display: block;
        position: relative;
        width: 100%;
        height: 100%;
        font-family: 'Courier New', monospace;
      }
      .spectator-root {
        position: relative;
        width: 100%;
        height: 100%;
        overflow: hidden;
        background: #000308;
      }
      .galaxy-layer {
        position: absolute;
        inset: 0;
      }
      .spec-top-bar {
        position: absolute;
        top: 0;
        left: 0;
        right: 0;
        z-index: 20;
        display: flex;
        align-items: center;
        gap: 12px;
        padding: 6px 14px;
        background: rgba(0, 3, 10, 0.85);
        border-bottom: 1px solid rgba(80, 180, 255, 0.18);
        font-size: 11px;
        color: #b0d8f0;
      }
      .spec-notice {
        position: absolute;
        top: 44px;
        left: 50%;
        transform: translateX(-50%);
        z-index: 35;
        max-width: min(520px, calc(100% - 520px));
        padding: 6px 12px;
        font-size: 11px;
        color: #ffd9a0;
        background: rgba(0, 3, 10, 0.92);
        border: 1px solid rgba(240, 160, 96, 0.55);
        border-radius: 3px;
      }
      .spec-title {
        margin: 0;
        font-weight: 400;
        font-size: 10px;
        letter-spacing: 2px;
        text-transform: uppercase;
        color: rgba(80, 180, 255, 0.55);
      }
      .spec-game-id {
        max-width: 120px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        color: rgba(80, 180, 255, 0.75);
        font-size: 10px;
      }
      .spec-status {
        padding: 1px 6px;
        border-radius: 2px;
        font-size: 9px;
        letter-spacing: 1px;
        border: 1px solid transparent;
      }
      .spec-status--running {
        color: #4ad6a0;
        border-color: rgba(74, 214, 160, 0.4);
      }
      .spec-status--paused {
        color: #f0a060;
        border-color: rgba(240, 160, 96, 0.4);
      }
      .spec-status--concluded {
        color: #ffd700;
        border-color: rgba(255, 215, 0, 0.4);
      }
      .spec-status--other {
        color: #b0d8f0;
        border-color: rgba(80, 180, 255, 0.2);
      }
      .spec-tick {
        margin-left: auto;
        font-variant-numeric: tabular-nums;
        color: rgba(80, 180, 255, 0.6);
        font-size: 10px;
      }
      .spec-conn {
        font-size: 9px;
        letter-spacing: 1px;
      }
      .spec-conn--connected {
        color: #4ad6a0;
      }
      .spec-conn--connecting {
        color: #f0a060;
      }
      .spec-conn--error {
        color: #f06060;
      }
      .spec-conn--disconnected {
        color: rgba(80, 180, 255, 0.35);
      }
      .spec-panel-header {
        margin: 0;
        font-weight: 400;
        font-size: 9px;
        letter-spacing: 2px;
        text-transform: uppercase;
        color: rgba(80, 180, 255, 0.5);
        padding: 8px 10px 4px;
        border-bottom: 1px solid rgba(80, 180, 255, 0.1);
      }
      .spec-panel-subheader {
        font-size: 8px;
        letter-spacing: 1.5px;
        text-transform: uppercase;
        color: rgba(80, 180, 255, 0.4);
        padding: 8px 10px 3px;
      }
      .spec-events-panel {
        position: absolute;
        top: 38px;
        left: 0;
        width: 260px;
        bottom: 0;
        z-index: 10;
        background: rgba(0, 3, 10, 0.78);
        border-right: 1px solid rgba(80, 180, 255, 0.12);
        display: flex;
        flex-direction: column;
        overflow: hidden;
      }
      .spec-events-list {
        flex: 1;
        overflow-y: auto;
        overflow-x: hidden;
        padding: 4px 0;
        scrollbar-width: thin;
        scrollbar-color: rgba(80, 180, 255, 0.2) transparent;
      }
      .spec-event-row {
        display: flex;
        align-items: baseline;
        gap: 6px;
        padding: 3px 10px;
        font-size: 10px;
        border-bottom: 1px solid rgba(80, 180, 255, 0.04);
      }
      .spec-event-tick {
        font-size: 9px;
        color: rgba(80, 180, 255, 0.4);
        flex-shrink: 0;
        min-width: 32px;
        font-variant-numeric: tabular-nums;
      }
      .spec-event-label {
        flex: 1;
      }
      .spec-event-row--war {
        color: #f06060;
      }
      .spec-event-row--treaty {
        color: #4ad6a0;
      }
      .spec-event-row--battle {
        color: #f0a060;
      }
      .spec-event-row--capture {
        color: #a0c0f0;
      }
      .spec-event-row--route {
        color: rgba(80, 180, 255, 0.8);
      }
      .spec-event-row--victory {
        color: #ffd700;
      }
      .spec-event-row--elim {
        color: #c060c0;
      }
      .spec-event-row--default {
        color: #b0d8f0;
      }
      .spec-events-empty {
        padding: 16px 10px;
        font-size: 10px;
        color: rgba(80, 180, 255, 0.3);
        font-style: italic;
      }
      .spec-right-panel {
        position: absolute;
        top: 38px;
        right: 0;
        width: 220px;
        bottom: 0;
        z-index: 10;
        background: rgba(0, 3, 10, 0.78);
        border-left: 1px solid rgba(80, 180, 255, 0.12);
        display: flex;
        flex-direction: column;
        overflow: hidden;
      }
      .spec-leaderboard {
        padding: 4px 0;
      }
      .spec-lb-row {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 4px 10px;
        font-size: 10px;
        color: #b0d8f0;
      }
      .spec-lb-rank {
        font-size: 9px;
        color: rgba(80, 180, 255, 0.5);
        min-width: 22px;
      }
      .spec-lb-swatch {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        flex-shrink: 0;
      }
      .spec-lb-name {
        flex: 1;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .spec-lb-name--elim {
        opacity: 0.45;
        text-decoration: line-through;
      }
      .spec-lb-score,
      .spec-lb-systems {
        font-size: 9px;
        color: rgba(80, 180, 255, 0.6);
        font-variant-numeric: tabular-nums;
      }
      .spec-victory-section {
        border-top: 1px solid rgba(80, 180, 255, 0.1);
        padding-bottom: 8px;
      }
      .spec-vp-row {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 3px 10px;
        font-size: 9px;
        color: rgba(80, 180, 255, 0.7);
      }
      .spec-vp-name {
        min-width: 60px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .spec-vp-bar-track {
        flex: 1;
        height: 4px;
        background: rgba(80, 180, 255, 0.1);
        border-radius: 2px;
        overflow: hidden;
      }
      .spec-vp-bar-fill {
        height: 100%;
        border-radius: 2px;
        transition: width 0.4s ease;
        min-width: 2px;
      }
      @media (prefers-reduced-motion: reduce) {
        .spec-vp-bar-fill,
        .spec-matches-btn {
          transition: none;
        }
      }
      .spec-matches-btn:focus-visible,
      .spec-replay-btn:focus-visible,
      .spec-replay-scrub:focus-visible {
        outline: 2px solid #ffffff;
        outline-offset: 2px;
      }
      .spec-vp-pct {
        min-width: 28px;
        text-align: right;
        font-variant-numeric: tabular-nums;
      }
      .spec-replay-badge {
        margin: 6px 10px;
        align-self: flex-start;
        padding: 2px 8px;
        font-size: 9px;
        letter-spacing: 2px;
        color: #ffd700;
        border: 1px solid rgba(255, 215, 0, 0.4);
        border-radius: 2px;
      }
      .spec-replay-bar {
        position: absolute;
        left: 270px;
        right: 230px;
        bottom: 12px;
        z-index: 30;
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 8px 14px;
        background: rgba(0, 3, 10, 0.9);
        border: 1px solid rgba(80, 180, 255, 0.25);
        border-radius: 6px;
        color: #b0d8f0;
      }
      .spec-replay-btn {
        background: rgba(80, 180, 255, 0.12);
        color: #b0d8f0;
        line-height: 1;
        border: 1px solid rgba(80, 180, 255, 0.3);
        border-radius: 3px;
        width: 28px;
        height: 24px;
        font-size: 12px;
        cursor: pointer;
      }
      .spec-replay-btn--play {
        width: 34px;
        color: #4ad6a0;
      }
      .spec-replay-scrub {
        flex: 1;
        accent-color: #4ad6a0;
        cursor: pointer;
      }
      .spec-replay-tick {
        font-size: 10px;
        font-variant-numeric: tabular-nums;
        min-width: 70px;
        text-align: right;
        color: rgba(80, 180, 255, 0.8);
      }
      /* Match-picker toggle button (E11-08) */
      .spec-matches-btn {
        margin-left: 8px;
        padding: 2px 9px;
        font-family: 'Courier New', monospace;
        font-size: 9px;
        letter-spacing: 0.5px;
        color: rgba(80, 180, 255, 0.75);
        background: rgba(80, 180, 255, 0.08);
        border: 1px solid rgba(80, 180, 255, 0.25);
        border-radius: 3px;
        cursor: pointer;
        transition:
          background 0.1s,
          border-color 0.1s;
        flex-shrink: 0;
      }
      .spec-matches-btn:hover {
        background: rgba(80, 180, 255, 0.15);
        border-color: rgba(80, 180, 255, 0.45);
      }
      .spec-matches-btn--open {
        background: rgba(80, 180, 255, 0.18);
        border-color: rgba(80, 180, 255, 0.55);
        color: #b0d8f0;
      }
      /* Floating anchor for the match-picker dropdown (E11-08) */
      .spec-match-picker-anchor {
        position: absolute;
        top: 36px; /* just below the top bar */
        right: 8px;
        z-index: 40;
        filter: drop-shadow(0 4px 16px rgba(0, 3, 12, 0.85));
      }
    `,
  ],
})
export class SpectatorComponent implements OnInit, OnDestroy {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly eventsStore = inject(EventsStore);
  private readonly factionStore = inject(FactionStore);
  private readonly stompClient = inject(StompClientService);
  private readonly matchRest = inject(MatchRestClientService);
  private readonly replay = inject(ReplayClientService);
  private readonly overlayStore = inject(OverlayStore);

  // ---- route params ----
  readonly gameId = signal<string>('');
  /**
   * Galaxy seed for the tile endpoint — the match's own `gameSeed` once the
   * summary (live) or manifest (replay) has loaded. Until then the renderer is
   * given the placeholder seed; it refetches when the real one arrives.
   */
  readonly seed = computed<string>(() => {
    const s = this.replayMode()
      ? this.replay.manifest()?.gameSeed
      : this.matchRest.gameSummary()?.gameSeed;
    return s === undefined || s === null || s === '' ? '1' : String(s);
  });
  readonly rMax = signal<number>(1000);

  // ---- match picker (E11-08) ----

  /**
   * Whether the match-picker dropdown is open.  Toggled by the "Matches" button
   * in the top bar; automatically closed when a match is selected.
   */
  readonly matchPickerOpen = signal<boolean>(false);

  /**
   * Replay mode (E9-02): when the route has {@code ?replay} (or {@code ?replay=1}) the view is
   * driven by the server-side deterministic replay instead of the live STOMP stream. The same
   * stores/signals are fed, so the render is identical to live; the scrub bar lets the
   * spectator seek/play/pause/step through the archived match.
   */
  readonly replayMode = signal<boolean>(false);

  // ---- replay-driven signals (read straight from the replay service) ----
  readonly replayActive = this.replay.active;
  readonly replayPlaying = this.replay.playing;
  readonly replayTick = this.replay.currentTick;
  readonly replayFirstTick = this.replay.firstTick;
  readonly replayLastTick = this.replay.lastTick;

  // ---- derived signals ----

  /** All events newest-first for the event timeline (up to 200). */
  readonly spectatorEvents = computed<readonly PublicEvent[]>(() =>
    this.eventsStore.newest(TIMELINE_MAX_ROWS),
  );

  /** Latest tick event for the top-bar tick counter. */
  readonly latestTick = this.eventsStore.latestTick;

  /** Factions sorted by systemCount descending (live from faction store). */
  readonly factionStandings = this.factionStore.factions;

  /**
   * Leaderboard entries. In replay mode the source is the replay frame's leaderboard (fed by
   * the {@link ReplayClientService}); live mode reads the polled REST leaderboard. Both are the
   * same {@code LeaderboardResponse} shape, so the standings render identically.
   */
  readonly leaderboardEntries = computed<readonly LeaderboardEntry[]>(() => {
    const lb = this.replayMode() ? this.replay.leaderboard() : this.matchRest.leaderboard();
    return lb?.entries ?? [];
  });

  /** STOMP connection state string. */
  readonly connectionState = this.stompClient.connectionState;

  /** Human wording for the socket state (the raw enum is not user language). */
  readonly connectionLabel = computed<string>(() => {
    switch (this.connectionState()) {
      case 'connected':
        return 'LIVE';
      case 'connecting':
        return 'CONNECTING…';
      case 'error':
        return 'CONNECTION ERROR — RETRYING';
      default:
        return 'OFFLINE';
    }
  });

  /**
   * The one user-facing problem to show right now, or null. REST/replay
   * failures used to be swallowed, leaving a silently stale or empty screen.
   */
  readonly notice = computed<string | null>(() => {
    if (!this.gameId()) {
      return 'No match selected.';
    }
    if (this.replayMode()) {
      return this.replay.error();
    }
    switch (this.matchRest.loadError()) {
      case 'not-found':
        return 'This match does not exist (it may have been archived).';
      case 'unreachable':
        return 'Cannot reach the game server. Showing the last known state; retrying…';
      default:
        return null;
    }
  });

  /**
   * Match status: the replay frame's status in replay mode; live, the newer of
   * the tick heartbeat (pushed every tick) and the polled REST summary.
   */
  readonly status = computed<string>(() => {
    if (this.replayMode()) {
      return this.replay.status();
    }
    const s = this.matchRest.gameSummary();
    const t = this.eventsStore.latestTick();
    if (t && t.status && (!s || t.tick >= s.tick)) {
      return t.status;
    }
    return s?.status ?? '-';
  });

  readonly statusClass = computed<string>(() => {
    const s = this.status().toLowerCase();
    if (s === 'running') return 'running';
    if (s === 'paused') return 'paused';
    if (s === 'concluded' || s === 'archived') return 'concluded';
    return 'other';
  });

  // ---- lifecycle ----

  ngOnInit(): void {
    const gameId = this.route.snapshot.paramMap.get('gameId') ?? '';
    this.gameId.set(gameId);

    if (!gameId) return;

    // Start from a clean slate: the stores are app-wide singletons and may
    // still hold another match (or the offline demo) from a previous route.
    this._resetStores();

    // Replay mode is opt-in via the route query param ?replay (or ?replay=1).
    const replayParam = this.route.snapshot.queryParamMap.get('replay');
    const isReplay = replayParam !== null && replayParam !== '0' && replayParam !== 'false';
    this.replayMode.set(isReplay);

    if (isReplay) {
      // Driven by the deterministic server-side replay, NOT the live socket. Loading the
      // manifest seeks the first tick, which feeds the same stores the live path feeds.
      void this.replay.load(gameId);
      return;
    }

    // Live mode: connect STOMP public topics only; omit factionId => spectator-only.
    this.stompClient.connect({ gameId });

    // Fetch initial REST data.
    void this.matchRest.fetchGameSummary(gameId);
    void this.matchRest.fetchLeaderboard(gameId);

    this._startLeaderboardPolling(gameId);
  }

  ngOnDestroy(): void {
    this._stopLeaderboardPolling();
    if (this.replayMode()) {
      this.replay.reset();
    } else {
      this.stompClient.disconnect();
      this.matchRest.reset();
    }
    this._resetStores();
  }

  /** Clear every per-match store this view feeds. */
  private _resetStores(): void {
    this.eventsStore.reset();
    this.factionStore.reset();
    this.overlayStore.reset();
  }

  // ---- replay controls (scrub/seek/play) ----

  /** Seek to the tick the scrub slider was dragged to. */
  onScrub(event: Event): void {
    const value = Number((event.target as HTMLInputElement).value);
    this.replay.pause();
    void this.replay.seek(value);
  }

  onStepForward(): void {
    this.replay.pause();
    void this.replay.stepForward();
  }

  onStepBack(): void {
    this.replay.pause();
    void this.replay.stepBack();
  }

  onTogglePlay(): void {
    this.replay.toggle();
  }

  // ---- match picker (E11-08) ----

  /** Toggle the match-picker dropdown open/closed. */
  toggleMatchPicker(): void {
    this.matchPickerOpen.update((open) => !open);
  }

  /**
   * Handle a match selection from the picker panel.
   *
   * In replay mode, navigate to the selected game's spectate route with
   * {@code ?replay} so the replay client is re-loaded.  In live mode, perform
   * an in-page switch: disconnect STOMP from the old game, reset stores, then
   * reconnect and re-poll REST for the new gameId so the spectator view updates
   * without a full page reload.
   *
   * Also navigates the URL so the address bar reflects the new gameId and
   * the user can bookmark or share the link.
   */
  onMatchSelected(gameId: string): void {
    this.matchPickerOpen.set(false);

    if (this.replayMode()) {
      void this.router.navigate(['/spectate', gameId], {
        queryParams: { replay: '1' },
      });
      return;
    }

    // Tear down the current live session.
    this._stopLeaderboardPolling();
    this.stompClient.disconnect();
    this.matchRest.reset();
    this._resetStores();
    this._lastPolledTick = -1;

    // Point at the new game.
    this.gameId.set(gameId);

    // Update the browser URL so the address bar reflects the switch.
    void this.router.navigate(['/spectate', gameId], { replaceUrl: true });

    // Re-establish live data streams.
    this.stompClient.connect({ gameId });
    void this.matchRest.fetchGameSummary(gameId);
    void this.matchRest.fetchLeaderboard(gameId);
    this._startLeaderboardPolling(gameId);
  }

  // ---- leaderboard polling ----

  private _lastPolledTick = -1;
  private _pollInterval: ReturnType<typeof setInterval> | null = null;

  private _startLeaderboardPolling(gameId: string): void {
    // Refresh every 5 s; also detect tick advancement.
    this._stopLeaderboardPolling();
    this._pollInterval = setInterval(() => {
      const tick = this.eventsStore.latestTick();
      // Poll when the match advanced — or when the last read failed / nothing
      // has loaded yet, so the view recovers by itself once the server is back.
      const stale = this.matchRest.loadError() !== null || this.matchRest.gameSummary() === null;
      if ((tick && tick.tick !== this._lastPolledTick) || stale) {
        this._lastPolledTick = tick?.tick ?? -1;
        void this.matchRest.fetchLeaderboard(gameId);
        void this.matchRest.fetchGameSummary(gameId);
      }
    }, 5000);
  }

  private _stopLeaderboardPolling(): void {
    if (this._pollInterval !== null) {
      clearInterval(this._pollInterval);
      this._pollInterval = null;
    }
  }

  // ---- display helpers ----

  evtKey(e: PublicEvent): string {
    return eventKey(e);
  }

  evtClass(e: PublicEvent): string {
    return eventCategory(e);
  }

  evtLabel(e: PublicEvent): string {
    return eventLabel(e, (id) => this.factionName(id));
  }

  factionColour(factionId: string): string {
    return this.factionStore.getById(factionId)?.colour ?? '#888888';
  }

  factionName(factionId: string): string {
    return this.factionStore.getById(factionId)?.name ?? factionId;
  }

  factionRank(f: FactionSnapshot): string {
    const idx = this.factionStandings().findIndex((s) => s.factionId === f.factionId);
    return `#${idx + 1}`;
  }

  /**
   * Victory progress as a percentage of total system share.
   * Display-only proxy; the engine is authoritative on win conditions.
   */
  victoryProgressPct(f: FactionSnapshot): number {
    const total = this.factionStore.totalSystems();
    if (total === 0) return 0;
    return Math.min(100, (f.systemCount / total) * 100);
  }
}
