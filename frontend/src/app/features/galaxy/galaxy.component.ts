import {
  AfterViewInit,
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  NgZone,
  OnDestroy,
  effect,
  inject,
  input,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import {
  CameraStore,
  CAMERA_BASE,
  FactionStore,
  OverlayStore,
  SelectionStore,
  type RouteOverlay,
  type SelectedSystemInfo,
  type SystemOverlay,
  type ZoomAnchor,
} from '../../stores';
import { ViewSettingsStore } from '../../stores/view-settings.store';
import { DemoModeService } from '../../services/demo-mode.service';
import { systemName } from '../../util/system-names';
import { TileManager, viewKey, type LayeredScene } from './tile-manager';
import { CanvasDrawLayer, proceduralPlanets } from './canvas-draw-layer';
import { WebglDrawLayer } from './webgl-draw-layer';
import {
  activateStars,
  buildFogReveals,
  buildOverlayMarks,
  buildOverlayRoutes,
  positionIndex,
  buildTerritories,
  hexToRgb01,
  indexStarsBySystemId,
} from './overlay-layer';
import { toRenderObject, toSelectedObject } from './interstellar-objects';
import {
  buildVisibleSectors,
  sectorBounds,
  sectorColRow,
  sectorDesignation,
  sectorId,
  sectorName,
  type SectorNode,
} from './sectors';
import {
  SPECTRAL_ORDER,
  activeSystemIdOf,
  type GalaxyDrawLayer,
  type RenderAggregate,
  type RenderFog,
  type RenderObject,
  type RenderOverlayMark,
  type RenderRoute,
  type RenderScene,
  type RenderSectors,
  type RenderStar,
  type RenderTerritory,
  type ViewTransform,
} from './render-model';
import type { SelectedObjectInfo, SelectedSectorInfo } from '../../stores/selection.store';

/**
 * Galaxy view — WebGL2 instanced renderer (E8-01), Canvas2D fallback (E7-02).
 *
 * Responsibilities (all the framework-touching glue; NO drawing maths live here):
 *   - own the <canvas>, drive a requestAnimationFrame loop OUTSIDE Angular's
 *     change detection (zoneless: NgZone.runOutsideAngular) reading signals
 *     directly each frame;
 *   - translate pointer drag -> camera.applyPanDelta, wheel -> camera.zoomTo,
 *     dblclick -> camera.jumpTo, resize/dpr -> camera.setViewport;
 *   - each frame call camera.stepFrame(dt, anchor) then build a ViewTransform
 *     from the store's w2s + scale;
 *   - fetch LOD tiles via TileService keyed by camera.visibleBbox + levelF, map
 *     them into the decoupled RenderScene, and hand scene+transform to a
 *     GalaxyDrawLayer.
 *
 * Draw backend selection: prefer the WebGL2 instanced point-sprite layer (one
 * draw call for the whole visible star field, 10^5-10^6 instances); fall back to
 * the Canvas2D layer when a WebGL2 context cannot be created. Both implement the
 * SAME GalaxyDrawLayer contract, so the component code below is identical for
 * either backend. If neither can render, a fallback message is shown.
 *
 * The camera store is the single source of truth for pan/zoom; this component
 * only feeds it input events and reads its computed transforms.
 */
@Component({
  selector: 'app-galaxy',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `<canvas
      #canvas
      class="galaxy-canvas"
      tabindex="0"
      role="application"
      aria-roledescription="map"
      aria-label="Galaxy map. Drag or use the arrow keys to pan, plus and minus to zoom, zero to reset the view."
      (pointerdown)="onPointerDown($event)"
      (pointermove)="onPointerMove($event)"
      (pointerup)="onPointerUp($event)"
      (pointercancel)="onPointerCancel($event)"
      (wheel)="onWheel($event)"
      (dblclick)="onDblClick($event)"
      (keydown)="onKeyDown($event)"
    ></canvas>
    @if (hoveredSectorLabel(); as lbl) {
      <div class="sector-tooltip" [style.left.px]="lbl.x" [style.top.px]="lbl.y">
        <span class="sector-tooltip-name">{{ lbl.name }}</span>
        <span class="sector-tooltip-desig">{{ lbl.desig }}</span>
      </div>
    }
    @if (unsupported()) {
      <div class="galaxy-fallback" role="alert">
        Galaxy view unavailable: this browser cannot create a WebGL2 or 2D canvas context.
      </div>
    } @else if (contextLost()) {
      <div class="galaxy-fallback" role="status">
        Graphics context lost. Restoring the galaxy view…
      </div>
    }
    @if (tileError()) {
      <div class="galaxy-notice" role="status">Star data is unavailable. Retrying…</div>
    }`,
  styles: [
    `
      :host {
        display: block;
        position: absolute;
        inset: 0;
        background: #000;
      }
      .galaxy-canvas {
        display: block;
        width: 100%;
        height: 100%;
        touch-action: none;
        cursor: grab;
      }
      .galaxy-canvas:active {
        cursor: grabbing;
      }
      .galaxy-canvas:focus-visible {
        outline: 2px solid rgba(255, 255, 255, 0.85);
        outline-offset: -2px;
      }
      .galaxy-notice {
        position: absolute;
        left: 50%;
        bottom: 72px;
        transform: translateX(-50%);
        z-index: 6;
        padding: 6px 12px;
        border: 1px solid rgba(255, 255, 255, 0.3);
        border-radius: 4px;
        background: rgba(0, 0, 0, 0.82);
        color: var(--sc-warn);
        font: 13px/1.3 var(--din-body);
        pointer-events: none;
      }
      .galaxy-fallback {
        position: absolute;
        inset: 0;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 2rem;
        text-align: center;
        color: var(--sc-text-dim);
        font: 14px/1.5 var(--din-body);
        pointer-events: none;
      }
      .sector-tooltip {
        position: absolute;
        z-index: 5;
        pointer-events: none;
        display: flex;
        flex-direction: column;
        gap: 1px;
        padding: 4px 8px;
        background: var(--sc-panel);
        border: 1px solid var(--sc-border-bright);
        border-radius: 4px;
        backdrop-filter: blur(4px);
        -webkit-backdrop-filter: blur(4px);
        transform: translateZ(0);
        white-space: nowrap;
      }
      .sector-tooltip-name {
        font: 600 13px/1.2 var(--din-body);
        letter-spacing: 0.5px;
        color: var(--sc-text);
      }
      .sector-tooltip-desig {
        font: 500 12px/1 var(--din-body);
        letter-spacing: 1.5px;
        text-transform: uppercase;
        color: var(--sc-text-dim);
      }
    `,
  ],
})
export class GalaxyComponent implements AfterViewInit, OnDestroy {
  /** Galaxy seed for the tile endpoint. Defaults to the PoC seed. */
  readonly seed = input<string>('1');
  /** Galaxy radius in world units (matches backend GalaxyConstants.R_MAX). */
  readonly rMax = input<number>(1000);

  private readonly canvasRef = viewChild.required<ElementRef<HTMLCanvasElement>>('canvas');

  private readonly camera = inject(CameraStore);
  private readonly overlay = inject(OverlayStore);
  private readonly factions = inject(FactionStore);
  private readonly settings = inject(ViewSettingsStore);
  private readonly selection = inject(SelectionStore);
  private readonly demo = inject(DemoModeService);
  private readonly tileManager = inject(TileManager);
  private readonly zone = inject(NgZone);

  private draw: GalaxyDrawLayer | null = null;
  /** True when no draw backend (WebGL2 nor Canvas2D) could be created. */
  readonly unsupported = signal(false);
  /** Which backend is active — exposed for diagnostics/tests. */
  readonly backend = signal<'webgl2' | 'canvas2d' | 'none'>('none');
  /**
   * The hovered sector's name + atlas designation + cursor-anchored screen
   * position, shown as a floating label while the sector grid is on. Null when
   * not hovering a sector (or the grid is off). Backend-agnostic (works for both
   * the WebGL and Canvas renderers) since it is a DOM overlay.
   */
  readonly hoveredSectorLabel = signal<{
    name: string;
    desig: string;
    x: number;
    y: number;
  } | null>(null);
  /** True between a WebGL context loss and its restoration. */
  readonly contextLost = signal(false);
  /** True while visible star tiles are failing to load (a retry is pending). */
  readonly tileError = signal(false);
  private rafId = 0;
  private lastFrame = 0;
  private running = false;
  /** A frame is already scheduled with requestAnimationFrame. */
  private frameQueued = false;
  /** Time origin so the float32 shader clock keeps sub-ms precision. */
  private timeOrigin = 0;
  /** Frozen clock value used when the user prefers reduced motion. */
  private frozenTime = 0;
  /** `prefers-reduced-motion: reduce` — ambient animation is disabled. */
  private reducedMotion = false;
  private motionQuery: MediaQueryList | null = null;
  private readonly onMotionChange = (e: MediaQueryListEvent): void => {
    this.reducedMotion = e.matches;
    this.requestFrame();
  };
  /** devicePixelRatio watcher (browser zoom / dragging between monitors). */
  private dprQuery: MediaQueryList | null = null;
  private readonly onDprChange = (): void => {
    this.syncViewport();
    this.watchDpr();
  };

  // pointer drag state
  private dragging = false;
  private lastX = 0;
  private lastY = 0;
  private lastT = 0;
  // click vs drag discrimination (for system selection on a tap)
  private downX = 0;
  private downY = 0;
  private downT = 0;
  private moved = 0;
  private dragPointerId = -1;

  // touch pointers currently down (pinch-zoom) and the previous pinch sample
  private readonly touches = new Map<number, { x: number; y: number }>();
  private pinchDist = 0;
  private pinchMid = { x: 0, y: 0 };

  // pending zoom anchor (consumed by stepFrame while easing)
  private anchor: ZoomAnchor | null = null;

  // resolved render-input from the most recent tile fetch
  private sceneStars: readonly RenderStar[] = [];
  /** Memo of {@link joinedStars}: the tile stars stamped with their live system. */
  private joinedMemo: {
    stars: readonly RenderStar[];
    systems: readonly SystemOverlay[];
    value: readonly RenderStar[];
  } | null = null;
  private sceneAggregates: readonly RenderAggregate[] = [];

  // sector grid hover (only tracked while the grid overlay is enabled)
  private hoveredSectorId: string | null = null;
  // last pointer position (CSS px, canvas-relative) for hover hit-testing
  private hoverX = 0;
  private hoverY = 0;

  // tile-fetch throttling: refetch only when the visible address set changes
  private lastFetchKey = '';
  /** Inputs the fetch key was last derived from (skip the maths when idle). */
  private fetchKeyCam: unknown = null;
  private fetchKeyViewport: unknown = null;
  private fetchKeySeed = '';
  private fetchKeyRmax = 0;
  /** Monotonic assemble ids: results older than the last applied are dropped. */
  private fetchSeq = 0;
  private appliedFetchSeq = 0;
  private fetchRetryTimer: ReturnType<typeof setTimeout> | null = null;
  private fetchRetryDelayMs = TILE_RETRY_MIN_MS;

  // Per-frame scene parts memoised on their input identities, so an idle or
  // merely-panning frame allocates nothing for layers whose inputs are unchanged.
  private overlayMemo: {
    systems: unknown;
    routes: unknown;
    stars: unknown;
    factions: unknown;
    flags: number;
    value: ReturnType<GalaxyComponent['computeOverlay']>;
  } | null = null;
  private objectsMemo: {
    bbox: unknown;
    objects: unknown;
    selectedId: string | null;
    value: readonly RenderObject[];
  } | null = null;
  private sectorsMemo: {
    bbox: unknown;
    systems: unknown;
    factions: unknown;
    selectedId: string | null;
    hoveredId: string | null;
    rMax: number;
    value: RenderSectors;
  } | null = null;
  private transformMemo: {
    cam: unknown;
    viewport: unknown;
    origin: unknown;
    value: ViewTransform;
  } | null = null;

  /**
   * Wake the on-demand render loop whenever anything the scene is built from
   * changes: the camera (also moved externally, e.g. by the minimap), the live
   * overlay, faction colours, view toggles, the selection, or the inputs. The
   * frame itself reads the stores directly; this effect only schedules it.
   */
  private readonly wake = effect(() => {
    this.camera.state();
    this.camera.viewport();
    this.overlay.allSystems();
    this.overlay.activeRoutes();
    this.factions.factions();
    this.settings.fogOfWar();
    this.settings.showRoutes();
    this.settings.showTerritories();
    this.settings.showConflict();
    this.settings.showObjects();
    this.settings.showSectors();
    this.selection.selectedObject();
    this.selection.selectedSector();
    this.demo.enabled();
    this.seed();
    const rMax = this.rMax();
    untracked(() => {
      this.camera.setRMax(rMax);
      this.requestFrame();
    });
  });

  private resizeObserver: ResizeObserver | null = null;

  ngAfterViewInit(): void {
    const canvas = this.canvasRef().nativeElement;
    // Camera wiring is independent of the draw backend; set it up first so the
    // store is correct even when no renderer is available.
    this.camera.setRMax(this.rMax());

    this.draw = this.createDrawLayer(canvas);
    if (!this.draw) {
      this.unsupported.set(true);
      this.backend.set('none');
      return;
    }
    if (this.draw instanceof WebglDrawLayer) {
      this.draw.onContextStateChange = (lost) => {
        this.contextLost.set(lost);
        if (!lost) {
          // Fresh context: backing-store size + every buffer must be redone.
          this.syncViewport(true);
        }
        this.requestFrame();
      };
    }
    if (typeof matchMedia === 'function') {
      this.motionQuery = matchMedia('(prefers-reduced-motion: reduce)');
      this.reducedMotion = this.motionQuery.matches;
      this.motionQuery.addEventListener?.('change', this.onMotionChange);
    }
    this.syncViewport();
    this.watchDpr();

    // Observe element size for responsive resize (zoneless-friendly).
    if (typeof ResizeObserver !== 'undefined') {
      this.resizeObserver = new ResizeObserver(() => this.syncViewport());
      this.resizeObserver.observe(canvas);
    }

    // RAF loop runs outside Angular so it never triggers change detection.
    this.zone.runOutsideAngular(() => {
      this.running = true;
      this.lastFrame = typeof performance !== 'undefined' ? performance.now() : 0;
      this.timeOrigin = this.lastFrame;
      this.requestFrame();
    });
  }

  /**
   * Select a draw backend: prefer the WebGL2 instanced layer, fall back to
   * Canvas2D, and return null if neither can be created (caller shows the
   * fallback message). Both honour the same GalaxyDrawLayer contract.
   */
  private createDrawLayer(canvas: HTMLCanvasElement): GalaxyDrawLayer | null {
    try {
      const layer = new WebglDrawLayer(canvas);
      this.backend.set('webgl2');
      return layer;
    } catch {
      // WebGL2 context creation/compile failed — degrade gracefully.
    }
    const ctx = canvas.getContext('2d');
    if (ctx) {
      this.backend.set('canvas2d');
      return new CanvasDrawLayer(canvas);
    }
    return null;
  }

  ngOnDestroy(): void {
    this.running = false;
    this.frameQueued = false;
    if (this.rafId && typeof cancelAnimationFrame !== 'undefined') {
      cancelAnimationFrame(this.rafId);
    }
    if (this.fetchRetryTimer !== null) {
      clearTimeout(this.fetchRetryTimer);
      this.fetchRetryTimer = null;
    }
    // Invalidate any assemble still in flight and abort its HTTP requests.
    this.fetchSeq++;
    this.appliedFetchSeq = this.fetchSeq;
    this.tileManager.cancelPending();
    this.motionQuery?.removeEventListener?.('change', this.onMotionChange);
    this.motionQuery = null;
    this.dprQuery?.removeEventListener?.('change', this.onDprChange);
    this.dprQuery = null;
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.draw?.dispose();
    this.draw = null;
    this.sceneStars = [];
    this.sceneAggregates = [];
    this.overlayMemo = null;
    this.objectsMemo = null;
    this.sectorsMemo = null;
    this.transformMemo = null;
  }

  // --- viewport / dpr ---

  /**
   * Match the canvas backing store to its CSS box × devicePixelRatio. No-op when
   * nothing changed (assigning canvas.width clears the canvas, so an unguarded
   * resync would flash). After a real resize the frame is redrawn synchronously
   * — a ResizeObserver callback runs after this frame's rAF callbacks, so
   * deferring the redraw would present one blank frame.
   */
  private syncViewport(force = false): void {
    const canvas = this.canvasRef().nativeElement;
    const dpr = Math.min(typeof devicePixelRatio !== 'undefined' ? devicePixelRatio : 1, 2);
    const cssWidth = canvas.clientWidth || canvas.width || 800;
    const cssHeight = canvas.clientHeight || canvas.height || 600;
    const widthPx = Math.max(1, Math.round(cssWidth * dpr));
    const heightPx = Math.max(1, Math.round(cssHeight * dpr));
    const vp = this.camera.viewport();
    const sameViewport = vp.cssWidth === cssWidth && vp.cssHeight === cssHeight && vp.dpr === dpr;
    const sameBacking = canvas.width === widthPx && canvas.height === heightPx;
    if (sameViewport && sameBacking && !force) {
      return;
    }
    if (!sameViewport) {
      this.camera.setViewport({ cssWidth, cssHeight, dpr });
    }
    if (!sameBacking) {
      canvas.width = widthPx;
      canvas.height = heightPx;
    }
    this.draw?.resize(widthPx, heightPx, dpr);
    if (this.running) {
      // Redraw now (see above) rather than on the next animation frame.
      this.renderFrame(typeof performance !== 'undefined' ? performance.now() : this.lastFrame);
    }
  }

  /**
   * Re-arm a one-shot media query that fires when devicePixelRatio changes
   * (browser zoom, moving the window between displays). A ResizeObserver does
   * not fire for that when the CSS box is unchanged.
   */
  private watchDpr(): void {
    this.dprQuery?.removeEventListener?.('change', this.onDprChange);
    this.dprQuery = null;
    if (typeof matchMedia !== 'function' || typeof devicePixelRatio === 'undefined') {
      return;
    }
    this.dprQuery = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
    this.dprQuery.addEventListener?.('change', this.onDprChange);
  }

  // --- pointer / wheel input -> camera store mutators ---

  onPointerDown(e: PointerEvent): void {
    // One pointer drives the camera: ignore secondary touches and non-primary
    // mouse buttons (they would otherwise corrupt the drag deltas).
    if (e.pointerType === 'mouse' && e.button > 0) {
      return;
    }
    if (e.pointerType === 'touch') {
      this.touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
      if (this.touches.size === 2) {
        // Second finger down: the gesture becomes a pinch (never a tap).
        this.dragging = false;
        this.moved = Infinity;
        this.pinchDist = this.touchSpread();
        this.pinchMid = this.touchMid();
        this.camera.resetMomentum();
        this.requestFrame();
        return;
      }
      if (this.touches.size > 2) {
        return;
      }
    } else if (e.isPrimary === false) {
      return;
    }
    this.dragging = true;
    this.dragPointerId = e.pointerId;
    this.lastX = e.clientX;
    this.lastY = e.clientY;
    this.lastT = e.timeStamp;
    this.downX = e.clientX;
    this.downY = e.clientY;
    this.downT = e.timeStamp;
    this.moved = 0;
    this.camera.resetMomentum();
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
    this.requestFrame();
  }

  onPointerMove(e: PointerEvent): void {
    // Track the pointer for sector-hover highlighting even when not dragging,
    // but only do the work while the sector grid overlay is actually enabled.
    const rect = this.canvasRef().nativeElement.getBoundingClientRect();
    this.hoverX = e.clientX - rect.left;
    this.hoverY = e.clientY - rect.top;
    if (e.pointerType === 'touch' && this.touches.has(e.pointerId)) {
      this.touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (this.touches.size >= 2) {
        this.applyPinch(rect, e.timeStamp);
        return;
      }
    }
    if (!this.dragging) {
      if (this.settings.showSectors()) {
        this.updateHoveredSector();
      } else if (this.hoveredSectorLabel() !== null) {
        this.hoveredSectorId = null;
        this.hoveredSectorLabel.set(null);
      }
      return;
    }
    if (e.pointerId !== this.dragPointerId) {
      return;
    }
    // While dragging, suppress the hover label (panning, not inspecting).
    if (this.hoveredSectorLabel() !== null) {
      this.hoveredSectorLabel.set(null);
    }
    const dt = Math.max(1, e.timeStamp - this.lastT) / 1000;
    const dx = e.clientX - this.lastX;
    const dy = e.clientY - this.lastY;
    this.moved += Math.abs(dx) + Math.abs(dy);
    this.camera.applyPanDelta(dx, dy, dt);
    this.lastX = e.clientX;
    this.lastY = e.clientY;
    this.lastT = e.timeStamp;
  }

  onPointerUp(e: PointerEvent): void {
    if (this.endTouch(e)) {
      return;
    }
    if (!this.dragging || e.pointerId !== this.dragPointerId) {
      return;
    }
    this.dragging = false;
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
    // A short, low-movement press is a tap → select the system under it.
    const heldMs = e.timeStamp - this.downT;
    if (this.moved < 6 && heldMs < 400) {
      this.handleSelectTap(e);
    }
    this.requestFrame();
  }

  /** A cancelled gesture (OS took the pointer) ends the drag WITHOUT a tap. */
  onPointerCancel(e: PointerEvent): void {
    this.touches.delete(e.pointerId);
    this.pinchDist = 0;
    if (e.pointerId !== this.dragPointerId) {
      return;
    }
    this.dragging = false;
    this.camera.resetMomentum();
    this.requestFrame();
  }

  /** Distance between the two active touches (CSS px). */
  private touchSpread(): number {
    const [a, b] = [...this.touches.values()];
    return a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0;
  }

  /** Midpoint of the two active touches (client px). */
  private touchMid(): { x: number; y: number } {
    const [a, b] = [...this.touches.values()];
    return a && b ? { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 } : { x: 0, y: 0 };
  }

  /**
   * Two-finger pinch: zoom about the fingers' midpoint by the change in their
   * spread, and pan by the midpoint's travel. Uses only the camera store's
   * public mutators (the zoom maths stays in the store).
   */
  private applyPinch(rect: DOMRect, timeStamp: number): void {
    const spread = this.touchSpread();
    const mid = this.touchMid();
    if (this.pinchDist > 0 && spread > 0) {
      const dz = Math.log(spread / this.pinchDist) / Math.log(CAMERA_BASE);
      const dt = Math.max(1, timeStamp - this.lastT) / 1000;
      this.camera.applyPanDelta(mid.x - this.pinchMid.x, mid.y - this.pinchMid.y, dt);
      this.camera.resetMomentum();
      if (Math.abs(dz) > 1e-4) {
        this.anchor = this.camera.zoomTo(mid.x - rect.left, mid.y - rect.top, dz);
      }
    }
    this.pinchDist = spread;
    this.pinchMid = mid;
    this.lastT = timeStamp;
    this.requestFrame();
  }

  /**
   * Bookkeeping for a lifted touch. Returns true when the lift was part of a
   * pinch (so it must not be treated as a tap / drag end). When one finger
   * remains it seamlessly takes over as a one-finger pan.
   */
  private endTouch(e: PointerEvent): boolean {
    if (e.pointerType !== 'touch' || !this.touches.has(e.pointerId)) {
      return false;
    }
    const wasPinch = this.touches.size >= 2;
    this.touches.delete(e.pointerId);
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
    if (!wasPinch) {
      return false;
    }
    this.pinchDist = 0;
    const rest = [...this.touches.entries()][0];
    if (rest && this.touches.size === 1) {
      this.dragging = true;
      this.dragPointerId = rest[0];
      this.lastX = rest[1].x;
      this.lastY = rest[1].y;
      this.lastT = e.timeStamp;
      this.moved = Infinity;
    }
    this.requestFrame();
    return true;
  }

  /**
   * Keyboard navigation for the map (the canvas is focusable): arrows pan,
   * +/- zoom about the centre, 0/Home recentres at galaxy scale, Escape clears
   * the selection. Mirrors the pointer gestures so the view is operable without
   * a mouse.
   */
  onKeyDown(e: KeyboardEvent): void {
    if (e.ctrlKey || e.metaKey || e.altKey) {
      return;
    }
    const st = this.camera.state();
    const stepWorld = KEY_PAN_PX / Math.max(this.camera.scaleT(), 1e-9);
    const { cssWidth, cssHeight } = this.camera.viewport();
    switch (e.key) {
      case 'ArrowLeft':
        this.camera.jumpTo(st.tx - stepWorld, st.ty, st.tz);
        break;
      case 'ArrowRight':
        this.camera.jumpTo(st.tx + stepWorld, st.ty, st.tz);
        break;
      case 'ArrowUp':
        this.camera.jumpTo(st.tx, st.ty - stepWorld, st.tz);
        break;
      case 'ArrowDown':
        this.camera.jumpTo(st.tx, st.ty + stepWorld, st.tz);
        break;
      case '+':
      case '=':
        this.anchor = this.camera.zoomTo(cssWidth / 2, cssHeight / 2, KEY_ZOOM_STEP);
        break;
      case '-':
      case '_':
        this.anchor = this.camera.zoomTo(cssWidth / 2, cssHeight / 2, -KEY_ZOOM_STEP);
        break;
      case '0':
      case 'Home':
        this.anchor = null;
        this.camera.jumpTo(0, 0, 0);
        break;
      case 'Escape':
        this.selection.clearSelection();
        break;
      default:
        return;
    }
    e.preventDefault();
    this.camera.resetMomentum();
    this.requestFrame();
  }

  /**
   * Tap-to-select: pick the nearest active (promoted) system within a small
   * screen radius and push it to the SelectionStore so the detail panel opens.
   * Tapping empty space clears the selection. Fog-correct: only systems present
   * in the (server/demo-fed) overlay are selectable.
   */
  private handleSelectTap(e: PointerEvent): void {
    const rect = this.canvasRef().nativeElement.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;

    // Priority 1: a discrete interstellar object (nebula, black hole, …).
    const obj = this.hitObject(sx, sy);
    if (obj) {
      this.selection.selectObject(obj);
      return;
    }

    // Priority 2: an active (promoted) star → system detail panel.
    const w2s = this.camera.w2s();
    let best: RenderStar | null = null;
    let bestD = 26 * 26; // screen px hit radius (squared)
    for (const st of this.joinedStars()) {
      if (activeSystemIdOf(st) === null) {
        continue;
      }
      const px = w2s.x(st.x);
      const py = w2s.y(st.y);
      const d = (px - sx) ** 2 + (py - sy) ** 2;
      if (d < bestD) {
        bestD = d;
        best = st;
      }
    }
    if (best) {
      this.selection.selectSystem(this.toSelectedSystem(best));
      return;
    }
    // No loaded tile star under the tap: fall back to the overlay's own system
    // positions, so a live system is selectable at any zoom.
    let bestSys: SystemOverlay | null = null;
    for (const sys of this.overlay.allSystems()) {
      if (sys.x === undefined || sys.y === undefined) {
        continue;
      }
      const d = (w2s.x(sys.x) - sx) ** 2 + (w2s.y(sys.y) - sy) ** 2;
      if (d < bestD) {
        bestD = d;
        bestSys = sys;
      }
    }
    if (bestSys) {
      this.selection.selectSystem({
        systemId: bestSys.systemId,
        name: systemName(bestSys.systemId),
        ownerFactionId: bestSys.ownerFactionId,
        starClass: '',
        planets: [],
        blockaded: bestSys.blockaded,
        battle: bestSys.battle,
      });
      return;
    }

    // Priority 3: when the sector grid is on, an empty tap selects the sector.
    if (this.settings.showSectors()) {
      const sector = this.hitSector(sx, sy);
      if (sector) {
        this.selection.selectSector(sector);
        return;
      }
    }

    // Otherwise clear the selection.
    this.selection.clearSelection();
  }

  /**
   * Hit-test the interstellar objects under a screen point (CSS px). Returns the
   * nearest object whose drawn disk contains the point, as a ready-to-display
   * {@link SelectedObjectInfo}, or null. Objects are large landmarks so the hit
   * radius is their world radius (with a small floor for the compact kinds).
   */
  private hitObject(sx: number, sy: number): SelectedObjectInfo | null {
    const objects = this.demo.objects();
    if (objects.length === 0) {
      return null;
    }
    const w2s = this.camera.w2s();
    const scale = this.camera.scale();
    let best: (typeof objects)[number] | null = null;
    let bestD = Infinity;
    for (const o of objects) {
      const px = w2s.x(o.x);
      const py = w2s.y(o.y);
      const hitR = Math.max(16, o.r * scale * 0.85);
      const d = (px - sx) ** 2 + (py - sy) ** 2;
      if (d <= hitR * hitR && d < bestD) {
        bestD = d;
        best = o;
      }
    }
    return best ? toSelectedObject(best) : null;
  }

  /**
   * Build a summary of the sector under a screen point (CSS px): how many active
   * systems + interstellar objects fall inside it, the per-faction control
   * breakdown, and a sample of named systems. Bounded by the in-sector entities.
   */
  private hitSector(sx: number, sy: number): SelectedSectorInfo | null {
    const s2w = this.camera.s2w();
    const wx = s2w.x(sx);
    const wy = s2w.y(sy);
    const rMax = this.rMax();
    const cr = sectorColRow(wx, wy, rMax);
    if (!cr) {
      return null;
    }
    const { cx, cy, half } = sectorBounds(cr.col, cr.row, rMax);
    const inside = (x: number, y: number) =>
      x >= cx - half && x < cx + half && y >= cy - half && y < cy + half;

    const ownerCount = new Map<string, number>();
    const systemNames: string[] = [];
    for (const sys of this.demo.worldSystems()) {
      if (!inside(sys.x, sys.y)) {
        continue;
      }
      systemNames.push(sys.name);
      const owner = this.overlay.getSystem(String(sys.id))?.ownerFactionId ?? null;
      if (owner) {
        ownerCount.set(owner, (ownerCount.get(owner) ?? 0) + 1);
      }
    }
    let objectCount = 0;
    for (const o of this.demo.objects()) {
      if (inside(o.x, o.y)) {
        objectCount++;
      }
    }
    const owners = [...ownerCount.entries()]
      .map(([factionId, count]) => ({ factionId, count }))
      .sort((a, b) => b.count - a.count);
    return {
      sectorId: sectorId(cr.col, cr.row),
      name: `${sectorName(cr.col, cr.row)} (${sectorDesignation(cr.col, cr.row)})`,
      systemCount: systemNames.length,
      objectCount,
      owners,
      systems: systemNames.slice(0, 8),
    };
  }

  /** Recompute which sector the pointer is over (for the hover highlight). */
  private updateHoveredSector(): void {
    const s2w = this.camera.s2w();
    const wx = s2w.x(this.hoverX);
    const wy = s2w.y(this.hoverY);
    const cr = sectorColRow(wx, wy, this.rMax());
    const nextId = cr ? sectorId(cr.col, cr.row) : null;
    if (nextId !== this.hoveredSectorId) {
      this.hoveredSectorId = nextId;
      this.requestFrame(); // hover highlight is drawn by the renderer
    }
    if (cr) {
      this.hoveredSectorLabel.set({
        name: sectorName(cr.col, cr.row),
        desig: sectorDesignation(cr.col, cr.row),
        x: this.hoverX + 14,
        y: this.hoverY + 14,
      });
    } else if (this.hoveredSectorLabel() !== null) {
      this.hoveredSectorLabel.set(null);
    }
  }

  /** Compose a SelectedSystemInfo for a tapped active star (display-only). */
  private toSelectedSystem(star: RenderStar): SelectedSystemInfo {
    const idStr = activeSystemIdOf(star) ?? '';
    const ov = this.overlay.getSystem(idStr);
    const demoSys = this.demo.systemById(idStr);
    const name = demoSys?.name ?? systemName(idStr);
    // Planet rows are synthesised ONLY for the scripted demo world. A live
    // system's planets come from the server (GET /api/galaxy/{seed}/system/{id})
    // in the live inspector — never invented here.
    const planets = (demoSys ? proceduralPlanets(star) : []).map((_, i) => ({
      planetId: `${idStr}-${i}`,
      name: `${name} ${ROMAN[i] ?? i + 1}`,
      biome: BIOMES[(star.id + i) % BIOMES.length],
      slotCount: 3 + (i % 3),
      usedSlots: ov?.ownerFactionId ? 1 + (i % 2) : 0,
    }));
    return {
      systemId: idStr,
      name,
      ownerFactionId: ov?.ownerFactionId ?? null,
      starClass: SPECTRAL_ORDER[star.k] ?? 'G',
      planets,
      blockaded: ov?.blockaded ?? false,
      battle: ov?.battle ?? false,
    };
  }

  onWheel(e: WheelEvent): void {
    e.preventDefault();
    const rect = this.canvasRef().nativeElement.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    // Normalise the wheel delta across devices so each event applies a
    // consistent, BOUNDED zoom step. Raw deltaY magnitude varies enormously —
    // a mouse notch is ~100-120px, a precision touchpad ~1-10px, but high-res
    // mice / OS smooth-scroll can spike a single event to 300-500px. Feeding
    // that straight into the zoom (old behaviour) made zoom lurch in huge,
    // inconsistent jumps. Convert to pixels by deltaMode, scale, then CLAMP so
    // no single event can jump more than ~one notch.
    const px =
      e.deltaMode === 1
        ? e.deltaY * 16 // lines → approx px
        : e.deltaMode === 2
          ? e.deltaY * 120 // pages → approx px
          : e.deltaY; // already pixels
    const dz = Math.max(-0.26, Math.min(0.26, -px * 0.0018));
    // Cancel any residual pan-fling momentum so the view doesn't keep sliding
    // while zooming (that drift reads as "strange" zoom).
    this.camera.resetMomentum();
    this.anchor = this.camera.zoomTo(sx, sy, dz);
    this.requestFrame();
  }

  onDblClick(e: WheelEvent | MouseEvent): void {
    const rect = this.canvasRef().nativeElement.getBoundingClientRect();
    const s2w = this.camera.s2w();
    const wx = s2w.x(e.clientX - rect.left);
    const wy = s2w.y(e.clientY - rect.top);
    // dive toward the nearest known star (PoC dblclick behaviour)
    let best: RenderStar | null = null;
    let bd = Infinity;
    for (const st of this.sceneStars) {
      const d = (st.x - wx) ** 2 + (st.y - wy) ** 2;
      if (d < bd) {
        bd = d;
        best = st;
      }
    }
    // Double-click always dives IN toward the target — never out. The old
    // `min(tz+2.2, 9)` then `max(_, 9)` collapsed to EXACTLY z=9, so double-
    // clicking while already deeper than 9 zoomed you back OUT to 9 (the strange
    // behaviour). Now: step in by +2.4, with a floor of 9 when diving onto a star
    // (the PoC system-dive depth) that only ever raises the target, so a deeper
    // current zoom keeps zooming in instead of snapping out.
    const cur = this.camera.state().tz;
    // The dive depth and the cap follow the galaxy's zoom range (9 / 15 for the
    // small galaxy; a colossal one goes 11 levels deeper).
    const zMax = this.camera.zMax();
    const target = best ? Math.max(cur + 2.4, zMax - 6) : cur + 2.4;
    const tz = Math.min(zMax, target);
    this.camera.jumpTo(best ? best.x : wx, best ? best.y : wy, tz);
    this.anchor = null;
    this.requestFrame();
  }

  // --- render loop (on demand) ---

  /**
   * Ask for a frame. Idempotent while one is queued. This is the ONLY way a
   * frame is scheduled: the loop does not spin unconditionally — after each
   * frame it re-arms itself only while something is still animating.
   */
  private requestFrame(): void {
    if (!this.running || this.frameQueued || typeof requestAnimationFrame === 'undefined') {
      return;
    }
    this.frameQueued = true;
    this.rafId = requestAnimationFrame((t) => {
      this.frameQueued = false;
      if (this.running) {
        this.renderFrame(t);
      }
    });
  }

  private renderFrame(now: number): void {
    const dt = Math.max(0, Math.min(0.05, (now - this.lastFrame) / 1000));
    this.lastFrame = now;

    // 1) advance the camera (reads/writes the store; clears anchor once settled)
    const cameraMoving = this.camera.stepFrame(dt, this.anchor);
    const st = this.camera.state();
    if (st.tz === st.z) {
      this.anchor = null;
    }

    // 2) refetch tiles if the visible address set changed (bounded per-frame)
    this.maybeFetchTiles();

    // 3) assemble the decoupled render scene and draw. With reduced motion the
    // shader clock is frozen, so twinkle / drift / pulses hold still.
    if (!this.reducedMotion) {
      this.frozenTime = (now - this.timeOrigin) / 1000;
    }
    if (!this.contextLost()) {
      this.draw?.draw(this.buildScene(), this.buildTransform(), this.frozenTime);
    }

    // 4) keep going only while something is animating: the camera is easing, or
    // ambient shader animation is allowed. Otherwise the loop goes fully idle
    // (zero CPU/GPU) until an input, store change or tile arrival wakes it.
    const ambient = !this.reducedMotion && !this.contextLost();
    if (cameraMoving || ambient) {
      this.requestFrame();
    }
  }

  // --- tile fetching (LOD by camera levelF + visibleBbox) ---

  private maybeFetchTiles(): void {
    // The key can only change when the camera, the viewport or the inputs do —
    // skip the key maths entirely on an idle frame.
    const cam = this.camera.state();
    const viewport = this.camera.viewport();
    const rMax = this.rMax();
    const seed = this.seed();
    if (
      cam === this.fetchKeyCam &&
      viewport === this.fetchKeyViewport &&
      seed === this.fetchKeySeed &&
      rMax === this.fetchKeyRmax &&
      this.lastFetchKey
    ) {
      return;
    }
    if (seed === '') {
      return; // the host does not know its galaxy yet: fetch nothing
    }
    this.fetchKeyCam = cam;
    this.fetchKeyViewport = viewport;
    this.fetchKeySeed = seed;
    this.fetchKeyRmax = rMax;

    const bbox = this.camera.visibleBbox();
    const levelF = this.camera.levelF();
    // Refetch/reassemble only when the visible tile set or the cross-fade blend
    // changes — never every frame. viewKey folds in the effective level pair,
    // the covering tile-index range at each level (so panning across a tile
    // edge at ANY zoom depth pulls the newly visible tiles) and the quantised
    // fade weight (so the blend follows z through a zoom boundary).
    const key = seed + '|' + rMax + '|' + viewKey(bbox, levelF, rMax);
    if (key === this.lastFetchKey) {
      return;
    }
    this.lastFetchKey = key;
    const seq = ++this.fetchSeq;
    // Map-style placeholders: draw what is already cached for this view RIGHT
    // NOW (missing tiles stand in as their cached parent / children), then swap
    // in the real tiles when they arrive — a slow tile is never a blank hole.
    const cached = this.tileManager.snapshot(seed, bbox, levelF, rMax);
    if (cached.ready + cached.placeholders > 0) {
      this.sceneStars = cached.stars;
      this.sceneAggregates = cached.aggregates;
    }
    // No "one at a time" gate: a newer view starts immediately. The manager
    // aborts requests the new view no longer covers and shares the rest.
    this.tileManager
      .assemble(seed, bbox, levelF, rMax)
      .then((layered) => this.ingestLayered(layered, seq, key))
      .catch(() => this.onTileFailure(key));
  }

  /** Adopt the cross-faded render input assembled by the TileManager. */
  private ingestLayered(layered: LayeredScene, seq: number, key: string): void {
    // Out-of-order protection: never let an older view overwrite a newer one.
    if (!this.running || seq <= this.appliedFetchSeq) {
      return;
    }
    this.appliedFetchSeq = seq;
    this.sceneStars = layered.stars;
    this.sceneAggregates = layered.aggregates;
    if (layered.failedTiles > 0) {
      this.onTileFailure(key);
    } else if (seq === this.fetchSeq) {
      this.fetchRetryDelayMs = TILE_RETRY_MIN_MS;
      if (this.tileError()) {
        this.tileError.set(false);
      }
    }
    this.requestFrame();
  }

  /**
   * Some (or all) tiles of the current view failed to load. Tell the user and
   * retry the same view with exponential backoff; a camera move retries at once
   * because it produces a new key.
   */
  private onTileFailure(key: string): void {
    if (!this.running || key !== this.lastFetchKey) {
      return; // a newer view superseded the failed one
    }
    if (!this.tileError()) {
      this.tileError.set(true);
    }
    if (this.fetchRetryTimer !== null) {
      clearTimeout(this.fetchRetryTimer);
    }
    const delay = this.fetchRetryDelayMs;
    this.fetchRetryDelayMs = Math.min(TILE_RETRY_MAX_MS, delay * 2);
    this.fetchRetryTimer = setTimeout(() => {
      this.fetchRetryTimer = null;
      if (this.running && key === this.lastFetchKey) {
        this.lastFetchKey = '';
        this.requestFrame();
      }
    }, delay);
  }

  // --- render-input assembly (decoupled from the draw backend) ---

  /**
   * Assemble the per-frame scene. The star/aggregate field comes from the
   * cacheable tiles (resolved in ingestLayered, refetched only on a tile-set
   * change). The active overlay (ownership tint / fleet+battle / blockade marks
   * + live routes) is rebuilt EVERY frame from the OverlayStore signals joined
   * to the current visible stars by system id — so it tracks live STOMP/REST
   * updates WITHOUT touching the tile cache or triggering any tile refetch (the
   * heavy star tiles stay CDN-cacheable). Fog-correct: only systems present in
   * the server-fed overlay store produce marks; nothing hidden is inferred.
   */
  private buildScene(): RenderScene {
    // Drop a lingering sector hover label if the grid was just toggled off (it
    // is otherwise only refreshed on pointer move). Cheap: a no-op once cleared.
    if (!this.settings.showSectors() && this.hoveredSectorLabel() !== null) {
      this.hoveredSectorId = null;
      this.hoveredSectorLabel.set(null);
    }
    const overlay = this.buildOverlay();
    return {
      stars: this.joinedStars(),
      aggregates: this.sceneAggregates,
      routes: overlay.routes,
      overlayMarks: overlay.marks,
      territories: overlay.territories,
      fog: overlay.fog,
      objects: this.buildObjects(),
      sectors: this.buildSectors(),
      rMax: this.rMax(),
    };
  }

  /**
   * Map the (demo) interstellar-object roster to {@link RenderObject}s, culled to
   * the visible bbox (padded by each object's extent) and flagged with the
   * current selection so the renderer can draw a focus ring. Gated by the
   * Objects view toggle. A live backend would feed these through the tile path.
   */
  private buildObjects(): readonly RenderObject[] {
    if (!this.settings.showObjects()) {
      return [];
    }
    const objects = this.demo.objects();
    if (objects.length === 0) {
      return [];
    }
    // Zoom gate (galaxy-rendering principle #1: detail is a function of zoom).
    // Interstellar objects are *landmarks*, not galaxy-scale structure — drawing
    // them at full-galaxy zoom is the "petri dish" failure (giant nebulae/rings
    // dwarfing the disc). Fade them in only once you have zoomed toward them, on
    // the same regime where individual systems start to resolve. zoomFactor is
    // relative to fit (1 = whole galaxy on screen); fade 0→1 across 3×..8×.
    // (physical: the equivalent small-galaxy zoom factor, so a larger galaxy
    // gates landmarks at the same pixels per world unit.)
    const zf = this.camera.physicalZoomFactor();
    const t = Math.min(1, Math.max(0, (zf - 3) / (8 - 3)));
    const objAlpha = t * t * (3 - 2 * t); // smoothstep(3, 8, zoomFactor)
    if (objAlpha <= 0.001) {
      return [];
    }
    const bbox = this.camera.visibleBbox();
    const selectedId = this.selection.selectedObject()?.objectId ?? null;
    // objAlpha is a pure function of the camera, so (bbox, roster, selection)
    // identity fully determines the result — reuse it while those are unchanged.
    const om = this.objectsMemo;
    if (om && om.bbox === bbox && om.objects === objects && om.selectedId === selectedId) {
      return om.value;
    }
    const out: RenderObject[] = [];
    for (const o of objects) {
      if (
        o.x + o.r < bbox.minX ||
        o.x - o.r > bbox.maxX ||
        o.y + o.r < bbox.minY ||
        o.y - o.r > bbox.maxY
      ) {
        continue;
      }
      out.push({ ...toRenderObject(o, selectedId), a: objAlpha });
    }
    this.objectsMemo = { bbox, objects, selectedId, value: out };
    return out;
  }

  /**
   * Assemble the sector-grid overlay: the in-view cells with their dominant-owner
   * tint, plus hover/selection flags. Owner tint is joined from the (fog-filtered)
   * overlay store to the systems' world positions. Gated by the Sectors toggle.
   */
  private buildSectors(): RenderSectors {
    if (!this.settings.showSectors()) {
      return { enabled: false, cells: [] };
    }
    const rMax = this.rMax();
    const bbox = this.camera.visibleBbox();
    const overlaySystems = this.overlay.allSystems();
    const factionList = this.factions.factions();
    const selectedSectorId = this.selection.selectedSector()?.sectorId ?? null;
    const sm = this.sectorsMemo;
    if (
      sm &&
      sm.bbox === bbox &&
      sm.systems === overlaySystems &&
      sm.factions === factionList &&
      sm.selectedId === selectedSectorId &&
      sm.hoveredId === this.hoveredSectorId &&
      sm.rMax === rMax
    ) {
      return sm.value;
    }
    const nodes: SectorNode[] = [];
    for (const sys of this.demo.worldSystems()) {
      const owner = this.overlay.getSystem(String(sys.id))?.ownerFactionId ?? null;
      nodes.push({
        x: sys.x,
        y: sys.y,
        ownerFactionId: owner,
        tint: owner ? hexToRgb01(this.factions.getById(owner)?.colour) : null,
      });
    }
    const cells = buildVisibleSectors(bbox, rMax, nodes, selectedSectorId, this.hoveredSectorId);
    const value: RenderSectors = { enabled: true, cells };
    this.sectorsMemo = {
      bbox,
      systems: overlaySystems,
      factions: factionList,
      selectedId: selectedSectorId,
      hoveredId: this.hoveredSectorId,
      rMax,
      value,
    };
    return value;
  }

  /**
   * The visible tile stars, with those that are live systems stamped with their
   * system id (joined to the overlay on the catalog star id). Memoised on the
   * star-set and overlay identities, so it is rebuilt only when either changes.
   */
  private joinedStars(): readonly RenderStar[] {
    const systems = this.overlay.allSystems();
    const m = this.joinedMemo;
    if (m && m.stars === this.sceneStars && m.systems === systems) {
      return m.value;
    }
    const value = activateStars(this.sceneStars, systems);
    this.joinedMemo = { stars: this.sceneStars, systems, value };
    return value;
  }

  /**
   * Join the active overlay to the visible star field by system id (E8-06).
   * Indexes the visible promoted stars once, then asks the pure overlay-layer
   * helpers to produce ownership/fleet/blockade marks and route segments. The
   * faction colour for ownership tint is resolved from the FactionStore.
   */
  private buildOverlay(): ReturnType<GalaxyComponent['computeOverlay']> {
    const systems = this.overlay.allSystems();
    const routes = this.overlay.activeRoutes();
    const factionList = this.factions.factions();
    const flags =
      (this.settings.fogOfWar() ? 1 : 0) |
      (this.settings.showConflict() ? 2 : 0) |
      (this.settings.showRoutes() ? 4 : 0) |
      (this.settings.showTerritories() ? 8 : 0);
    // The overlay join is in WORLD space, so it depends only on the overlay /
    // faction / star-set identities and the view toggles — not on the camera.
    // Rebuild on change; otherwise hand the renderer the same arrays.
    const m = this.overlayMemo;
    if (
      m &&
      m.systems === systems &&
      m.routes === routes &&
      m.stars === this.sceneStars &&
      m.factions === factionList &&
      m.flags === flags
    ) {
      return m.value;
    }
    const value = this.computeOverlay(systems, routes, (flags & 1) !== 0);
    this.overlayMemo = {
      systems,
      routes,
      stars: this.sceneStars,
      factions: factionList,
      flags,
      value,
    };
    return value;
  }

  private computeOverlay(
    systems: readonly SystemOverlay[],
    routes: readonly RouteOverlay[],
    fogEnabled: boolean,
  ): {
    marks: readonly RenderOverlayMark[];
    routes: readonly RenderRoute[];
    territories: readonly RenderTerritory[];
    fog: RenderFog;
  } {
    // camRevealRadius is 0, so only known systems are revealed and the camera
    // position is irrelevant to the result (keeps this memoisable).
    const camWorld = { x: 0, y: 0 };

    if (systems.length === 0 && routes.length === 0) {
      // No overlay state in view: still honour the fog veil (everything hidden
      // except — with camRevealRadius 0 — nothing), so unexplored space darkens.
      return {
        marks: [],
        routes: [],
        territories: [],
        fog: { enabled: fogEnabled, reveals: [] },
      };
    }
    const byId = positionIndex(systems, indexStarsBySystemId(this.sceneStars, systems));
    const colourOf = (id: string) => this.factions.getById(id)?.colour;
    return {
      marks: this.settings.showConflict()
        ? buildOverlayMarks(systems, byId, colourOf)
        : this.buildOwnershipOnlyMarks(systems, byId, colourOf),
      routes: this.settings.showRoutes() ? buildOverlayRoutes(routes, byId) : [],
      territories: this.settings.showTerritories() ? buildTerritories(systems, byId, colourOf) : [],
      fog: {
        enabled: fogEnabled,
        reveals: fogEnabled ? buildFogReveals(systems, byId, camWorld, 0) : [],
      },
    };
  }

  /**
   * Ownership-tint marks only (no battle/blockade) — used when the conflict
   * overlay is toggled off so empire tints still read but combat markers do not.
   */
  private buildOwnershipOnlyMarks(
    systems: readonly SystemOverlay[],
    byId: ReadonlyMap<string, { readonly x: number; readonly y: number }>,
    colourOf: (id: string) => string | undefined,
  ): readonly RenderOverlayMark[] {
    return buildOverlayMarks(systems, byId, colourOf).map((m) => ({
      ...m,
      battle: false,
      blockaded: false,
    }));
  }

  private buildTransform(): ViewTransform {
    const cam = this.camera.state();
    const viewport = this.camera.viewport();
    const origin = this.camera.origin();
    const tm = this.transformMemo;
    if (tm && tm.cam === cam && tm.viewport === viewport && tm.origin === origin) {
      return tm.value;
    }
    const value = this.computeTransform();
    this.transformMemo = { cam, viewport, origin, value };
    return value;
  }

  private computeTransform(): ViewTransform {
    const scale = this.camera.scale();
    const { dpr, cssWidth, cssHeight } = this.camera.viewport();
    const w2s = this.camera.w2s();
    const origin = this.camera.origin();
    const widthPx = Math.round(cssWidth * dpr);
    const heightPx = Math.round(cssHeight * dpr);
    return {
      scale,
      dpr,
      widthPx,
      heightPx,
      // store's w2s returns CSS px; the draw layer works in device px.
      w2s: (wx: number, wy: number) => ({
        x: w2s.x(wx) * dpr,
        y: w2s.y(wy) * dpr,
      }),
      // Floating-origin anchor (E8-07): the WebGL layer subtracts this from
      // world coords (in float64) before the float32 upload to hold precision
      // at deep zoom. The w2s above is computed on the CPU in float64 and is
      // unaffected — it stays byte-identical across a re-base, so the re-base is
      // visually transparent.
      originX: origin.x,
      originY: origin.y,
    };
  }
}

/** Keyboard pan step in CSS pixels per key press. */
const KEY_PAN_PX = 80;
/** Keyboard zoom step in zoom-exponent units per key press. */
const KEY_ZOOM_STEP = 0.5;
/** Backoff bounds for retrying a view whose tiles failed to load. */
const TILE_RETRY_MIN_MS = 1000;
const TILE_RETRY_MAX_MS = 30000;

/** Roman numerals for synthesised planet names (display-only). */
const ROMAN = ['I', 'II', 'III', 'IV', 'V', 'VI', 'VII', 'VIII'];
/** Biome labels for the selection panel (display-only). */
const BIOMES = ['Ocean', 'Arid', 'Verdant', 'Tundra', 'Volcanic', 'Gas Giant', 'Barren'];
