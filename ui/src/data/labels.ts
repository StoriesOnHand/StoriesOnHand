import type { MediaKind } from '../types/glassarr';

export const KIND_LABELS: Record<MediaKind, string> = {
  movie: 'Movies',
  tv: 'TV Shows',
  anime: 'Anime',
};

export const KIND_SINGULAR: Record<MediaKind, string> = {
  movie: 'Movie',
  tv: 'TV Show',
  anime: 'Anime',
};
