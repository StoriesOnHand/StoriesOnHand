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
  available: 'In Library', partial: 'Partially in Library', requested: 'Requested',
  requestable: 'Available on request', unknown: 'Status unavailable',
};
