import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { AuthService } from '../../services/auth.service';
import { MatchSessionStore } from '../../stores/match-session.store';
import {
  VictoryStore,
  victoryConditionLabel,
  victoryRuleLabel,
  victoryWayText,
  victoryWays,
} from '../../stores/victory.store';
import { seatTypeLabel, statusChip } from '../../util/status';

/**
 * Spectator left rail: the public facts of the match and its seats, with the
 * entry point to claim a seat. Public data only.
 */
@Component({
  selector: 'app-match-info-panel',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink],
  template: `
    <section class="sc-panel" aria-labelledby="mi-h">
      <h2 class="sc-head" id="mi-h">Match<span class="sc-head-rule"></span></h2>
      <div class="pad">
        @if (session.summary(); as s) {
          <dl class="sc-kv">
            <dt>Status</dt><dd>{{ chip().label }}</dd>
            <dt>Tick</dt><dd>{{ session.tick() }}@if (win(); as w) { @if (w.limit > 0) { <span class="sc-faint"> / {{ w.limit }}</span> } }</dd>
            @if (win(); as w) {
              <dt>Victory</dt><dd [title]="w.text">{{ w.label }}</dd>
            }
            <dt>Balance profile</dt><dd>{{ s.balanceProfile }}</dd>
            <dt>Seed</dt><dd [title]="'Seed ' + s.gameSeed">{{ s.gameSeed }}</dd>
            <dt>Match id</dt><dd class="id" [title]="s.gameId">{{ s.gameId }}</dd>
          </dl>
          @if (win(); as w) {
            @if (w.ways.length > 0) {
              <ul class="ways" aria-label="How this match is won">
                @for (way of w.ways; track way.label) {
                  <li><strong>{{ way.label }}</strong> — {{ way.text }}</li>
                }
              </ul>
            }
          }
        } @else {
          <span class="sc-skel"></span><span class="sc-skel"></span><span class="sc-skel"></span>
        }
      </div>
    </section>

    <section class="sc-panel" aria-labelledby="mi-seats">
      <h2 class="sc-head" id="mi-seats">Seats<span class="sc-head-rule"></span>
        <span class="sc-num">{{ session.roster().length }}</span></h2>
      <ul class="sc-list">
        @for (r of session.roster(); track r.factionId) {
          <li class="sc-row">
            <span class="sc-swatch" [style.background]="r.tint"></span>
            <span class="sc-row-main">
              <span class="sc-truncate" [title]="r.name">{{ r.name }}</span>
              <span class="sc-row-sub">{{ seat(r.seatType) }}</span>
            </span>
            @if (r.configured) { <span class="sc-tag" title="A human owner has briefed this Sovereign">Briefed</span> }
            @if (r.status === 'ELIMINATED') { <span class="sc-chip sc-chip--bad">Out</span> }
          </li>
        } @empty {
          <li class="sc-empty sc-empty--compact">Loading seats…</li>
        }
      </ul>
      @if (canClaim()) {
        <div class="pad cta">
          <p class="sc-caption">Own a Sovereign in this match: give it a persona, goals and limits, then watch it play.</p>
          <a class="sc-btn sc-btn--primary" [routerLink]="['/config', session.gameId()]">Claim a seat</a>
        </div>
      }
    </section>
  `,
  styles: [
    `
      :host {
        display: contents;
      }
      .pad {
        display: flex;
        flex-direction: column;
        gap: var(--sp-3);
        padding: 0 14px 14px;
      }
      .cta {
        padding-top: 12px;
        border-top: 1px solid var(--sc-border);
      }
      .id {
        font-size: var(--fs-micro);
      }
      .ways {
        display: flex;
        flex-direction: column;
        gap: 6px;
        margin: 0;
        padding: 0;
        list-style: none;
        font-size: var(--fs-micro);
        color: var(--sc-text-dim);
      }
      .ways strong {
        color: #fff;
      }
    `,
  ],
})
export class MatchInfoPanelComponent {
  protected readonly session = inject(MatchSessionStore);
  protected readonly auth = inject(AuthService);
  protected readonly seat = seatTypeLabel;
  private readonly victory = inject(VictoryStore);
  protected readonly chip = computed(() => statusChip(this.session.status()));
  /** The public victory rule (every way to win + hard tick limit); null until known. */
  protected readonly win = computed(() => {
    const rule = this.victory.rule();
    if (!rule) return null;
    const ways = victoryWays(rule).map((way) => ({
      label: victoryConditionLabel(way.condition),
      text: victoryWayText(way),
    }));
    return {
      label: victoryRuleLabel(rule),
      text: ways.map((w) => `${w.label}: ${w.text}`).join(' · ') || 'No victory condition',
      ways,
      limit: rule.hardTickLimit,
    };
  });
  protected readonly canClaim = computed(() => {
    const st = this.session.status();
    return (
      !this.session.isReplay() &&
      !this.session.isOwner() &&
      // A seat can only be claimed before the match first starts.
      (st === 'CREATED' || st === 'LOBBY')
    );
  });
}
