import { cardLabel } from '../status';
import React from 'react';
import { api } from '../api';
import { rows, text, validId } from '../hub';
import type { Episode } from '../types/glassarr';
import {
  ArrowLeft,
  ArrowRight,
  Bookmark,
  Check,
  CheckCircle2,
  Clock,
  Download,
  Eye,
  EyeOff,
  Star,
  AlertCircle,
} from 'lucide-react';
import { MediaItem, ReleaseItem } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

interface MediaDetailViewProps {
  item: MediaItem;
  releases: ReleaseItem[];
  onBack: () => void;
  onRequest: (id: string) => void;
  onToggleWatchlist: (id: string) => void;
  onToggleMonitor: (id: string) => void;
  onToggleEpisodeMonitor: (mediaId: string, episode: Episode) => void;
  onGrabRelease: (releaseId: string) => void;
  onReportIssue: (item: MediaItem) => void;
}

export const MediaDetailView: React.FC<MediaDetailViewProps> = ({
  item,
  releases,
  onBack, onRequest,
  onToggleWatchlist,
  onToggleMonitor,
  onToggleEpisodeMonitor,
  onGrabRelease,
  onReportIssue,
}) => {
  const seasons = item.seasonNumbers ?? [];
  const [season,setSeason] = React.useState(seasons.find(n=>n>0) ?? seasons[0]);
  const [page,setPage] = React.useState(1);
  const [episodes,setEpisodes] = React.useState<Episode[]>([]);
  const [more,setMore] = React.useState(false);
  const [message,setMessage] = React.useState('');
  React.useEffect(()=>{
    if (season == null) return;
    const controller = new AbortController();
    setEpisodes([]); setMore(false); setMessage('Loading episodes…');
    api(`catalog/${item.id}/episodes?season=${season}&page=${page}`,controller.signal).then(data=>{
      if (controller.signal.aborted) return;
      const entries = rows(data.items).filter(e=>e.season===season && validId(e.number)).map(e=>({
        id:`${season}:${e.number}`,season,number:e.number,title:text(e.name),airDate:text(e.airDate),
        page, canMonitor:data.canMonitor===true && typeof e.requestedByYou==='boolean',
        downloaded:e.inLibrary===true,monitored:e.requestedByYou===true,
        quality:e.inLibrary ? 'Downloaded' : e.requestedByYou ? 'Requested' : 'Not in library',
      }));
      setEpisodes(entries); setMore(data.hasMore===true); setMessage(entries.length ? '' : 'No listed episodes.');
    }).catch(()=>{ if (!controller.signal.aborted) setMessage('Episode information unavailable.'); });
    return ()=>controller.abort();
  },[item,season,page]);
  const matchingReleases = releases.filter((r) => r.mediaId === item.id);

  return (
    <div className="space-y-6">
      <button
        type="button"
        onClick={onBack}
        className="inline-flex items-center gap-2 text-xs font-medium text-on-surface-variant hover:text-on-surface transition-colors"
      >
        <ArrowLeft className="w-4 h-4" />
        Back
      </button>

      {/* Frosted Detail Banner with Full-Bleed Blurred Poster Backdrop */}
      <section className="relative rounded-3xl overflow-hidden glass-hero bg-surface-container/60">
        <img
          src={item.posterUrl}
          alt=""
          aria-hidden="true"
          className="absolute inset-0 w-full h-full object-cover scale-125 blur-3xl opacity-35 saturate-150 pointer-events-none"
        />
        <div className={`absolute inset-0 bg-gradient-to-br ${item.accentGradient} opacity-70`} />
        <div className="absolute inset-0 bg-gradient-to-t from-[#090D11]/95 via-[#090D11]/78 to-[#090D11]/40" />

        <div className="relative z-10 p-6 sm:p-8 flex flex-col md:flex-row gap-6 lg:gap-8">
          <div className="w-40 sm:w-48 aspect-[2/3] rounded-2xl overflow-hidden border border-white/[0.16] shadow-2xl shrink-0">
            <MediaPoster
              src={item.posterUrl}
              alt={item.title}
              gradient={item.accentGradient}
              className="w-full h-full object-cover"
            />
          </div>

          <div className="flex-1 space-y-4">
            <div className="flex flex-wrap items-center gap-2 text-xs font-mono">
              <span className="px-2.5 py-1 rounded-lg bg-primary/20 border border-primary/40 text-primary">
                {KIND_SINGULAR[item.kind]}
              </span>
              <span className="px-2.5 py-1 rounded-lg glass-well text-on-surface-variant">
                {[item.year, item.rating, item.runtime, item.seasonsCount && `${item.seasonsCount} season${item.seasonsCount === 1 ? '' : 's'}`].filter(Boolean).join(' · ')}
              </span>
              <span className="px-2.5 py-1 rounded-lg glass-well text-tertiary inline-flex items-center gap-1">
                <Star className="w-3 h-3 fill-tertiary text-tertiary" />
                {item.score.toFixed(1)}
              </span>
              {item.creatorOrNetwork && (
                <span className="px-2.5 py-1 rounded-lg glass-well text-on-surface-variant">
                  {item.creatorOrNetwork}
                </span>
              )}
            </div>

            <h1 className="font-display text-3xl sm:text-4xl font-semibold text-on-surface tracking-tight">
              {item.title}
            </h1>

            <p className="text-sm sm:text-base text-on-surface-variant/95 max-w-3xl leading-relaxed">
              {item.synopsis}
            </p>

            <div className="flex flex-wrap gap-2">
              {item.genres.map((g) => (
                <span
                  key={g}
                  className="px-2.5 py-1 rounded-lg bg-white/[0.06] border border-white/[0.09] text-xs text-on-surface-variant"
                >
                  {g}
                </span>
              ))}
            </div>

            {/* Membership and release evidence come from the same card as Discover. */}
            <div className="rounded-2xl p-3.5 glass-well flex flex-col sm:flex-row sm:items-center justify-between gap-3">
              <span className="text-xs text-on-surface-variant">{item.releaseNote || item.qualityLabel}</span>
              {item.canRequest ? (
                <button type="button" onClick={() => onRequest(item.id)} className="bg-primary text-on-primary rounded-xl px-4 py-2 min-h-11 text-sm font-semibold">Request</button>
              ) : <span className="rounded-lg border border-primary/35 bg-primary/15 px-2.5 py-1 text-xs text-primary" role="status">{(item.cardState === 'requestable' && !item.canRequest ? 'Not in Library' : cardLabel[item.cardState])}</span>}
            </div>

            {/* Technical Specs Strip */}
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
              <SpecCard label="Profile" value={item.qualityProfile} />
              <SpecCard label="Codec / Audio" value={item.formatCodec} />
              <SpecCard label="Footprint" value={item.fileSize} />
              <SpecCard
                label="Progress"
                value={
                  item.unitsTotal !== undefined
                    ? `${item.unitsHave ?? 0}/${item.unitsTotal} ${item.unitLabel ?? 'Ep'}`
                    : (item.cardState === 'requestable' && !item.canRequest ? 'Not in Library' : cardLabel[item.cardState])
                }
              />
            </div>

            {/* Actions */}
            <div className="flex flex-wrap items-center gap-2.5 pt-1">
              <button
                type="button"
                onClick={() => onToggleWatchlist(item.id)}
                className={`px-4 py-2 rounded-xl border text-xs font-medium inline-flex items-center gap-2 transition-all ${
                  item.watchlisted
                    ? 'bg-primary/20 border-primary/45 text-primary'
                    : 'bg-white/[0.06] border-white/[0.12] text-on-surface hover:border-primary/45'
                }`}
              >
                <Bookmark className={`w-4 h-4 ${item.watchlisted ? 'fill-primary' : ''}`} />
                {item.watchlisted ? 'Watchlisted' : 'Add to Watchlist'}
              </button>

              {item.canMonitor && <button
                type="button"
                onClick={() => onToggleMonitor(item.id)}
                className={`px-4 py-2 rounded-xl border text-xs font-medium inline-flex items-center gap-2 transition-all ${
                  item.monitored
                    ? 'bg-success/15 border-success/35 text-success'
                    : 'bg-white/[0.06] border-white/[0.12] text-on-surface-variant'
                }`}
              >
                {item.monitored ? <Eye className="w-4 h-4" /> : <EyeOff className="w-4 h-4" />}
                {item.monitored ? 'Monitored' : 'Unmonitored'}
              </button>}

              <button
                type="button"
                onClick={() => onReportIssue(item)}
                className="px-4 py-2 rounded-xl bg-white/[0.05] border border-white/[0.1] text-xs font-medium text-on-surface-variant hover:text-warning hover:border-warning/40 inline-flex items-center gap-2 transition-colors"
              >
                <AlertCircle className="w-4 h-4" />
                Report Issue
              </button>
            </div>
          </div>
        </div>
      </section>

      {/* Episodes with One-Click Monitor Toggles */}
      {season != null && <div className="flex flex-wrap gap-4 items-center">
        <select className="bg-surface text-on-surface p-2" aria-label="Season" value={season}
          onChange={e=>{setPage(1); setSeason(Number(e.target.value));}}>
          {seasons.map(n=><option value={n} key={n}>{n ? `Season ${n}` : 'Specials'}</option>)}
        </select>
        {page>1 && <button onClick={()=>setPage(page-1)}>Previous episodes</button>}
        {more && <button onClick={()=>setPage(page+1)}>More episodes</button>}
        <span role="status">{message}</span>
      </div>}
      {episodes.length > 0 && (
        <section className="glass-panel rounded-3xl p-5 sm:p-6 space-y-4">
          <div className="flex items-center justify-between">
            <h2 className="font-display text-lg font-semibold text-on-surface">
              Episodes ({episodes.filter(e=>e.downloaded).length}/{episodes.length} on this page)
            </h2>
            {item.nextAiring && (
              <span className="text-xs font-mono text-primary">Next: {item.nextAiring}</span>
            )}
          </div>
          <div className="divide-y divide-white/[0.06]">
            {episodes.map((ep) => (
              <div
                key={ep.id}
                className="py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-3"
              >
                <div className="flex items-center gap-3 min-w-0">
                  <button
                    type="button"
                    disabled={!ep.canMonitor}
                    onClick={() => onToggleEpisodeMonitor(item.id, ep)}
                    className={`size-11 grid place-items-center rounded-lg border transition-colors shrink-0 ${
                      ep.monitored
                        ? 'bg-primary/15 border-primary/35 text-primary'
                        : 'glass-well text-on-surface-variant/60 hover:text-on-surface'
                    }`}
                    title={!ep.canMonitor ? 'Monitoring unavailable' : ep.monitored ? 'Unmonitor episode' : 'Request episode'}
                    aria-label={`${!ep.canMonitor ? 'Monitoring unavailable for' : ep.monitored ? 'Unmonitor' : 'Request'} S${ep.season}E${ep.number}`}
                  >
                    {ep.monitored ? <Eye className="w-3.5 h-3.5" /> : <EyeOff className="w-3.5 h-3.5" />}
                  </button>
                  <span className="font-mono text-xs px-2 py-0.5 rounded-md bg-primary/15 text-primary shrink-0">
                    S{String(ep.season).padStart(2, '0')}E{String(ep.number).padStart(2, '0')}
                  </span>
                  <span className="text-sm font-medium text-on-surface truncate">{ep.title}</span>
                </div>
                <div className="flex items-center gap-3 text-xs font-mono text-on-surface-variant pl-10 sm:pl-0">
                  <span>{ep.airDate}</span>
                  {ep.size && <span>{ep.size}</span>}
                  <span
                    className={`px-2 py-0.5 rounded-md ${
                      ep.downloaded
                        ? 'bg-success/15 text-success'
                        : 'glass-well text-on-surface-variant'
                    }`}
                  >
                    {ep.quality ?? (ep.downloaded ? 'Downloaded' : 'Pending')}
                  </span>
                </div>
              </div>
            ))}
          </div>
        </section>
      )}

      {/* Matching Releases */}
      <section className="glass-panel rounded-3xl p-5 sm:p-6 space-y-4">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="font-display text-lg font-semibold text-on-surface">
              Indexed Releases
            </h2>
            <p className="text-xs text-on-surface-variant">
              Release choices for active requests
            </p>
          </div>
          <span className="text-xs font-mono text-on-surface-variant">
            {matchingReleases.length} available
          </span>
        </div>

        {matchingReleases.length === 0 ? (
          <div className="text-xs text-on-surface-variant py-6 text-center">
            No release choices available for this account and title.
          </div>
        ) : (
          <div className="space-y-2.5">
            {matchingReleases.map((rel) => (
              <div
                key={rel.id}
                className="rounded-2xl p-3.5 glass-well flex flex-col sm:flex-row sm:items-center justify-between gap-3"
              >
                <div className="min-w-0 space-y-1">
                  <div className="text-xs font-mono text-on-surface truncate">{rel.title}</div>
                  <div className="flex flex-wrap items-center gap-2 text-[11px] font-mono text-on-surface-variant">
                    <span className="text-primary">{rel.resolution}</span>
                    <span>·</span>
                    <span>{rel.indexer}</span>
                    <span>·</span>
                    <span>{rel.size}</span>
                    <span>·</span>
                    <span className={rel.healthTone === 'success' ? 'text-success' : 'text-warning'}>
                      {rel.healthLabel}
                    </span>
                    <span>·</span>
                    <span>{rel.age}</span>
                  </div>
                </div>

                <button
                  type="button"
                  disabled={!rel.selectable || rel.installed || rel.grabbed}
                  onClick={() => onGrabRelease(rel.id)}
                  className={`px-3.5 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 shrink-0 transition-all ${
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
        )}
      </section>
    </div>
  );
};

const SpecCard: React.FC<{ label: string; value: string }> = ({ label, value }) => (
  <div className="rounded-xl px-3 py-2.5 glass-well">
    <div className="text-[10px] font-mono uppercase tracking-wider text-on-surface-variant">
      {label}
    </div>
    <div className="text-xs font-medium text-on-surface truncate mt-0.5">{value}</div>
  </div>
);
