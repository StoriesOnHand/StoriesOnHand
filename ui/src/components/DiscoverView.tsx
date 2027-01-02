import { matchesTitle } from '../titleSearch';
import { cardLabel } from '../status';
import React, { useMemo, useState, useEffect, useRef, useCallback } from 'react';
import {
  Play,
  Bookmark,
  Download,
  Sparkles,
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

interface DiscoverViewProps {
  demo?:boolean;
  categories?: React.ReactNode;
  charts?:Record<string,MediaItem[]>;
  local?:boolean;
  media: MediaItem[];
  releases: ReleaseItem[];
  transfers: TransferItem[];
  requests: HouseholdRequest[];
  calendar: CalendarEvent[];
  weekState: 'loading' | 'ready' | 'failed';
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
  demo,categories,media,charts={},local=false,
  releases,
  transfers,
  requests,
  calendar, weekState,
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

  const [year,setYear]=useState(0),[rating,setRating]=useState(0),[status,setStatus]=useState(''),[genre,setGenre]=useState('');
  const all=[...new Map([...visibleMedia,...Object.values(charts).flat()].map(i=>[i.id,i])).values()];
  const genres=[...new Set([...all.flatMap(i=>i.genres),...(genre?[genre]:[])])].sort();
  const filtering=!!(year||rating||status||genre);
  const now=new Date().getFullYear();
  const match=(i:MediaItem)=>(!year||(Number(i.year)>=year&&Number(i.year)<=now))&&i.score>=rating&&(!status||i.cardState===status)&&(!genre||i.genres.includes(genre));
  const clear=()=>{setYear(0);setRating(0);setStatus('');setGenre('')};
  const results=all.filter(match).sort((a,b)=>(Number(b.year)||0)-(Number(a.year)||0)||b.score-a.score);
  const recent=charts.recent??[];
  const demoGroup=(ids:number[])=>ids.flatMap(id=>all.filter(m=>Number(m.id)===id));
  const gallery=demo&&kindFilter==='all'&&all.some(m=>m.id==='8');
  const trends=gallery?demoGroup([2,102,7,4,104,9,106,1,5,6]):charts.trending||[];
  const top=charts.top||[];
  const animePicks=all.filter(m=>m.kind==='anime'&&m.score>0).sort((a,b)=>b.score-a.score).slice(0,14);
  const featuredIds=new Set([...trends,...recent,...top].map(i=>i.id));
  const more=visibleMedia.filter(i=>!featuredIds.has(i.id));
  const fresh=visibleMedia.filter(i=>Number(i.year)>=now-1);
  const slides = (filtering?results:gallery?demoGroup([8,2,102,7,4]):trends.length?trends:recent.length?recent:fresh.length?fresh:visibleMedia).slice(0,8);
  const safeHeroIndex = slides.length ? heroIndex % slides.length : 0;
  const spotlight = slides[safeHeroIndex];

  // Auto-advance hero carousel
  useEffect(() => {
    if (slides.length <= 1 || heroPaused) return;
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
          matchesTitle(r.title, q) ||
          r.indexer.toLowerCase().includes(q) ||
          r.resolution.toLowerCase().includes(q)
        );
      })
      .slice(0, 4);
  }, [releases, releaseSearch, kindFilter, enabledKinds]);

  const pendingRequests = requests.filter((r) => r.status === 'pending');

  const shelfTitle =
    kindFilter === 'all' ? 'Movies, TV Shows & Anime' : KIND_LABELS[kindFilter];

  return (
    <div className={demo?'discovery-layout sample-catalog':'discovery-layout'}>
      <nav aria-label="Discovery categories" className="discover-tools">
        {categories}
        <button className="calendar-shortcut" onClick={()=>onNavigate('calendar')} aria-label="Release calendar"><CalendarIcon size={16}/>Calendar</button>
      <details className="discovery-filter">
        <summary>Filters{filtering&&' ('+results.length+')'}</summary>
        <div>
          <label>Release year<select value={year} onChange={e=>setYear(Number(e.target.value))}>
            <option value={0}>Any year</option>{[now,now-1,now-4,now-9].map(n=><option key={n} value={n}>{n===now?'This year':n+' – '+now}</option>)}
          </select></label>
          <label>Minimum rating<select value={rating} onChange={e=>setRating(Number(e.target.value))}>
            {[0,5,6,7,8,9].map(n=><option key={n} value={n}>{n?n+'+':'Any rating'}</option>)}
          </select></label>
          {!!genres.length&&<label>Genre<select value={genre} onChange={e=>setGenre(e.target.value)}>
            <option value="">Any genre</option>{genres.map(g=><option key={g}>{g}</option>)}
          </select></label>}
          <label>Availability<select value={status} onChange={e=>setStatus(e.target.value)}>
            <option value="">Any status</option><option value="available">In library</option><option value="partial">Partially available</option>
            <option value="requested">Requested</option><option value="requestable">Available on request</option>
          </select></label>
          <button onClick={clear}>Reset filters</button>
        </div>
        <small>Filters apply to loaded titles. Browse categories to explore a wider selection.</small>
      </details>
      </nav>
      {filtering&&!results.length&&<p>No matches in these rows. <button className="underline" onClick={clear}>Clear filters</button></p>}
      {/* Full-Width Rotating Cinematic Hero Carousel */}
      {spotlight && (
        <section
          className="spotlight-panel group/hero relative rounded-3xl overflow-hidden glass-hero bg-[#090D11] min-h-[380px] sm:min-h-[430px] lg:min-h-[470px] flex items-end"
          onMouseEnter={() => setHeroPaused(true)}
          onMouseLeave={() => setHeroPaused(false)}
          onFocus={() => setHeroPaused(true)}
          onBlur={() => setHeroPaused(false)}
          aria-roledescription="carousel"
          aria-label="Featured Movies, TV Shows, and Anime"
        >
          {/* Full-bleed crossfading artwork across the entire hero */}
          {slides.map((slide, idx) => {
            const active = idx === safeHeroIndex;
            return (
              <div
                key={slide.id}
                aria-hidden={!active}
                className={`absolute inset-0 transition-opacity duration-700 ease-out ${
                  active ? 'opacity-100' : 'opacity-0 pointer-events-none'
                }`}
              >
                <img
                  src={slide.backdrop || slide.posterUrl || undefined}
                  alt=""
                  onError={event => {
                    const image = event.currentTarget;
                    if (slide.posterUrl && image.getAttribute('src') !== slide.posterUrl) image.src = slide.posterUrl;
                    else image.hidden = true;
                  }}
                  className={`w-full h-full object-cover object-center transition-transform duration-[6500ms] ease-out ${
                    active ? 'scale-105' : 'scale-100'
                  }`}
                />
                <div
                  className={`absolute inset-0 bg-gradient-to-br ${slide.accentGradient} opacity-15 mix-blend-multiply`}
                />
              </div>
            );
          })}

          {/* Multi-layer scrim for crisp text legibility across any artwork */}
          {demo&&spotlight.title==='The Lantern Coast'?
            <div className="coast absolute inset-0 pointer-events-none" aria-hidden="true">
              {['bg','stars','moon','beam','hill','tower','shade'].map(layer=><div className={layer} key={layer}/>)}
            </div>:<div className="hero-shade absolute inset-0 pointer-events-none" />}

          {/* Hovering Left / Right Carousel Arrows */}
          {slides.length > 1 && (
            <>
              <button
                type="button"
                onClick={handleHeroPrev}
                aria-label="Previous featured title"
                className="absolute left-3 sm:left-4 top-3 sm:top-1/2 sm:-translate-y-1/2 z-20 w-10 h-10 rounded-full bg-[#0C1217]/75 backdrop-blur-xl border border-white/15 text-on-surface hover:text-primary hover:border-primary/50 hover:bg-[#0C1217]/90 shadow-xl flex items-center justify-center opacity-70 sm:opacity-0 sm:group-hover/hero:opacity-100 focus:opacity-100 transition-all"
              >
                <ChevronLeft className="w-5 h-5" />
              </button>
              <button
                type="button"
                onClick={handleHeroNext}
                aria-label="Next featured title"
                className="absolute right-3 sm:right-4 top-3 sm:top-1/2 sm:-translate-y-1/2 z-20 w-10 h-10 rounded-full bg-[#0C1217]/75 backdrop-blur-xl border border-white/15 text-on-surface hover:text-primary hover:border-primary/50 hover:bg-[#0C1217]/90 shadow-xl flex items-center justify-center opacity-70 sm:opacity-0 sm:group-hover/hero:opacity-100 focus:opacity-100 transition-all"
              >
                <ChevronRight className="w-5 h-5" />
              </button>
            </>
          )}

          {/* Hero Content Overlay */}
          <div className="relative z-10 w-full p-5 pt-16 sm:p-8 lg:p-11 flex flex-col gap-5">
            <div className="max-w-2xl space-y-4">
              <div className="spotlight-info flex flex-wrap items-center gap-2 text-xs">
                <span className="px-2.5 py-1 rounded-lg bg-primary/20 border border-primary/40 text-primary font-medium inline-flex items-center gap-1.5 backdrop-blur-md">
                  <Sparkles className="w-3.5 h-3.5" />
                  Featured
                </span>
                {spotlight.cardState !== 'unknown' && (<span className="px-2.5 py-1 rounded-lg bg-success/15 border border-success/35 text-success font-mono backdrop-blur-md">
                  {spotlight.cardState === 'requestable' && !spotlight.canRequest ? 'Not in Library' : cardLabel[spotlight.cardState]}
                </span>)}
              </div>

              <h1 className="font-display text-3xl sm:text-5xl lg:text-6xl font-semibold tracking-tight text-white leading-[1.04] drop-shadow-[0_4px_24px_rgba(0,0,0,0.65)]">
                {spotlight.title}
              </h1>
              <div className="hero-facts"><span className="px-2.5 py-1 rounded-lg bg-black/45 border border-white/10 text-on-surface/90 font-mono backdrop-blur-md">
                  {[KIND_SINGULAR[spotlight.kind], spotlight.year, spotlight.rating, spotlight.runtime].filter(Boolean).join(' · ')}
                </span>
                {spotlight.score > 0 && (<span className="px-2.5 py-1 rounded-lg bg-black/45 border border-white/10 text-tertiary font-mono inline-flex items-center gap-1 backdrop-blur-md">
                  <Star className="w-3 h-3 fill-tertiary text-tertiary" />
                  {spotlight.score.toFixed(1)}
                </span>)}
                {spotlight.genres.slice(0,2).map(g=><span key={g}>{g}</span>)}</div>

              <p className="text-sm sm:text-base text-on-surface/90 max-w-xl leading-relaxed line-clamp-3 drop-shadow-[0_2px_12px_rgba(0,0,0,0.65)]">
                {spotlight.releaseNote && <span className="block font-medium">{spotlight.releaseNote}</span>}
                {spotlight.synopsis}
              </p>

              {spotlight.status === 'downloading' && spotlight.progress!=null && (
                <div className="max-w-sm space-y-1">
                  <div className="flex items-center justify-between text-[11px] font-mono text-primary">
                    <span>Downloading</span>
                    <span>{spotlight.progress ?? 0}%</span>
                  </div>
                  <div className="h-1.5 rounded-full bg-white/15 overflow-hidden">
                    <div
                      className="h-full rounded-full progress-shimmer"
                      style={{ width: `${spotlight.progress ?? 0}%` }}
                    />
                  </div>
                </div>
              )}

              <div className="flex flex-wrap items-center justify-between gap-4 pt-1">
                <div className="spotlight-actions flex flex-wrap items-center gap-3">
                  <button
                    type="button"
                    onClick={() => onSelectMedia(spotlight.id)}
                    className="hero-detail px-5 py-2.5 rounded-xl bg-primary text-[#07131C] font-semibold text-sm inline-flex items-center gap-2 hover:brightness-110 hover:-translate-y-0.5 transition-all shadow-[0_0_26px_rgba(137,206,255,0.3)]"
                  >
                    <Play className="w-4 h-4 fill-current" />
                    Details
                  </button>
                  <button
                    type="button"
                    aria-pressed={spotlight.watchlisted}
                    aria-label={spotlight.watchlisted?'Remove from Watchlist':'Add to Watchlist'}
                    onClick={() => onToggleWatchlist(spotlight.id)}
                    className={`px-4 py-2.5 rounded-xl border text-sm font-medium inline-flex items-center gap-2 backdrop-blur-md transition-all ${
                      spotlight.watchlisted
                        ? 'bg-primary/20 border-primary/45 text-primary'
                        : 'bg-black/40 border-white/15 text-on-surface hover:border-primary/45'
                    }`}
                  >
                    <Bookmark
                      className={`w-4 h-4 ${spotlight.watchlisted ? 'fill-primary' : ''}`}
                    />
                    <span className="sr-only">{spotlight.watchlisted ? 'In Watchlist' : 'Watchlist'}</span>
                  </button>
                  {spotlight.canRequest ? (
                    <button
                      type="button"
                      onClick={() => onRequestMedia(spotlight.id)}
                      className="hero-request px-4 py-2.5 rounded-xl bg-tertiary/20 border border-tertiary/40 text-sm font-medium text-tertiary hover:bg-tertiary hover:text-[#181007] transition-colors backdrop-blur-md"
                    >
                      ＋ Request
                    </button>
                  ) : null}
                </div>
              </div>
            </div>

            {/* Slide Indicator Dots & Counter */}
            {slides.length > 1 && (
              <div className="slide-position flex items-center justify-between gap-4 pt-1 border-t border-white/[0.08]">
                <div className="flex items-center gap-1.5" role="tablist" aria-label="Featured slides">
                  {slides.map((slide, idx) => {
                    const active = idx === safeHeroIndex;
                    return (
                      <button
                        key={slide.id}
                        type="button"
                        role="tab"
                        aria-selected={active}
                        aria-label={`Show ${slide.title}`}
                        onClick={() => setHeroIndex(idx)}
                        className={`h-1.5 rounded-full transition-all duration-300 ${
                          active
                            ? 'w-8 bg-primary shadow-[0_0_10px_rgba(137,206,255,0.6)]'
                            : 'w-2 bg-white/30 hover:bg-white/55'
                        }`}
                      />
                    );
                  })}
                </div>
                <span className="text-[11px] font-mono text-on-surface-variant tabular-nums">
                  {safeHeroIndex + 1} / {slides.length}
                </span>
              </div>
            )}
          </div>
        </section>
      )}

      <ContinueRequests requests={requests} open={()=>onNavigate('requests')} select={onSelectMedia}/>
      {(filtering?[{title:'Filtered titles',items:results}]:[
        {title:local?'Popular now':'Trending Now',items:local&&top.length?[]:trends},
        ...(kindFilter==='all'&&animePicks.length?[{title:gallery?'Popular anime':'Top rated anime',items:gallery?demoGroup([212,202,204,205,206,207,209,201,203]):animePicks}]:[]),
        {title:local?'This year':'Recent premieres',items:recent},
        {title:top.length===50?'Top 50':'Popular picks',items:top,ranked:true}
      ]).map(row=>row.items.length>0&&<PosterRail key={row.title} title={row.title} ranked={'ranked' in row&&!!row.ranked}>
        {row.items.map((item,index)=><div key={item.id}>
          {'ranked' in row&&row.ranked&&<b aria-label={'Rank '+(index+1)}>{index+1}</b>}
          <MediaShelfCard demoCard={demo?(row.title==='Popular anime'?[5,2,6,4,3,8,1,7]:[6,2,8,4,1,7,5,3])[index%8]:undefined} item={item} onSelect={()=>onSelectMedia(item.id)} onToggleWatchlist={()=>onToggleWatchlist(item.id)} onRequest={()=>onRequestMedia(item.id)}/>
        </div>)}
      </PosterRail>)}
      {/* Horizontal This week Strip with Hovering Scroll Arrows */}
      <section aria-label="This week" className="space-y-3">
          <div className="flex items-center justify-between gap-3">
            <h2 className="font-display text-lg font-semibold text-on-surface flex items-center gap-2">
              <CalendarIcon className="w-4 h-4 text-primary" />
              This week
            </h2>
            <button
              type="button"
              onClick={() => onNavigate('calendar')}
              className="text-sm min-h-11 font-medium text-primary hover:underline inline-flex items-center gap-1"
            >
              Full calendar
              <ArrowUpRight className="w-3.5 h-3.5" />
            </button>
          </div>

          {weekState === 'failed' && (
            <p role="status" className="text-sm text-on-surface-variant">
              {airingThisWeek.length ? 'Some releases could not load.' : 'Could not load this week’s releases.'}
            </p>
          )}
          {!airingThisWeek.length && weekState !== 'failed' && (
            <p role="status" className="text-sm text-on-surface-variant">
              {weekState === 'loading' ? 'Loading releases…' : 'No tracked releases this week for this view.'}
            </p>
          )}
          {airingThisWeek.length > 0 && <div className="relative group/cal">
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
          </div>}
        </section>

      {/* Media Shelf */}
      {!filtering&&more.length > 0 && (
        <section className="space-y-4">
          <div className="flex items-center justify-between gap-3">
            <div>
              <h2 className="font-display text-xl font-semibold text-on-surface">
                {featuredIds.size?'Explore more':shelfTitle}
              </h2>
              <p className="text-xs text-on-surface-variant mt-0.5">
                Library and request status from Stories on Hand
              </p>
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
            {more.map((item) => (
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

function PosterRail({title,ranked,children}:{title:string;ranked:boolean;children:React.ReactNode}){
  const [expanded,expand]=useState(false);
  const ref=useRef<HTMLDivElement>(null);
  function scroll(direction:number){
    const el=ref.current;
    if(el)el.scrollBy({left:direction*el.clientWidth*.85,behavior:matchMedia('(prefers-reduced-motion: reduce)').matches?'instant':'smooth'});
  }
  return <section aria-label={title} className="poster-rail">
    <header><h2>{title}</h2>
      <button className="rail-expand" aria-expanded={expanded} onClick={()=>expand(!expanded)}>{expanded?'Show less':'View all ›'}</button>
      <button aria-label={'Previous '+title} onClick={()=>scroll(-1)}><ChevronLeft size={18}/></button>
      <button aria-label={'Next '+title} onClick={()=>scroll(1)}><ChevronRight size={18}/></button>
    </header>
    <div ref={ref} className={(ranked?'numbered ':'')+(expanded?'expanded':'')}>{children}</div>
  </section>
}

interface MediaShelfCardProps {
  demoCard?:number;
  item: MediaItem;
  onSelect: () => void;
  onToggleWatchlist: () => void;
  onRequest: () => void;
}

const MediaShelfCard: React.FC<MediaShelfCardProps> = ({
  demoCard,
  item,
  onSelect,
  onToggleWatchlist,
  onRequest,
}) => {
  const episodePct =
    item.unitsTotal && item.unitsTotal > 0
      ? Math.round(((item.unitsHave ?? 0) / item.unitsTotal) * 100)
      : null;

  const status = item.cardState === 'requestable' && !item.canRequest
    ? 'Not in Library' : cardLabel[item.cardState];
  const watchAction = item.watchlisted ? 'Remove from Watchlist' : 'Add to Watchlist';
  const meta = [KIND_SINGULAR[item.kind], item.year, item.qualityLabel, item.fileSize].filter(Boolean).join(' · ');

  return (
    <article data-catalog-id={item.id} data-status={item.cardState} className="shelf-title">
      <button type="button" className="shelf-details" onClick={onSelect}
        aria-label={`Details for ${item.title}`} title={item.title}>
        <span className="shelf-art">
          {demoCard&&<span className={'sample-art p'+demoCard} aria-hidden="true"/>}
          {item.score>0&&<span className="poster-rating">★ {item.score.toFixed(1)}</span>}
          <MediaPoster src={item.posterUrl} alt="" gradient={item.accentGradient}
            className="w-full h-full object-cover" />
        </span>
        <span className="shelf-name">{item.title}</span>
        <span className="shelf-meta" title={meta}>{meta}</span>
      </button>
      <button type="button" className="shelf-save" onClick={onToggleWatchlist}
        aria-label={`${watchAction} · ${item.title}`} aria-pressed={item.watchlisted} title={watchAction}>
        <Bookmark size={17} className={item.watchlisted ? 'fill-current' : ''} />
      </button>
      {episodePct !== null && (
        <progress className="shelf-progress" aria-label="Episodes in library" max={100} value={episodePct} />
      )}
      <div className="shelf-action">
        {(!item.canRequest || item.cardState !== 'requestable') && <span>{status}</span>}
        {item.canRequest && (
          <button type="button" onClick={onRequest} aria-label={`Request ${item.title}`} title={status}>
            Request
          </button>
        )}
      </div>
    </article>
  );
};

function ContinueRequests({requests,open,select}:{requests:HouseholdRequest[];open:()=>void;select:(id:string)=>void}){
 const current=requests.filter(r=>!['ready','declined'].includes(r.status)).sort((a,b)=>b.transfers.length-a.transfers.length).slice(0,6);
 if(!current.length)return null;
 return <section className="continue"><header><h2>Continue your requests <small className="hidden sm:inline text-xs font-normal text-on-surface-variant">{current.length} active</small></h2><button onClick={open}>All requests →</button></header>
 <div>{current.map(r=>{
 const t=r.transfers[0];
 return <button key={r.id} onClick={()=>r.mediaId?select(r.mediaId):open()}>
 {r.posterUrl&&<img src={r.posterUrl} alt="" loading="lazy"/>}
 <span><strong>{r.title}</strong><small>{t?[t.client,t.progress==null?'Downloading':t.progress+'%',t.eta].join(' · '):r.statusText}</small>
 {t&&<progress max={100} value={t.progress} aria-label={r.title}/>}</span>
 </button>})}</div></section>
}
