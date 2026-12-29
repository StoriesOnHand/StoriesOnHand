import { cardLabel } from '../status';
import React, { useMemo, useState, useEffect, useRef, useCallback } from 'react';
import {
  Bookmark,
  Download,
  Check,
  Clock,
  ArrowUpRight,
  Search,
  Star,
  Radio,
  Inbox,
  Calendar as CalendarIcon,
  ChevronLeft,
  ChevronRight,
} from 'lucide-react';
import {
  AppView,
  CalendarEvent,
  HouseholdRequest,
  InterfaceMode,
  MediaItem,
  MediaKind,
  ReleaseItem,
  TransferItem,
} from '../types/glassarr';
import { KIND_LABELS, KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

function FeatureArt({item}:{item:MediaItem}){
  const [src,setSrc]=useState(item.backdrop || item.posterUrl);
  if(!src)return null;
  const wide=src!==item.posterUrl;
  return <img className={wide?'feature-wide':'feature-poster'} src={src} alt="" fetchPriority="high"
    onError={()=>setSrc(wide?item.posterUrl:'')}/>;
}

interface DiscoverViewProps {
  media: MediaItem[];
  releases: ReleaseItem[];
  transfers: TransferItem[];
  requests: HouseholdRequest[];
  calendar: CalendarEvent[];
  kindFilter: MediaKind | 'all';
  interfaceMode: InterfaceMode;
  enabledKinds: Record<MediaKind, boolean>;
  onSelectMedia: (id: string) => void;
  onToggleWatchlist: (id: string) => void;
  onGrabRelease: (releaseId: string) => void;
  onRequestMedia: (mediaId: string) => void;
  onApproveRequest: (requestId: string) => void;
  onNavigate: (view: AppView, opts?: { kind?: MediaKind | 'all' }) => void;
}

export const DiscoverView: React.FC<DiscoverViewProps> = ({
  media,
  releases,
  transfers,
  requests,
  calendar,
  kindFilter,
  interfaceMode,
  enabledKinds,
  onSelectMedia,
  onToggleWatchlist,
  onGrabRelease,
  onRequestMedia,
  onApproveRequest,
  onNavigate,
}) => {
  const [releaseSearch, setReleaseSearch] = useState('');
  const [heroIndex, setHeroIndex] = useState(0);
  const [heroPaused, setHeroPaused] = useState(false);

  // Calendar horizontal scroll state
  const calScrollRef = useRef<HTMLDivElement>(null);
  const [canScrollLeft, setCanScrollLeft] = useState(false);
  const [canScrollRight, setCanScrollRight] = useState(false);

  const visibleMedia = useMemo(() => {
    return media.filter((item) => {
      if (!enabledKinds[item.kind]) return false;
      if (kindFilter !== 'all' && item.kind !== kindFilter) return false;
      return true;
    });
  }, [media, kindFilter, enabledKinds]);

  const airingThisWeek = useMemo(() => {
    return calendar.filter((ev) => {
      if (!enabledKinds[ev.kind]) return false;
      if (kindFilter !== 'all' && ev.kind !== kindFilter) return false;
      return true;
    });
  }, [calendar, kindFilter, enabledKinds]);

  // Reset hero slide when filters change
  useEffect(() => {
    setHeroIndex(0);
  }, [kindFilter, visibleMedia.length]);

  const slides = visibleMedia.slice(0, 8);
  const safeHeroIndex = slides.length ? heroIndex % slides.length : 0;
  const spotlight = slides[safeHeroIndex];

  // Auto-advance hero carousel
  useEffect(() => {
    if (slides.length <= 1 || heroPaused || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const timer = window.setInterval(() => {
      setHeroIndex((prev) => (prev + 1) % slides.length);
    }, 6500);
    return () => window.clearInterval(timer);
  }, [slides.length, heroPaused]);

  const handleHeroPrev = useCallback(() => {
    if (slides.length <= 1) return;
    setHeroIndex((prev) => (prev - 1 + slides.length) % slides.length);
  }, [slides.length]);

  const handleHeroNext = useCallback(() => {
    if (slides.length <= 1) return;
    setHeroIndex((prev) => (prev + 1) % slides.length);
  }, [slides.length]);

  const updateCalScrollState = useCallback(() => {
    const el = calScrollRef.current;
    if (!el) return;
    setCanScrollLeft(el.scrollLeft > 4);
    setCanScrollRight(el.scrollLeft + el.clientWidth < el.scrollWidth - 4);
  }, []);

  useEffect(() => {
    updateCalScrollState();
    window.addEventListener('resize', updateCalScrollState);
    return () => window.removeEventListener('resize', updateCalScrollState);
  }, [airingThisWeek.length, updateCalScrollState]);

  const scrollCalendar = (direction: 'left' | 'right') => {
    const el = calScrollRef.current;
    if (!el) return;
    const delta = Math.max(300, Math.round(el.clientWidth * 0.72));
    el.scrollBy({
      left: direction === 'left' ? -delta : delta,
      behavior: 'smooth',
    });
  };

  const filteredReleases = useMemo(() => {
    const q = releaseSearch.trim().toLowerCase();
    return releases
      .filter((r) => {
        if (!enabledKinds[r.kind]) return false;
        if (kindFilter !== 'all' && r.kind !== kindFilter) return false;
        if (!q) return true;
        return (
          r.title.toLowerCase().includes(q) ||
          r.indexer.toLowerCase().includes(q) ||
          r.resolution.toLowerCase().includes(q)
        );
      })
      .slice(0, 4);
  }, [releases, releaseSearch, kindFilter, enabledKinds]);

  const pendingRequests = requests.filter((r) => r.status === 'pending');

  const shelfTitle =
    kindFilter === 'all' ? 'Browse titles' : KIND_LABELS[kindFilter];

  return (
    <div className="space-y-5 sm:space-y-7">
      {spotlight && (
        <section className="discover-feature" aria-roledescription="carousel" aria-label="Featured titles"
          onMouseEnter={() => setHeroPaused(true)} onMouseLeave={() => setHeroPaused(false)}
          onFocus={() => setHeroPaused(true)} onBlur={() => setHeroPaused(false)}>
          <FeatureArt key={spotlight.backdrop || spotlight.posterUrl || spotlight.id} item={spotlight}/>
          <div className="feature-copy">
            <div className="feature-kicker">
              {KIND_SINGULAR[spotlight.kind]}
              {spotlight.cardState !== 'requestable' && spotlight.cardState !== 'unknown' &&
                <span>{cardLabel[spotlight.cardState]}</span>}
            </div>
            <h1>{spotlight.title}</h1>
            <div className="feature-facts">
              {spotlight.score > 0 && <span><Star size={14} fill="currentColor"/>{spotlight.score.toFixed(1)}</span>}
              {[spotlight.year, spotlight.rating, spotlight.runtime, spotlight.genres[0]].filter(Boolean).join('  ·  ')}
            </div>
            {spotlight.releaseNote && spotlight.cardState !== 'available' && <p className="feature-release">{spotlight.releaseNote}</p>}
            {spotlight.synopsis && <p className="feature-description">{spotlight.synopsis}</p>}
            {spotlight.status === 'downloading' && <progress aria-label="Download progress" max={100} value={spotlight.progress ?? 0}/>}
            <div className="feature-actions">
              <button onClick={()=>onSelectMedia(spotlight.id)}>Details <ArrowUpRight size={17}/></button>
              {spotlight.canRequest && <button onClick={()=>onRequestMedia(spotlight.id)}>Request</button>}
              <button aria-label={spotlight.watchlisted?'Remove from Watchlist':'Add to Watchlist'}
                aria-pressed={spotlight.watchlisted} onClick={()=>onToggleWatchlist(spotlight.id)}>
                <Bookmark size={18} fill={spotlight.watchlisted?'currentColor':'none'}/>
                <span>{spotlight.watchlisted?'Saved':'Watchlist'}</span>
              </button>
            </div>
          </div>
          {slides.length>1 && <div className="feature-pager">
            <button aria-label="Previous featured title" onClick={handleHeroPrev}><ChevronLeft size={19}/></button>
            <span>{safeHeroIndex+1} / {slides.length}</span>
            <button aria-label="Next featured title" onClick={handleHeroNext}><ChevronRight size={19}/></button>
          </div>}
        </section>
      )}

      {/* Horizontal Airing & Dropping This Week Strip with Hovering Scroll Arrows */}
      {airingThisWeek.length > 0 && (
        <section className="space-y-3">
          <div className="flex items-center justify-between gap-3">
            <h2 className="font-display text-lg font-semibold text-on-surface flex items-center gap-2">
              <CalendarIcon className="w-4 h-4 text-primary" />
              Airing & Dropping This Week
            </h2>
            <button
              type="button"
              onClick={() => onNavigate('calendar')}
              className="text-xs font-medium text-primary hover:underline inline-flex items-center gap-1"
            >
              Full calendar
              <ArrowUpRight className="w-3.5 h-3.5" />
            </button>
          </div>

          <div className="relative group/cal">
            {/* Subtle edge fade gradients */}
            {canScrollLeft && (
              <div className="pointer-events-none hidden sm:block absolute inset-y-0 left-0 w-12 z-10 bg-gradient-to-r from-[#0F1418] to-transparent" />
            )}
            {canScrollRight && (
              <div className="pointer-events-none hidden sm:block absolute inset-y-0 right-0 w-12 z-10 bg-gradient-to-l from-[#0F1418] to-transparent" />
            )}

            {/* Hovering Left Scroll Arrow */}
            <button
              type="button"
              onClick={() => scrollCalendar('left')}
              disabled={!canScrollLeft}
              aria-label="Scroll calendar left"
              className={`absolute left-2 top-1/2 -translate-y-1/2 z-20 w-9 h-9 rounded-full bg-[#0C1217]/85 backdrop-blur-xl border border-white/15 text-on-surface hover:text-primary hover:border-primary/50 shadow-xl flex items-center justify-center transition-all ${
                canScrollLeft
                  ? 'opacity-85 sm:opacity-0 sm:group-hover/cal:opacity-100 focus:opacity-100'
                  : 'opacity-0 pointer-events-none'
              }`}
            >
              <ChevronLeft className="w-5 h-5" />
            </button>

            {/* Hovering Right Scroll Arrow */}
            <button
              type="button"
              onClick={() => scrollCalendar('right')}
              disabled={!canScrollRight}
              aria-label="Scroll calendar right"
              className={`absolute right-2 top-1/2 -translate-y-1/2 z-20 w-9 h-9 rounded-full bg-[#0C1217]/85 backdrop-blur-xl border border-white/15 text-on-surface hover:text-primary hover:border-primary/50 shadow-xl flex items-center justify-center transition-all ${
                canScrollRight
                  ? 'opacity-85 sm:opacity-0 sm:group-hover/cal:opacity-100 focus:opacity-100'
                  : 'opacity-0 pointer-events-none'
              }`}
            >
              <ChevronRight className="w-5 h-5" />
            </button>

            <div
              ref={calScrollRef}
              onScroll={updateCalScrollState}
              className="flex gap-3.5 overflow-x-auto no-scrollbar scroll-smooth pb-1"
            >
              {airingThisWeek.map((ev) => (
                <button
                  key={ev.id}
                  type="button"
                  onClick={() => onSelectMedia(ev.mediaId)}
                  className="group glass-panel rounded-2xl p-3 flex items-center gap-3.5 min-w-[265px] sm:min-w-[295px] text-left hover:border-primary/45 hover:-translate-y-0.5 transition-all shrink-0"
                >
                  <div className="w-11 h-16 rounded-xl overflow-hidden border border-white/[0.12] shrink-0">
                    <MediaPoster
                      src={ev.posterUrl}
                      alt={ev.title}
                      className="w-full h-full object-cover group-hover:scale-105 transition-transform duration-300"
                    />
                  </div>
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[10px] font-mono uppercase tracking-wider text-on-surface-variant">
                        {ev.dayTag ?? ev.dayGroupLabel.split(',')[0]}
                      </span>
                      <span
                        className={`px-1.5 py-0.5 rounded text-[10px] font-mono ${
                          ev.badgeTone === 'warning'
                            ? 'bg-warning/20 text-warning'
                            : ev.badgeTone === 'tertiary'
                            ? 'bg-tertiary/20 text-tertiary'
                            : 'bg-primary/20 text-primary'
                        }`}
                      >
                        {ev.badgeText}
                      </span>
                    </div>
                    <div className="font-display font-semibold text-sm text-on-surface truncate group-hover:text-primary transition-colors">
                      {ev.title}
                    </div>
                    <div className="text-[11px] font-mono text-on-surface-variant truncate">
                      {ev.statusText}
                    </div>
                  </div>
                </button>
              ))}
            </div>
          </div>
        </section>
      )}

      {/* Media Shelf */}
      {visibleMedia.length > 0 && (
        <section className="space-y-4">
          <div className="flex items-center justify-between gap-3">
            <div>
              <h2 className="font-display text-xl font-semibold text-on-surface">
                {shelfTitle}
              </h2>
            </div>
            <button
              type="button"
              onClick={() => onNavigate('library', { kind: kindFilter })}
              className="text-xs font-medium text-primary hover:underline inline-flex items-center gap-1"
            >
              View library
              <ArrowUpRight className="w-3.5 h-3.5" />
            </button>
          </div>

          <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5 gap-4">
            {visibleMedia.map((item) => (
              <MediaShelfCard
                key={item.id}
                item={item}
                onSelect={() => onSelectMedia(item.id)}
                onToggleWatchlist={() => onToggleWatchlist(item.id)}
                onRequest={() => onRequestMedia(item.id)}
              />
            ))}
          </div>
        </section>
      )}

      {/* Pro-mode Bento: Built-in Release Search + Active Transfers & Household Requests */}
      <section className="grid grid-cols-1 xl:grid-cols-12 gap-5">
        {interfaceMode === 'pro' && (
          <div className="xl:col-span-7 glass-panel rounded-3xl p-5 sm:p-6 space-y-4">
            <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
              <div>
                <h3 className="font-display text-lg font-semibold text-on-surface">
                  Built-in Release Search
                </h3>
                <p className="text-xs text-on-surface-variant">
                  Release choices for your active requests
                </p>
              </div>
              <div className="relative w-full sm:w-56">
                <Search className="w-3.5 h-3.5 text-on-surface-variant absolute left-3 top-1/2 -translate-y-1/2" />
                <input
                  type="text"
                  value={releaseSearch}
                  onChange={(e) => setReleaseSearch(e.target.value)}
                  placeholder="Filter releases…"
                  className="w-full pl-8 pr-3 py-1.5 rounded-xl glass-well text-xs text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none focus:border-primary/50"
                />
              </div>
            </div>

            <div className="space-y-2.5">
              {filteredReleases.map((rel) => (
                <div
                  key={rel.id}
                  className="rounded-2xl p-3.5 glass-well hover:border-primary/35 transition-colors flex flex-col sm:flex-row sm:items-center justify-between gap-3"
                >
                  <div className="min-w-0 space-y-1">
                    <div className="text-xs font-mono text-on-surface truncate">{rel.title}</div>
                    <div className="flex flex-wrap items-center gap-2 text-[11px] text-on-surface-variant font-mono">
                      <span className="px-1.5 py-0.5 rounded bg-primary/15 text-primary">
                        {rel.resolution}
                      </span>
                      <span>{rel.indexer}</span>
                      <span>·</span>
                      <span>{rel.size}</span>
                      <span>·</span>
                      <span
                        className={
                          rel.healthTone === 'success' ? 'text-success' : 'text-warning'
                        }
                      >
                        {rel.healthLabel}
                      </span>
                    </div>
                  </div>
                  <button
                    type="button"
                    disabled={!rel.selectable || rel.installed || rel.grabbed}
                    onClick={() => onGrabRelease(rel.id)}
                    className={`px-3 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 shrink-0 transition-all ${
                      !rel.selectable || rel.installed || rel.grabbed
                        ? 'bg-success/15 text-success border border-success/30 cursor-default'
                        : 'bg-primary/20 text-primary border border-primary/35 hover:bg-primary hover:text-[#07131C]'
                    }`}
                  >
                    {rel.installed ? (
                      <>
                        <Check className="w-3.5 h-3.5" />
                        Installed
                      </>
                    ) : rel.grabbed ? (
                      <>
                        <Clock className="w-3.5 h-3.5" />
                        Queued
                      </>
                    ) : (
                      <>
                        <Download className="w-3.5 h-3.5" />
                        Grab
                      </>
                    )}
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        <div
          className={`${
            interfaceMode === 'pro' ? 'xl:col-span-5' : 'xl:col-span-12'
          } space-y-5`}
        >
          {/* Active Transfers Card with Shimmer Bars */}
          <div className="glass-panel rounded-3xl p-5 space-y-3.5">
            <div className="flex items-center justify-between">
              <h3 className="font-display text-base font-semibold text-on-surface flex items-center gap-2">
                <Radio className="w-4 h-4 text-primary" />
                Active Transfers
              </h3>
              <span className="text-[11px] font-mono text-on-surface-variant">
                {transfers.length} running
              </span>
            </div>

            {transfers.length === 0 ? (
              <div className="text-xs text-on-surface-variant py-4 text-center">
                No active transfers in the loaded requests.
              </div>
            ) : (
              <div className="space-y-3">
                {transfers.map((tr) => (
                  <div key={tr.id} className="rounded-xl p-3 glass-well space-y-1.5">
                    <div className="flex items-center justify-between text-xs">
                      <span className="font-medium text-on-surface truncate">{tr.title}</span>
                      <span className="font-mono text-primary shrink-0 ml-2">
                        {tr.progress == null ? "Downloading" : `${tr.progress}%`} · {tr.eta}
                      </span>
                    </div>
                    <div className="h-1.5 rounded-full bg-surface-container-highest/90 overflow-hidden">
                      <div
                        className={`h-full rounded-full ${
                          tr.tone === 'tertiary'
                            ? 'progress-shimmer-tertiary'
                            : 'progress-shimmer'
                        }`}
                        style={{ width: `${tr.progress ?? 0}%` }}
                      />
                    </div>
                    <div className="flex items-center justify-between text-[11px] font-mono text-on-surface-variant">
                      <span>{tr.client}</span>
                      <span>{tr.subtitle}</span>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          {/* Pending Requests Card */}
          <div className="glass-panel rounded-3xl p-5 space-y-3.5">
            <div className="flex items-center justify-between">
              <h3 className="font-display text-base font-semibold text-on-surface flex items-center gap-2">
                <Inbox className="w-4 h-4 text-tertiary" />
                Pending Requests
              </h3>
              <button
                type="button"
                onClick={() => onNavigate('requests')}
                className="text-xs text-primary hover:underline"
              >
                Manage all
              </button>
            </div>

            {pendingRequests.length === 0 ? (
              <div className="text-xs text-on-surface-variant py-3 text-center">
                No household requests waiting for approval.
              </div>
            ) : (
              <div className="space-y-2.5">
                {pendingRequests.slice(0, 3).map((req) => (
                  <div
                    key={req.id}
                    className="flex items-center justify-between gap-3 rounded-2xl p-2.5 glass-well"
                  >
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-on-surface truncate">
                        {req.title}
                      </div>
                      <div className="text-[11px] text-on-surface-variant">
                        {req.requestedBy} · {KIND_SINGULAR[req.kind]} · {req.quality}
                      </div>
                    </div>
                    {req.canManage && <button
                      type="button"
                      onClick={() => onApproveRequest(req.id)}
                      className="px-3 py-1.5 rounded-xl bg-success/15 text-success border border-success/30 hover:bg-success hover:text-[#08150D] text-xs font-medium transition-colors shrink-0"
                    >
                      Approve
                    </button>}
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </section>
    </div>
  );
};

interface MediaShelfCardProps {
  item: MediaItem;
  onSelect: () => void;
  onToggleWatchlist: () => void;
  onRequest: () => void;
}

const MediaShelfCard: React.FC<MediaShelfCardProps> = ({
  item,
  onSelect,
  onToggleWatchlist,
  onRequest,
}) => {
  const episodePct =
    item.unitsTotal && item.unitsTotal > 0
      ? Math.round(((item.unitsHave ?? 0) / item.unitsTotal) * 100)
      : null;

  const statusPill = () => (
    <span className={`px-2 py-0.5 rounded-md border text-[10px] font-mono font-medium backdrop-blur-md ${
      item.cardState === 'available' ? 'bg-success/20 border-success/35 text-success'
      : item.cardState === 'requested' ? 'bg-primary/25 border-primary/40 text-primary'
      : item.cardState === 'partial' ? 'bg-tertiary/25 border-tertiary/40 text-tertiary'
      : 'bg-surface-container-highest/80 border-white/15 text-on-surface-variant'
    }`}>{item.cardState === 'requestable' ? (item.canRequest ? 'Requestable' : 'Not in Library') : cardLabel[item.cardState]}</span>
  );

  return (
    <div data-catalog-id={item.id} data-status={item.cardState} className="group glass-panel rounded-2xl overflow-hidden hover:border-primary/45 hover:-translate-y-1 transition-all duration-200 flex flex-col">
      <div
        onClick={onSelect}
        onKeyDown={event => { if (event.target === event.currentTarget && event.key === 'Enter') onSelect(); }}
        role="link" tabIndex={0} aria-label={`Details for ${item.title}`}
        className="relative aspect-[2/3] w-full overflow-hidden cursor-pointer"
      >
        <MediaPoster
          src={item.posterUrl}
          alt={item.title}
          gradient={item.accentGradient}
          className="w-full h-full object-cover group-hover:scale-[1.04] transition-transform duration-300"
        />
        <div className="absolute inset-x-0 top-0 p-2.5 flex items-center justify-between gap-1 bg-gradient-to-b from-black/75 to-transparent">
          {statusPill()}
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onToggleWatchlist();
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
        <div className="absolute inset-x-0 bottom-0 p-3 bg-gradient-to-t from-[#0A0E12] via-[#0A0E12]/70 to-transparent">
          <div className="text-[10px] font-mono uppercase tracking-wider text-primary/90">
            {KIND_SINGULAR[item.kind]} · {item.year}
          </div>
          <div className="font-display font-semibold text-sm text-on-surface truncate mt-0.5">
            {item.title}
          </div>
          {episodePct !== null && (
            <div className="mt-1.5 h-1 rounded-full bg-white/15 overflow-hidden">
              <div
                className="h-full rounded-full bg-primary"
                style={{ width: `${episodePct}%` }}
              />
            </div>
          )}
        </div>
      </div>

      <div className="p-3 flex items-center justify-between gap-2 border-t border-white/[0.06] mt-auto">
        <span className="text-[11px] font-mono text-on-surface-variant truncate">
          {item.qualityLabel}
        </span>
        {item.canRequest ? (
          <button
            type="button"
            onClick={onRequest}
            className="text-[11px] font-medium text-primary hover:underline shrink-0 min-h-11 min-w-11"
          >
            Request
          </button>
        ) : (
          <span className="text-[11px] font-mono text-on-surface-variant/80 shrink-0">
            {item.fileSize}
          </span>
        )}
      </div>
    </div>
  );
};