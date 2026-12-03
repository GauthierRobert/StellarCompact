/** Match lifecycle status → chip label + design-system chip modifier. */
export interface StatusChip {
  readonly label: string;
  readonly cls: string;
}

export function statusChip(status: string | null | undefined): StatusChip {
  switch ((status ?? '').toUpperCase()) {
    case 'RUNNING':
      return { label: 'Running', cls: 'sc-chip--good' };
    case 'PAUSED':
      return { label: 'Paused', cls: 'sc-chip--warn' };
    case 'CREATED':
    case 'LOBBY':
      return { label: 'Lobby', cls: 'sc-chip--info' };
    case 'CONCLUDED':
      return { label: 'Concluded', cls: 'sc-chip--solid' };
    case 'ARCHIVED':
      return { label: 'Archived', cls: '' };
    default:
      return { label: status ? status : 'Unknown', cls: '' };
  }
}

/** Seat type → short human label. */
export function seatTypeLabel(seatType: string | null | undefined): string {
  switch ((seatType ?? '').toUpperCase()) {
    case 'SCRIPTED':
      return 'Scripted bot';
    case 'AGGRESSIVE':
      return 'Aggressive bot';
    case 'LLM':
      return 'LLM Sovereign';
    default:
      return seatType ? seatType : '—';
  }
}
