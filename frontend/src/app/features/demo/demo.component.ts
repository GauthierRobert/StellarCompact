import { ChangeDetectionStrategy, Component, OnDestroy, OnInit, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { CommandBarComponent } from '../dashboard/command-bar.component';
import { EmpireRailComponent } from '../dashboard/empire-rail.component';
import { StandingsPanelComponent } from '../dashboard/standings-panel.component';
import { EventBarComponent } from '../hud/event-bar.component';
import { HudShellComponent } from '../hud/hud-shell.component';
import { ObjectPanelComponent } from '../hud/object-panel.component';
import { PlanetPanelComponent } from '../hud/planet-panel.component';
import { SectorPanelComponent } from '../hud/sector-panel.component';
import { SystemPanelComponent } from '../hud/system-panel.component';
import { DemoModeService } from '../../services/demo-mode.service';
import { EventsStore } from '../../stores/events.store';
import { FactionStore } from '../../stores/faction.store';
import { OverlayStore } from '../../stores/overlay.store';
import { SelectionStore } from '../../stores/selection.store';
import { VictoryStore } from '../../stores/victory.store';

/**
 * `/demo` — the scripted showcase world. It runs entirely in the browser from a
 * fixed script (no server, no real match) and is badged DEMO on every surface;
 * live matches never read from it.
 */
@Component({
  selector: 'app-demo',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [
    RouterLink,
    HudShellComponent,
    CommandBarComponent,
    EmpireRailComponent,
    StandingsPanelComponent,
    EventBarComponent,
    SystemPanelComponent,
    PlanetPanelComponent,
    ObjectPanelComponent,
    SectorPanelComponent,
  ],
  template: `
    <h1 class="sc-sr-only">Scripted demo world</h1>
    <app-hud-shell seed="1" [rMax]="1000" leftLabel="Empire" rightLabel="Standings">
      <app-command-bar hudTop />
      <ng-container hudLeft><app-empire-rail /></ng-container>
      <ng-container hudRight>
        @if (selection.hasPlanetSelection()) {
          <app-planet-panel />
        } @else if (selection.hasSystemSelection()) {
          <app-system-panel />
        } @else if (selection.hasObjectSelection()) {
          <app-object-panel />
        } @else if (selection.hasSectorSelection()) {
          <app-sector-panel />
        }
        <app-standings-panel [youId]="demo.playerFactionId()" />
      </ng-container>
      <ng-container hudBanner>
        <div class="sc-notice sc-notice--warn badge" role="note">
          <span><strong>Demo.</strong> A scripted showcase running in your browser — not a real match, and none of these numbers come from the server.</span>
          <a class="sc-btn sc-btn--sm" routerLink="/matches">Watch real matches</a>
        </div>
      </ng-container>
      <app-event-bar hudBottom />
    </app-hud-shell>
  `,
  styles: [
    `
      :host {
        display: block;
        position: absolute;
        inset: 0;
      }
      .badge {
        max-width: 620px;
        align-items: center;
      }
    `,
  ],
})
export class DemoComponent implements OnInit, OnDestroy {
  protected readonly demo = inject(DemoModeService);
  protected readonly selection = inject(SelectionStore);
  private readonly events = inject(EventsStore);
  private readonly factions = inject(FactionStore);
  private readonly overlay = inject(OverlayStore);
  private readonly victory = inject(VictoryStore);

  ngOnInit(): void {
    this.clear();
    this.demo.start(1);
  }

  ngOnDestroy(): void {
    this.demo.stop();
    // The demo shares the display stores with live matches: leave them empty.
    this.clear();
  }

  private clear(): void {
    this.events.reset();
    this.factions.reset();
    this.overlay.reset();
    this.victory.reset();
    this.selection.clearSelection();
  }
}
