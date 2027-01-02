import { cardLabel } from '../status';
import React from 'react';
import {Journey} from './Journey';
import { SeasonBrowser } from './SeasonBrowser';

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
import {RequestActivity} from './RequestActivity';
import { MediaItem, ReleaseItem, HouseholdRequest } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

interface MediaDetailViewProps {
  item: MediaItem;
  activity?: HouseholdRequest;
  stale?: boolean;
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
  item, activity, stale,
  releases,
  onBack, onRequest,
  onToggleWatchlist,
  onToggleMonitor,
  onToggleEpisodeMonitor,
  onGrabRelease,
  onReportIssue,
}) => {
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

      {/* Title artwork */}
      <section className="detail-heading relative rounded-3xl overflow-hidden glass-hero bg-surface-container/60">
        <img
          src={item.backdrop || item.posterUrl}
          alt=""
          aria-hidden="true"
          className="absolute inset-0 w-full h-full object-cover detail-cover pointer-events-none"
        />
        <div className={`absolute inset-0 bg-gradient-to-br ${item.accentGradient} opacity-70`} />
        <div className="absolute inset-0 bg-gradient-to-t from-[#090D11]/95 via-[#090D11]/78 to-[#090D11]/40" />

        <div className="relative z-10 p-6 sm:p-8 flex flex-col md:flex-row gap-6 lg:gap-8">
          <div className="self-center md:self-start w-40 sm:w-48 aspect-[2/3] rounded-2xl overflow-hidden border border-white/[0.16] shadow-2xl shrink-0">
            <MediaPoster
              src={item.posterUrl}
              alt={item.title}
              gradient={item.accentGradient}
              className="w-full h-full object-contain"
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

            {activity && item.kind==='movie' && <RequestActivity req={activity} stale={stale}/>}
            {(item.qualityProfile || item.formatCodec || item.fileSize || item.unitsTotal!==undefined) &&
              <div className="flex flex-wrap gap-x-6 gap-y-3">
                {item.qualityProfile && <SpecCard label="Profile" value={item.qualityProfile} />}
                {item.formatCodec && <SpecCard label="Codec / Audio" value={item.formatCodec} />}
                {item.fileSize && <SpecCard label="File size" value={item.fileSize} />}
                {item.unitsTotal!==undefined && <SpecCard label="Progress" value={`${item.unitsHave??0} of ${item.unitsTotal} ${item.unitLabel??'episodes'}`} />}
              </div>}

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

      {item.kind !== 'movie' && <div className="episode-board"><SeasonBrowser id={item.id} refreshKey={item} onToggle={ep=>onToggleEpisodeMonitor(item.id,ep)} />
        <aside className="space-y-4">
          <section className="glass-panel p-5 rounded-2xl">
            <h2 className="font-semibold mb-3">Availability</h2>
            <p className="text-sm text-primary">{cardLabel[item.cardState]}</p>
            {item.seasonsCount!=null&&<p className="text-sm mt-2">{item.seasonsCount} seasons</p>}
            {item.qualityLabel&&<p className="text-sm mt-2">{item.qualityLabel}</p>}
          </section>
          {activity&&<section className="glass-panel p-5 rounded-2xl">
            <h2 className="font-semibold">Request progress</h2>
            <Journey item={activity}/><p className="text-sm">{activity.statusText}</p>
            <RequestActivity req={activity} stale={stale}/>
          </section>}
        </aside></div>}

      {matchingReleases.length>0 && <section className="glass-panel rounded-3xl p-5 sm:p-6 space-y-4">
        <h2 className="font-display text-lg font-semibold">Indexed Releases · {matchingReleases.length}</h2>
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
      </section>}
    </div>
  );
};

const SpecCard: React.FC<{ label: string; value: string }> = ({ label, value }) => (
  <div className="min-w-0">
    <div className="text-[10px] font-mono uppercase tracking-wider text-on-surface-variant">
      {label}
    </div>
    <div className="text-xs font-medium text-on-surface truncate mt-0.5">{value}</div>
  </div>
);
