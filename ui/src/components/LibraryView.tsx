import { matchesTitle } from '../titleSearch';
import { cardLabel } from '../status';
import React, { useMemo, useState } from 'react';
import {
  Bookmark,
  ChevronDown,
  ChevronUp,
  Search,
  CheckCircle2,
  Clock,
  ArrowUpCircle,
  ArrowRight,
  Film,
  Tv,
  Sparkles,
  Download,
  LayoutGrid,
  List,
  Star,
} from 'lucide-react';
import { MediaItem, MediaKind } from '../types/glassarr';
import { KIND_LABELS, KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

interface LibraryViewProps {
  mode: 'library' | 'watchlist';
  initialSearch:string;
  onSearch:(q:string)=>void;
  media: MediaItem[];
  kindFilter: MediaKind | 'all';
  enabledKinds: Record<MediaKind, boolean>;
  onChangeKindFilter: (kind: MediaKind | 'all') => void;
  onSelectMedia: (id: string) => void;
  onToggleWatchlist: (id: string) => void;
  onToggleMonitor: (id: string) => void;
  onRequestUpgrade: (id: string) => void;
}

type StatusFilter = 'all' | 'partial' | 'available' | 'downloading' | 'upgrade_wanted' | 'requestable';

export const LibraryView: React.FC<LibraryViewProps> = ({
  mode, initialSearch, onSearch,
  media,
  kindFilter,
  enabledKinds,
  onChangeKindFilter,
  onSelectMedia,
  onToggleWatchlist,
  onToggleMonitor,
  onRequestUpgrade,
}) => {
  const [search, setSearch] = useState(initialSearch);
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [layout, setLayout] = useState<'grid' | 'list'>('grid');
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});

  const toggleExpanded = (id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return media.filter((item) => {
      if (!enabledKinds[item.kind]) return false;
      if (mode === 'watchlist' && !item.watchlisted) return false;
      if (kindFilter !== 'all' && item.kind !== kindFilter) return false;
      if (statusFilter !== 'all' && item.status !== statusFilter) return false;
      if (mode==='watchlist' && q) {
        const hit =
          matchesTitle(item.title, q) ||
          item.genres.some((g) => g.toLowerCase().includes(q)) ||
          matchesTitle(item.creatorOrNetwork ?? '', q);
        if (!hit) return false;
      }
      return true;
    });
  }, [media, mode, kindFilter, statusFilter, search, enabledKinds]);

  const titleText =
    mode === 'watchlist'
      ? 'Watchlist'
      : kindFilter === 'all'
      ? 'My Library'
      : KIND_LABELS[kindFilter];

  const subtitleText =
    mode === 'watchlist'
              ? 'Saved Movies, TV Shows, and Anime'
      : 'Movies and episodes found in your household library';

  const kindTabs: { id: MediaKind | 'all'; label: string; icon?: React.ComponentType<{ className?: string }> }[] = [
    { id: 'all', label: 'All' },
    ...(enabledKinds.movie ? [{ id: 'movie' as const, label: 'Movies', icon: Film }] : []),
    ...(enabledKinds.tv ? [{ id: 'tv' as const, label: 'TV Shows', icon: Tv }] : []),
    ...(enabledKinds.anime ? [{ id: 'anime' as const, label: 'Anime', icon: Sparkles }] : []),
  ];

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex flex-col md:flex-row md:items-end justify-between gap-4">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            {titleText}
          </h1>
          <p className="text-sm text-on-surface-variant mt-1">{subtitleText}</p>
        </div>

        <div className="flex items-center gap-2.5 w-full md:w-auto">
          <form className="relative flex-1 md:w-64" onSubmit={e=>{e.preventDefault();if(mode==='library')onSearch(search)}}>
            <Search className="w-4 h-4 text-on-surface-variant absolute left-3.5 top-1/2 -translate-y-1/2" />
            <input
              type="search" aria-label="Search library" maxLength={150}
              value={search}
              onChange={(e) => {setSearch(e.target.value);if(!e.target.value && initialSearch)onSearch('')}}
              placeholder={mode==='library'?'Search all titles…':'Filter watchlist…'}
              className="w-full pl-10 pr-4 py-2 rounded-xl glass-well text-sm text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none focus:border-primary/50"
            />
          </form>
          {mode==='library' && <button className="text-sm text-primary py-2" onClick={()=>onSearch(search)}>Search</button>}

          {/* Grid / List View Switcher */}
          <div className="inline-flex items-center p-1 rounded-xl glass-well shrink-0">
            <button
              type="button"
              onClick={() => setLayout('grid')}
              className={`p-1.5 rounded-lg transition-all ${
                layout === 'grid'
                  ? 'bg-primary/20 text-primary border border-primary/35'
                  : 'text-on-surface-variant hover:text-on-surface border border-transparent'
              }`}
              title="Poster Grid"
              aria-label="Poster Grid view"
            >
              <LayoutGrid className="w-4 h-4" />
            </button>
            <button
              type="button"
              onClick={() => setLayout('list')}
              className={`p-1.5 rounded-lg transition-all ${
                layout === 'list'
                  ? 'bg-primary/20 text-primary border border-primary/35'
                  : 'text-on-surface-variant hover:text-on-surface border border-transparent'
              }`}
              title="Management List"
              aria-label="Management List view"
            >
              <List className="w-4 h-4" />
            </button>
          </div>
        </div>
      </div>

      {/* Filter Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {kindTabs.map(({ id, label, icon: Icon }) => {
            const active = kindFilter === id;
            return (
              <button
                key={id}
                type="button"
                onClick={() => onChangeKindFilter(id)}
                className={`px-3 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 border transition-all ${
                  active
                    ? 'bg-primary/20 border-primary/40 text-primary shadow-[inset_0_1px_0_rgba(255,255,255,0.1)]'
                    : 'glass-well text-on-surface-variant hover:text-on-surface'
                }`}
              >
                {Icon && <Icon className="w-3.5 h-3.5" />}
                {label}
              </button>
            );
          })}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {(
            [
              { id: 'all', label: 'All status' },
              { id: 'available', label: 'Available' },
              ...(mode==='library' ? [{id:'partial',label:'Partial'}] : [{ id: 'downloading', label: 'Downloading' },{ id: 'upgrade_wanted', label: 'Upgrade' }]),
            ] as { id: StatusFilter; label: string }[]
          ).map((st) => (
            <button
              key={st.id}
              type="button"
              onClick={() => setStatusFilter(st.id)}
              className={`px-2.5 py-1 rounded-lg text-[11px] font-mono border transition-colors ${
                statusFilter === st.id
                  ? 'bg-surface-container-highest text-on-surface border-primary/40'
                  : 'glass-well text-on-surface-variant hover:text-on-surface'
              }`}
            >
              {st.label}
            </button>
          ))}
        </div>
      </div>

      {/* Empty State */}
      {filtered.length === 0 ? (
        <div className="glass-panel rounded-3xl p-12 text-center">
          <div className="font-display text-lg font-semibold text-on-surface">
            No matching titles
          </div>
          <p className="text-sm text-on-surface-variant mt-1">
            {mode === 'watchlist'
              ? 'Bookmark titles from Discover or My Library to track them here.'
              : initialSearch || statusFilter!=='all' || kindFilter!=='all' ? 'Clear your search or filters to see more titles.' : 'No matched video files yet. Check the media server connection and library paths in Settings.'}
          </p>
        </div>
      ) : layout === 'grid' ? (
        /* Poster Wall Grid */
        <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5 gap-4">
          {filtered.map((item) => {
            const episodePct =
              item.unitsTotal && item.unitsTotal > 0
                ? Math.round(((item.unitsHave ?? 0) / item.unitsTotal) * 100)
                : null;
            return (
              <div
                key={item.id}
                className="group glass-panel rounded-2xl overflow-hidden hover:border-primary/45 hover:-translate-y-1 transition-all duration-200 flex flex-col"
              >
                <div
                  onClick={() => onSelectMedia(item.id)}
                  className="relative aspect-[2/3] w-full overflow-hidden cursor-pointer"
                >
                  <MediaPoster
                    src={item.posterUrl}
                    alt={item.title}
                    gradient={item.accentGradient}
                    className="w-full h-full object-cover group-hover:scale-[1.04] transition-transform duration-300"
                  />
                  <div className="absolute inset-x-0 top-0 p-2.5 flex items-center justify-between gap-1 bg-gradient-to-b from-black/75 to-transparent">
                    <span
                      className={`px-2 py-0.5 rounded-md text-[10px] font-mono font-medium backdrop-blur-md border ${
                        item.status === 'available'
                          ? 'bg-success/20 border-success/35 text-success'
                          : item.status === 'downloading'
                          ? 'bg-primary/25 border-primary/40 text-primary'
                          : item.status === 'upgrade_wanted'
                          ? 'bg-tertiary/25 border-tertiary/40 text-tertiary'
                          : 'bg-black/50 border-white/15 text-on-surface-variant'
                      }`}
                    >
                      {(item.cardState === 'requestable' && !item.canRequest ? 'Not in Library' : cardLabel[item.cardState])}
                    </span>

                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        onToggleWatchlist(item.id);
                      }}
                      className={`p-1.5 rounded-lg backdrop-blur-md border transition-colors ${
                        item.watchlisted
                          ? 'bg-primary/25 border-primary/45 text-primary'
                          : 'bg-black/45 border-white/15 text-white/80 hover:text-white'
                      }`}
                      title={item.watchlisted ? 'Remove from Watchlist' : 'Add to Watchlist'}
                    >
                      <Bookmark className={`w-3.5 h-3.5 ${item.watchlisted ? 'fill-current' : ''}`} />
                    </button>
                  </div>

                  <div className="absolute inset-x-0 bottom-0 p-3 bg-gradient-to-t from-[#0A0E12] via-[#0A0E12]/72 to-transparent">
                    <div className="flex items-center justify-between gap-1 text-[10px] font-mono text-primary/90">
                      <span>
                        {KIND_SINGULAR[item.kind]} · {item.year}
                      </span>
                      <span className="inline-flex items-center gap-0.5 text-tertiary">
                        <Star className="w-2.5 h-2.5 fill-tertiary" />
                        {item.score.toFixed(1)}
                      </span>
                    </div>
                    <div className="font-display font-semibold text-sm text-on-surface truncate mt-0.5">
                      {item.title}
                    </div>
                    {episodePct !== null && (
                      <div className="mt-1.5 space-y-1">
                        <div className="h-1 rounded-full bg-white/15 overflow-hidden">
                          <div
                            className={`h-full rounded-full ${
                              item.status === 'downloading' ? 'progress-shimmer' : 'bg-primary'
                            }`}
                            style={{ width: `${episodePct}%` }}
                          />
                        </div>
                        <div className="text-[10px] font-mono text-on-surface-variant">
                          {item.unitsHave}/{item.unitsTotal} {item.unitLabel ?? 'Ep'}
                        </div>
                      </div>
                    )}
                  </div>
                </div>

                <div className="p-2.5 flex items-center justify-between gap-2 border-t border-white/[0.06] mt-auto">
                  <span className="text-[11px] font-mono text-on-surface-variant truncate">
                    {item.qualityLabel}
                  </span>
                  {item.status === 'upgrade_wanted' ? (
                    <button
                      type="button"
                      onClick={() => onRequestUpgrade(item.id)}
                      className="text-[11px] font-medium text-tertiary hover:underline shrink-0"
                    >
                      Upgrade
                    </button>
                  ) : (
                    <span className="text-[11px] font-mono text-on-surface-variant/80 shrink-0">
                      {item.fileSize}
                    </span>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      ) : (
        /* Management List View */
        <div className="space-y-3">
          {filtered.map((item) => {
            const hasEpisodes = item.episodes && item.episodes.length > 0;
            const isExpanded = !!expandedIds[item.id];
            const needsUpgrade =
              item.status === 'upgrade_wanted' && item.cutoffTarget;
            return (
              <div
                key={item.id}
                className="glass-panel rounded-2xl hover:border-primary/35 transition-all overflow-hidden"
              >
                <div className="p-4 flex flex-col sm:flex-row sm:items-center gap-4">
                  <button
                    type="button"
                    onClick={() => onSelectMedia(item.id)}
                    className="w-16 h-24 sm:w-14 sm:h-20 rounded-xl overflow-hidden border border-white/[0.12] shrink-0 self-start"
                  >
                    <MediaPoster
                      src={item.posterUrl}
                      alt={item.title}
                      gradient={item.accentGradient}
                      className="w-full h-full object-cover"
                    />
                  </button>

                  <div className="min-w-0 flex-1 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        onClick={() => onSelectMedia(item.id)}
                        className="font-display font-semibold text-base text-on-surface hover:text-primary transition-colors text-left"
                      >
                        {item.title}
                      </button>
                      <span className="px-2 py-0.5 rounded-md glass-well text-[11px] font-mono text-on-surface-variant">
                        {KIND_SINGULAR[item.kind]} · {item.year}
                      </span>
                      {item.cardState !== 'requestable' && (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-success/15 border border-success/30 text-success text-[11px] font-mono">
                          <CheckCircle2 className="w-3 h-3" />
                          {cardLabel[item.cardState]}
                        </span>
                      )}
                      {item.status === 'downloading' && (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-primary/15 border border-primary/35 text-primary text-[11px] font-mono">
                          <Clock className="w-3 h-3" />
                          Downloading {item.progress ?? 50}%
                        </span>
                      )}
                      {item.status === 'upgrade_wanted' && (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-tertiary/15 border border-tertiary/35 text-tertiary text-[11px] font-mono">
                          <ArrowUpCircle className="w-3 h-3" />
                          Cutoff Unmet
                        </span>
                      )}
                    </div>

                    {/* Inline Quality Upgrade Ladder */}
                    {needsUpgrade ? (
                      <div className="inline-flex flex-wrap items-center gap-2 text-xs font-mono">
                        <span className="px-2 py-0.5 rounded-md bg-white/[0.06] text-on-surface-variant">
                          {item.qualityLabel}
                        </span>
                        <ArrowRight className="w-3.5 h-3.5 text-tertiary" />
                        <span className="px-2 py-0.5 rounded-md bg-tertiary/15 border border-tertiary/35 text-tertiary">
                          {item.cutoffTarget}
                        </span>
                        <span className="text-on-surface-variant/75">· {item.fileSize}</span>
                      </div>
                    ) : (
                      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-on-surface-variant font-mono">
                        <span>{item.qualityLabel}</span>
                        <span>·</span>
                        <span>{item.formatCodec}</span>
                        <span>·</span>
                        <span>{item.fileSize}</span>
                        {item.unitsTotal !== undefined && (
                          <>
                            <span>·</span>
                            <span className="text-primary">
                              {item.unitsHave}/{item.unitsTotal} {item.unitLabel ?? 'Episodes'}
                            </span>
                          </>
                        )}
                      </div>
                    )}

                    {item.status === 'downloading' && (
                      <div className="max-w-xs h-1.5 rounded-full bg-surface-container-highest overflow-hidden">
                        <div
                          className="h-full rounded-full progress-shimmer"
                          style={{ width: `${item.progress ?? 50}%` }}
                        />
                      </div>
                    )}
                  </div>

                  {/* Row Actions */}
                  <div className="flex flex-wrap items-center gap-2 shrink-0">
                    {item.status === 'upgrade_wanted' && (
                      <button
                        type="button"
                        onClick={() => onRequestUpgrade(item.id)}
                        className="px-3 py-1.5 rounded-xl bg-tertiary/20 text-tertiary border border-tertiary/35 hover:bg-tertiary hover:text-[#181007] text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
                      >
                        <Download className="w-3.5 h-3.5" />
                        Search Upgrade
                      </button>
                    )}

                    {item.canMonitor && <button
                      type="button"
                      onClick={() => onToggleMonitor(item.id)}
                      className={`px-3 py-1.5 rounded-xl border text-xs font-medium transition-colors ${
                        item.monitored
                          ? 'bg-primary/15 border-primary/35 text-primary'
                          : 'glass-well text-on-surface-variant'
                      }`}
                    >
                      {item.monitored ? 'Monitored' : 'Unmonitored'}
                    </button>}

                    <button
                      type="button"
                      onClick={() => onToggleWatchlist(item.id)}
                      className={`p-2 rounded-xl border transition-colors ${
                        item.watchlisted
                          ? 'bg-primary/15 border-primary/35 text-primary'
                          : 'glass-well text-on-surface-variant hover:text-on-surface'
                      }`}
                      title={item.watchlisted ? 'Remove from Watchlist' : 'Add to Watchlist'}
                    >
                      <Bookmark
                        className={`w-4 h-4 ${item.watchlisted ? 'fill-primary' : ''}`}
                      />
                    </button>

                    {hasEpisodes && (
                      <button
                        type="button"
                        onClick={() => toggleExpanded(item.id)}
                        className="p-2 rounded-xl glass-well text-on-surface-variant hover:text-on-surface"
                        title="Toggle episodes"
                      >
                        {isExpanded ? (
                          <ChevronUp className="w-4 h-4" />
                        ) : (
                          <ChevronDown className="w-4 h-4" />
                        )}
                      </button>
                    )}
                  </div>
                </div>

                {/* Expandable Episodes Panel */}
                {hasEpisodes && isExpanded && (
                  <div className="px-4 pb-4 pt-3 border-t border-white/[0.06] bg-black/25 space-y-2">
                    <div className="text-[11px] font-mono uppercase tracking-wider text-on-surface-variant">
                      Tracked Episodes
                    </div>
                    <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
                      {item.episodes!.map((ep) => (
                        <div
                          key={ep.id}
                          className="rounded-xl px-3 py-2 glass-well flex items-center justify-between gap-2 text-xs"
                        >
                          <div className="min-w-0">
                            <span className="font-mono text-primary mr-2">
                              S{String(ep.season).padStart(2, '0')}E
                              {String(ep.number).padStart(2, '0')}
                            </span>
                            <span className="text-on-surface truncate">{ep.title}</span>
                          </div>
                          <span
                            className={`font-mono text-[11px] shrink-0 ${
                              ep.downloaded ? 'text-success' : 'text-on-surface-variant'
                            }`}
                          >
                            {ep.quality ?? ep.airDate}
                          </span>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
