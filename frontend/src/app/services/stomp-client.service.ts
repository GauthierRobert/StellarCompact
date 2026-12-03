import { Injectable, InjectionToken, OnDestroy, inject, signal } from '@angular/core';
import { HttpClient } from '@angular/common/http';
import { firstValueFrom } from 'rxjs';
import {
  Client,
  IMessage,
  ReconnectionTimeMode,
  StompConfig,
  StompSubscription,
} from '@stomp/stompjs';
import { EventsStore, normalizePublicEvent, normalizeTickEvent } from '../stores/events.store';
import type { PublicEvent } from '../stores/events.store';
import { OverlayStore, OverlayDelta, SystemOverlay, RouteOverlay } from '../stores/overlay.store';
import { FactionStore } from '../stores/faction.store';
import { CameraStore } from '../stores/camera.store';
import { AuthService } from './auth.service';

// ---------------------------------------------------------------------------
// Client factory token — allows tests to inject a mock STOMP client factory.
// ---------------------------------------------------------------------------

/**
 * Factory function type that creates a STOMP Client from config.
 * The default factory uses the real `@stomp/stompjs` Client.
 * Tests override this token to inject a mock without a real WebSocket.
 */
export type StompClientFactory = (config: StompConfig) => Client;

export const STOMP_CLIENT_FACTORY = new InjectionToken<StompClientFactory>('STOMP_CLIENT_FACTORY', {
  providedIn: 'root',
  factory: () => (config: StompConfig) => new Client(config),
});

/** First reconnect attempt delay; doubles per failure up to the max below. */
export const STOMP_RECONNECT_MIN_MS = 1000;
/** Ceiling for the exponential reconnect back-off. */
export const STOMP_RECONNECT_MAX_MS = 30000;
/** Give up on a handshake that has not completed after this long, then retry. */
const STOMP_CONNECT_TIMEOUT_MS = 10000;
/** Page size + page budget for the REST event back-fill after (re)connect. */
const EVENTS_BACKFILL_LIMIT = 1000;
const EVENTS_BACKFILL_MAX_PAGES = 3;

// ---------------------------------------------------------------------------
// WorldView (owner-only /user/queue/faction/{id}/view)
// ---------------------------------------------------------------------------

/**
 * Per-faction fog-filtered perception payload received over the owner-only
 * STOMP queue `/user/queue/faction/{factionId}/view`.
 *
 * The backend `WorldViewBuilder` applies fog-of-war before serialising; the
 * client never requests, computes, or renders another faction's hidden state.
 * Nothing in the UI reads individual fields yet, so the payload is held opaquely
 * (the server shape is `{ self, tick, ownSystems[], ownFleets[], neighbours[],
 * treaties[], reputations[], pendingOffers[], events[], inbox[] }`); consumers
 * must narrow before use.
 */
export interface WorldView {
  readonly tick: number;
  readonly [field: string]: unknown;
}

// ---------------------------------------------------------------------------
// Connection config
// ---------------------------------------------------------------------------

export interface StompConnectionConfig {
  /** Game ID to subscribe for. */
  readonly gameId: string;
  /**
   * Faction ID owned by this session, if any.
   * When set, the service subscribes to the owner-only WorldView queue.
   */
  readonly factionId?: string;
  /** WebSocket endpoint URL (defaults to `/ws`). */
  readonly brokerURL?: string;
  /**
   * JWT access token for an authenticated STOMP session. It travels in the
   * STOMP CONNECT frame (`Authorization: Bearer <jwt>`), never in the URL — the
   * server refuses `?access_token=` because URLs end up in logs and history.
   * Anonymous spectator connects omit this field; no token = no header.
   */
  readonly accessToken?: string;
}

// REST overlay response shape (E6-03 endpoint). On the wire `systemId` /
// `toSystemId` are JSON numbers and `bbox` is an object; ids are normalised to
// strings when mapped into the store. All fields are treated as untrusted.
export interface OverlayResyncDto {
  readonly gameId?: string;
  readonly asOfTick: number;
  readonly sinceTick?: number;
  readonly bbox?: unknown;
  readonly systems?: readonly OverlayResyncSystem[];
  readonly blockades?: readonly { systemId: string | number }[];
}

export interface OverlayResyncSystem {
  readonly systemId: string | number;
  /** Catalog star id (unsigned decimal string) — the join key to the star tiles. */
  readonly starId?: string | number;
  readonly x?: number;
  readonly y?: number;
  readonly owner?: string | null;
  readonly tint?: string | null;
  readonly contested?: boolean;
  /** Fleet handles (strings) — older builds sent `{ factionId, count }`. */
  readonly fleets?: readonly (string | { readonly factionId?: string; readonly count?: number })[];
  readonly routes?: readonly { readonly toSystemId: string | number }[];
}

interface EventsPageDto {
  readonly events?: readonly unknown[];
  readonly nextFromTick?: number;
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/**
 * Connection state exposed via signal for reactive UI.
 *  - connecting:   handshake in progress, OR the socket dropped and the client
 *                  is waiting out its back-off before the next attempt.
 *  - connected:    STOMP session established and topics subscribed.
 *  - error:        the broker rejected the session / the socket errored (the
 *                  client keeps retrying; the next state is `connecting`).
 *  - disconnected: not connected and not trying (never connected, or closed).
 */
export type StompConnectionState = 'disconnected' | 'connecting' | 'connected' | 'error';

/**
 * STOMP/WebSocket client service for Stellar Compact.
 *
 * Connects to `/ws`, subscribes to public topics (ticks / events / overlay) and,
 * when the session owns a faction, the owner-only WorldView queue.  All inbound
 * frames are validated then mapped to signal-store mutations — no Zone.js, no
 * manual change detection, fully zoneless-compatible.
 *
 * Reconnect flow:
 *   1. The `@stomp/stompjs` Client retries the transport with exponential
 *      back-off (1 s doubling to 30 s) and a handshake timeout; the handshake
 *      URL is rebuilt before every attempt so a refreshed JWT is picked up.
 *   2. `onConnect` re-establishes all STOMP subscriptions.
 *   3. The service then back-fills what the socket missed over REST: the
 *      overlay diff since the last tick it holds
 *      (`GET /api/galaxy/{gameId}/overlay?bbox=&sinceTick=`) and the public
 *      events from the last tick it saw (`GET /api/games/{gameId}/events`).
 *
 * The live `/overlay` topic is a thin pointer (`{ asOfTick, changedSystems[] }`
 * of system ids), not the per-system state — each pointer triggers a coalesced
 * REST overlay diff.
 */
@Injectable({ providedIn: 'root' })
export class StompClientService implements OnDestroy {
  private readonly eventsStore = inject(EventsStore);
  private readonly overlayStore = inject(OverlayStore);
  private readonly factionStore = inject(FactionStore);
  private readonly cameraStore = inject(CameraStore);
  private readonly http = inject(HttpClient);
  private readonly auth = inject(AuthService);
  private readonly clientFactory = inject(STOMP_CLIENT_FACTORY);

  // ---- signals ----

  /** Current STOMP connection state — reactive, zoneless-safe. */
  readonly connectionState = signal<StompConnectionState>('disconnected');

  /** Last WorldView received on the owner-only queue, or null. */
  readonly ownerWorldView = signal<WorldView | null>(null);

  // ---- private state ----

  private client: Client | null = null;
  private config: StompConnectionConfig | null = null;
  private subscriptions: StompSubscription[] = [];
  /** Overlay REST sync coalescing: one request in flight, one queued at most. */
  private overlaySyncInFlight = false;
  private overlaySyncQueued = false;
  /** Bumped on every connect/disconnect so late REST responses are discarded. */
  private session = 0;

  // ---- public API ----

  /**
   * Connect to the STOMP broker and start feeding signals.
   * Safe to call multiple times: if a client for the same game/faction is
   * already active (connected or still retrying) this is a no-op; any other
   * configuration replaces the current connection.
   */
  connect(config: StompConnectionConfig): void {
    if (
      this.client?.active &&
      this.config?.gameId === config.gameId &&
      this.config?.factionId === config.factionId
    ) {
      return;
    }
    if (this.client?.connected && this.config?.gameId === config.gameId) {
      return;
    }
    this.disconnectInternal();
    this.config = config;
    this.connectionState.set('connecting');

    const client = this.clientFactory({
      brokerURL: this.buildBrokerUrl(config),
      connectHeaders: this.buildConnectHeaders(config),
      // Exponential back-off: a fixed short delay hammers a struggling server
      // from every open tab at once.
      reconnectDelay: STOMP_RECONNECT_MIN_MS,
      maxReconnectDelay: STOMP_RECONNECT_MAX_MS,
      reconnectTimeMode: ReconnectionTimeMode.EXPONENTIAL,
      connectionTimeout: STOMP_CONNECT_TIMEOUT_MS,
      // Rebuild the URL before every (re)connect attempt so a token refreshed
      // (or expired and dropped) since the last attempt is honoured.
      beforeConnect: (c: Client) => {
        if (this.client === client && this.config) {
          c.brokerURL = this.buildBrokerUrl(this.config);
          c.connectHeaders = this.buildConnectHeaders(this.config);
        }
      },
      // Every callback is identity-guarded: a replaced client's late callbacks
      // (deactivation is asynchronous) must not touch the new session's state.
      onConnect: () => {
        if (this.client === client) this.onConnected();
      },
      onDisconnect: () => {
        if (this.client === client) this.connectionState.set('disconnected');
      },
      onStompError: () => {
        if (this.client === client) this.connectionState.set('error');
      },
      onWebSocketError: () => {
        if (this.client === client) this.connectionState.set('error');
      },
      // The socket dropped (server restart, network change, sleep). The client
      // schedules a retry by itself; reflect that instead of a stale
      // "connected" badge. Subscriptions die with the socket.
      onWebSocketClose: () => {
        if (this.client !== client) return;
        this.subscriptions = [];
        if (this.connectionState() !== 'error') {
          this.connectionState.set('connecting');
        }
      },
    });
    this.client = client;
    client.activate();
  }

  /**
   * Send a spectate bbox hint to the server so it can scope overlay deltas.
   * Optional (websocket-protocol.md). Only useful for a caller that also keeps
   * it current as the camera moves; this service does not send it by itself
   * because it keeps the overlay for the whole (bounded) active set.
   */
  sendSpectateBbox(
    gameId: string,
    bbox: { minX: number; minY: number; maxX: number; maxY: number },
  ): void {
    if (!this.client?.connected) return;
    this.client.publish({
      destination: `/app/games/${gameId}/spectate`,
      body: JSON.stringify(bbox),
    });
  }

  /** Gracefully disconnect and clean up subscriptions. */
  disconnect(): void {
    this.disconnectInternal();
  }

  ngOnDestroy(): void {
    this.disconnectInternal();
  }

  // ---- private helpers ----

  /**
   * Handshake URL: `?gameId=` only (websocket-protocol.md, "Handshake &
   * identity"). The URL never carries a credential or a claimed identity.
   */
  private buildBrokerUrl(config: StompConnectionConfig): string {
    const rawUrl = toWebSocketUrl(config.brokerURL ?? '/ws');
    return `${rawUrl}?gameId=${encodeURIComponent(config.gameId)}`;
  }

  /**
   * STOMP CONNECT headers: `Authorization: Bearer <jwt>` when a non-expired
   * token is available; none for an anonymous spectator. Rebuilt before every
   * (re)connect so a refreshed or expired token is honoured.
   */
  private buildConnectHeaders(config: StompConnectionConfig): Record<string, string> {
    const token = config.accessToken ?? (this.auth.isAuthenticated() ? this.auth.token() : null);
    return token ? { Authorization: `Bearer ${token}` } : {};
  }

  private onConnected(): void {
    this.connectionState.set('connected');
    this.resubscribe();
    // Back-fill whatever the socket missed while it was down (or, on the first
    // connect, everything before we joined).
    this.requestOverlaySync();
    void this.backfillEvents();
  }

  private resubscribe(): void {
    // Clear any stale subscriptions from the previous session.
    this.unsubscribeAll();
    const client = this.client;
    const config = this.config;
    if (!client || !config) return;
    const { gameId, factionId } = config;

    // Public tick heartbeat.
    this.subscriptions.push(
      client.subscribe(`/topic/games/${gameId}/ticks`, (msg: IMessage) => this.handleTick(msg)),
    );

    // Public event log.
    this.subscriptions.push(
      client.subscribe(`/topic/games/${gameId}/events`, (msg: IMessage) => this.handleEvent(msg)),
    );

    // Overlay change pointer (thin; detail fetched via REST).
    this.subscriptions.push(
      client.subscribe(`/topic/games/${gameId}/overlay`, (msg: IMessage) =>
        this.handleOverlayDelta(msg),
      ),
    );

    // Owner-only WorldView — skipped if this session has no owned faction.
    if (factionId) {
      this.subscriptions.push(
        client.subscribe(`/user/queue/faction/${factionId}/view`, (msg: IMessage) =>
          this.handleWorldView(msg),
        ),
      );
    }
  }

  private handleTick(msg: IMessage): void {
    const tick = normalizeTickEvent(parseJson(msg.body));
    if (tick) {
      this.eventsStore.applyTick(tick);
    }
  }

  private handleEvent(msg: IMessage): void {
    const event = normalizePublicEvent(parseJson(msg.body));
    if (event) {
      this.eventsStore.appendEvents([event]);
    }
  }

  /**
   * `/topic/games/{id}/overlay` carries `{ asOfTick, changedSystems[] }`.
   * Per the protocol `changedSystems` is a list of system IDS (a thin pointer):
   * the per-system state is then pulled over REST. A payload that already
   * carries full system/route objects (in-process demo, older builds) is
   * applied directly.
   */
  private handleOverlayDelta(msg: IMessage): void {
    const raw = parseJson(msg.body);
    if (typeof raw !== 'object' || raw === null) return;
    const r = raw as { asOfTick?: unknown; changedSystems?: unknown; changedRoutes?: unknown };
    if (typeof r.asOfTick !== 'number' || !Number.isFinite(r.asOfTick)) return;
    const systems = Array.isArray(r.changedSystems) ? r.changedSystems : [];
    const routes = Array.isArray(r.changedRoutes) ? r.changedRoutes : [];
    const rich =
      systems.every(isSystemOverlay) && routes.every(isRouteOverlay) && systems.length > 0;
    if (rich) {
      this.overlayStore.applyOverlayDelta({
        changedSystems: systems as SystemOverlay[],
        changedRoutes: routes as RouteOverlay[],
        asOfTick: r.asOfTick,
      });
      return;
    }
    if (r.asOfTick > this.overlayStore.asOfTick() || systems.length > 0) {
      this.requestOverlaySync();
    }
  }

  private handleWorldView(msg: IMessage): void {
    const raw = parseJson(msg.body);
    if (typeof raw !== 'object' || raw === null) return;
    const tick = (raw as { tick?: unknown }).tick;
    if (typeof tick !== 'number') return;
    this.ownerWorldView.set(raw as WorldView);
  }

  /**
   * Ask for an overlay REST sync. Coalesced: at most one request is in flight
   * and at most one more is queued behind it, however many pointers arrive
   * (bounded work under a burst of ticks / server back-pressure).
   */
  private requestOverlaySync(): void {
    if (this.overlaySyncInFlight) {
      this.overlaySyncQueued = true;
      return;
    }
    void this.syncOverlay();
  }

  /**
   * Fetch the overlay diff since the last tick the store holds and merge it.
   *
   * The bbox is the whole galaxy square: the overlay is the thin, bounded
   * active-system set (never the catalog), and a camera-scoped diff would leave
   * regions the user later pans to permanently stale (their changes having
   * been skipped while off-screen).
   */
  private async syncOverlay(): Promise<void> {
    const config = this.config;
    if (!config) return;
    const session = this.session;
    const { gameId } = config;
    const sinceTick = this.overlayStore.asOfTick();
    const r = this.cameraStore.rMax();
    const bboxParam = `${-r},${-r},${r},${r}`;
    const url = `/api/galaxy/${encodeURIComponent(gameId)}/overlay?bbox=${encodeURIComponent(bboxParam)}&sinceTick=${sinceTick}`;

    this.overlaySyncInFlight = true;
    try {
      const dto = await firstValueFrom(this.http.get<OverlayResyncDto>(url));
      if (session === this.session && isOverlayDto(dto)) {
        this.applyOverlayDto(dto);
      }
    } catch {
      // Best-effort: the next overlay pointer (or reconnect) retries with the
      // same sinceTick, so nothing is lost — only delayed.
    } finally {
      this.overlaySyncInFlight = false;
      if (this.overlaySyncQueued && session === this.session) {
        this.overlaySyncQueued = false;
        void this.syncOverlay();
      }
    }
  }

  private applyOverlayDto(dto: OverlayResyncDto): void {
    const delta = mapResyncDtoToOverlayDelta(dto);
    // A changed system reports its CURRENT routes; any route we hold from that
    // system that is no longer listed has gone — soft-delete it.
    const changedFrom = new Set(delta.changedSystems.map((s) => s.systemId));
    const liveIds = new Set(delta.changedRoutes.map((rt) => rt.routeId));
    const retired: RouteOverlay[] = [];
    for (const rt of this.overlayStore.allRoutes()) {
      if (rt.active && changedFrom.has(rt.fromSystemId) && !liveIds.has(rt.routeId)) {
        retired.push({ ...rt, active: false, asOfTick: delta.asOfTick });
      }
    }
    this.overlayStore.applyOverlayDelta({
      ...delta,
      changedRoutes: [...delta.changedRoutes, ...retired],
    });
    this.syncFactionsFromOverlay(dto);
  }

  /**
   * The public live stream carries no faction roster; derive the display-only
   * bits the map needs (ownership tint from the overlay `tint`, system count
   * from the overlay ownership) so territories/standings colour correctly.
   * Only writes when a value actually changed (no signal churn per tick).
   */
  private syncFactionsFromOverlay(dto: OverlayResyncDto): void {
    const tints = new Map<string, string>();
    for (const s of dto.systems ?? []) {
      if (typeof s.owner === 'string' && typeof s.tint === 'string' && HEX_COLOUR.test(s.tint)) {
        tints.set(s.owner, s.tint);
      }
    }
    const counts = new Map<string, number>();
    for (const s of this.overlayStore.allSystems()) {
      if (s.ownerFactionId !== null) {
        counts.set(s.ownerFactionId, (counts.get(s.ownerFactionId) ?? 0) + 1);
      }
    }
    const ids = new Set<string>([...tints.keys(), ...counts.keys()]);
    for (const f of this.factionStore.factions()) ids.add(f.factionId);
    for (const factionId of ids) {
      const existing = this.factionStore.getById(factionId);
      const colour = tints.get(factionId) ?? existing?.colour;
      const systemCount = counts.get(factionId) ?? 0;
      if (existing && existing.colour === colour && existing.systemCount === systemCount) {
        continue;
      }
      this.factionStore.patchFaction({
        factionId,
        systemCount,
        ...(colour !== undefined ? { colour } : {}),
      });
    }
  }

  /**
   * Back-fill public events over REST from the last tick we saw (inclusive —
   * the store de-duplicates). Events are the public record and must not be
   * lost across a reconnect; the page budget bounds the work.
   */
  private async backfillEvents(): Promise<void> {
    const config = this.config;
    if (!config) return;
    const session = this.session;
    let fromTick = this.eventsStore.latestTick()?.tick ?? this.lastEventTick();
    for (let page = 0; page < EVENTS_BACKFILL_MAX_PAGES; page++) {
      const url =
        `/api/games/${encodeURIComponent(config.gameId)}/events` +
        `?fromTick=${fromTick}&limit=${EVENTS_BACKFILL_LIMIT}`;
      let dto: EventsPageDto;
      try {
        dto = await firstValueFrom(this.http.get<EventsPageDto>(url));
      } catch {
        return; // best-effort; live events keep flowing
      }
      if (session !== this.session || typeof dto !== 'object' || dto === null) return;
      const events: PublicEvent[] = [];
      for (const raw of Array.isArray(dto.events) ? dto.events : []) {
        const e = normalizePublicEvent(raw);
        if (e) events.push(e);
      }
      this.eventsStore.appendEvents(events);
      const next = dto.nextFromTick;
      if (typeof next !== 'number' || next < 0 || next <= fromTick) return;
      fromTick = next;
    }
  }

  private lastEventTick(): number {
    const events = this.eventsStore.events();
    return events.length > 0 ? events[events.length - 1].tick : 0;
  }

  private unsubscribeAll(): void {
    for (const sub of this.subscriptions) {
      try {
        sub.unsubscribe();
      } catch {
        // Ignore — connection may already be gone.
      }
    }
    this.subscriptions = [];
  }

  private disconnectInternal(): void {
    this.session++;
    this.overlaySyncQueued = false;
    this.unsubscribeAll();
    const client = this.client;
    this.client = null;
    if (client) {
      try {
        // deactivate() is async in the real client; never leave it unhandled.
        void Promise.resolve(client.deactivate()).catch(() => undefined);
      } catch {
        // Ignore.
      }
    }
    this.config = null;
    this.connectionState.set('disconnected');
    this.ownerWorldView.set(null);
  }
}

// ---------------------------------------------------------------------------
// Mapping helpers
// ---------------------------------------------------------------------------

const HEX_COLOUR = /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;

/** JSON.parse that yields undefined instead of throwing on a malformed frame. */
function parseJson(body: string): unknown {
  try {
    return JSON.parse(body);
  } catch {
    return undefined;
  }
}

/**
 * `@stomp/stompjs` hands `brokerURL` straight to `new WebSocket()`. Resolve a
 * relative endpoint (`/ws`) against the page origin and map http(s) → ws(s) so
 * it also works on browsers/polyfills that reject scheme-less socket URLs, and
 * so an https page always upgrades to wss.
 */
export function toWebSocketUrl(url: string): string {
  if (/^wss?:\/\//i.test(url)) return url;
  if (typeof location === 'undefined' || !location.host) return url;
  try {
    const abs = new URL(url, location.href);
    abs.protocol = abs.protocol === 'https:' ? 'wss:' : 'ws:';
    return abs.toString();
  } catch {
    return url;
  }
}

function isOverlayDto(v: unknown): v is OverlayResyncDto {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { asOfTick?: unknown }).asOfTick === 'number'
  );
}

function isSystemOverlay(v: unknown): v is SystemOverlay {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { systemId?: unknown }).systemId === 'string' &&
    typeof (v as { battle?: unknown }).battle === 'boolean'
  );
}

function isRouteOverlay(v: unknown): v is RouteOverlay {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { routeId?: unknown }).routeId === 'string' &&
    typeof (v as { fromSystemId?: unknown }).fromSystemId === 'string' &&
    typeof (v as { toSystemId?: unknown }).toSystemId === 'string'
  );
}

/**
 * Map the REST overlay DTO (E6-03 shape) into the store's `OverlayDelta`
 * format so the same `applyOverlayDelta` path handles every source.
 * Wire ids are numbers; the store keys by string.
 */
export function mapResyncDtoToOverlayDelta(dto: OverlayResyncDto): OverlayDelta {
  const blockadedIds = new Set((dto.blockades ?? []).map((b) => String(b.systemId)));
  const changedSystems: SystemOverlay[] = [];
  const changedRoutes: RouteOverlay[] = [];

  for (const s of dto.systems ?? []) {
    if (s === null || typeof s !== 'object' || s.systemId === undefined || s.systemId === null) {
      continue;
    }
    const systemId = String(s.systemId);
    const owner = typeof s.owner === 'string' && s.owner.length > 0 ? s.owner : null;
    const contested = s.contested === true;
    const fleets = Array.isArray(s.fleets) ? s.fleets : [];
    const hasFleet = fleets.some((f) => (typeof f === 'string' ? true : (f?.count ?? 0) > 0));
    // A JSON number above 2^53 has already lost precision: only a string joins.
    const starId = typeof s.starId === 'string' && /^\d{1,20}$/.test(s.starId) ? s.starId : undefined;
    changedSystems.push({
      systemId,
      ...(starId !== undefined ? { starId } : {}),
      ...(typeof s.x === 'number' &&
      typeof s.y === 'number' &&
      Number.isFinite(s.x) &&
      Number.isFinite(s.y)
        ? { x: s.x, y: s.y }
        : {}),
      fleets: fleets
        .map((f) => (typeof f === 'string' ? f : (f?.factionId ?? '')))
        .filter((f) => f.length > 0 && f.length <= 64),
      ownerFactionId: owner,
      activityLevel: hasFleet ? 1 : 0,
      blockaded: blockadedIds.has(systemId),
      battle: contested,
      asOfTick: dto.asOfTick,
    });
    for (const rt of Array.isArray(s.routes) ? s.routes : []) {
      if (rt === null || typeof rt !== 'object' || rt.toSystemId === undefined) continue;
      const to = String(rt.toSystemId);
      changedRoutes.push({
        // Undirected lane: both endpoints report it, so key on the sorted pair.
        routeId: systemId < to ? `${systemId}~${to}` : `${to}~${systemId}`,
        fromSystemId: systemId,
        toSystemId: to,
        ownerFactionId: owner ?? '',
        kind: contested ? 'contested' : 'trade',
        active: true,
        asOfTick: dto.asOfTick,
      });
    }
  }

  return { changedSystems, changedRoutes, asOfTick: dto.asOfTick };
}
