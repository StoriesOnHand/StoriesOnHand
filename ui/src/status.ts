export type CardState = 'available' | 'partial' | 'requested' | 'requestable' | 'unknown';

interface CardEvidence {
  catalogId?: number | null;
  kind?: string;
  ownershipKnown?: boolean;
  inLibrary?: boolean;
  availability?: string;
  libraryStatus?: string;
  requestedGlobally?: boolean;
  requestedByYou?: boolean;
}

/** Every surface uses the server's reconciled, viewer-safe ownership evidence. */
export function cardState(row: CardEvidence): CardState {
  if (!Number.isSafeInteger(row.catalogId) || Number(row.catalogId) < 1 ||
      row.ownershipKnown === false || typeof row.inLibrary !== 'boolean' ||
      !['movie', 'tv', 'anime'].includes(row.kind ?? '')) return 'unknown';
  if (row.inLibrary) {
    return (row.libraryStatus ?? row.availability) === 'partial' ? 'partial' : 'available';
  }
  const requested = row.requestedByYou ?? row.requestedGlobally;
  if (requested === true) return 'requested';
  return requested === false ? 'requestable' : 'unknown';
}

export const cardLabel: Record<CardState, string> = {
  available: 'In Library', partial: 'Partially available', requested: 'Requested',
  requestable: 'Available on request', unknown: 'Status unavailable',
};

type LibraryEvidence = CardEvidence & {
  cardState?: CardState;
  unitsHave?: number;
  unitsTotal?: number;
  ready?: number;
  total?: number;
  canRequest?: boolean;
};

/** Keep library badges consistent with episode counts on every surface. */
export function libraryState(row: LibraryEvidence): CardState {
  const state = row.cardState ?? cardState(row);
  const have = row.unitsHave ?? row.ready;
  const total = row.unitsTotal ?? row.total;
  if (state === 'available' && typeof have === 'number' && typeof total === 'number' && total > 0 && have < total) {
    return 'partial';
  }
  if (state === 'partial' && row.kind === 'movie' && !(typeof have === 'number' && typeof total === 'number' && have < total)) {
    return 'available';
  }
  return state;
}

export function libraryLabel(row: LibraryEvidence): string {
  const state = libraryState(row);
  if (state === 'requestable' && row.canRequest === false) return 'Not in Library';
  return cardLabel[state];
}
