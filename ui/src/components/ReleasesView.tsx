import { matchesTitle } from '../titleSearch';
import React, { useMemo, useState } from 'react';
import { Search, Download, Check, Clock, ShieldCheck, Settings } from 'lucide-react';
import { MediaKind, ReleaseItem } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';

import type { SearchJob } from '../api';

interface ReleasesViewProps {
  jobs: SearchJob[];
  selected: number;
  onSelect: (id:number) => void;
  onRecover: (job:SearchJob, confirmAbsent:boolean) => Promise<boolean>;
  onSearch: (id:number) => Promise<boolean>;
  releases: ReleaseItem[];
  onGrabRelease: (id: string) => void;
  onOpenIndexerSettings: () => void;
}

type ProtocolFilter = 'all' | 'usenet' | 'torrent' | '4k';

function Recovery({job,onRecover}:{job:SearchJob; onRecover:ReleasesViewProps['onRecover']}) {
  const [busy,setBusy] = useState(false);
  const [absent,setAbsent] = useState(false);
  async function check(confirm:boolean) {
    setBusy(true);
    try { setAbsent(await onRecover(job,confirm)); }
    finally { setBusy(false); }
  }
  const style = 'rounded-xl px-4 py-3 bg-primary text-on-primary font-semibold disabled:opacity-50';
  return <div className="space-y-2 rounded-xl bg-surface-container p-4">
    <p role="status">{absent
      ? 'No match found. Check the client queue and history yourself before clearing this selection. Clearing does not start another download.'
      : 'Submission unconfirmed. Check for an existing download to resume tracking without submitting again.'}</p>
    <div className="flex flex-wrap gap-2">
      <button type="button" className={style} disabled={busy} onClick={()=>check(false)}>Check download client</button>
      {absent && <button type="button" className={style} disabled={busy} onClick={()=>check(true)}>I checked queue and history: no download</button>}
    </div>
  </div>;
}

export const ReleasesView: React.FC<ReleasesViewProps> = ({
  releases, jobs, selected, onSelect, onSearch, onRecover,
  onGrabRelease,
  onOpenIndexerSettings,
}) => {
  const [query, setQuery] = useState('');
  const [protocolFilter, setProtocolFilter] = useState<ProtocolFilter>('all');
  const [kindFilter, setKindFilter] = useState<MediaKind | 'all'>('all');

  const [searching,setSearching] = useState(false);
  const job = jobs.find(j=>j.id===selected);
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return releases.filter((r) => {
      if (job && !r.id.startsWith(`${job.id}:`)) return false;
      if (protocolFilter === 'usenet' && r.protocol !== 'usenet') return false;
      if (protocolFilter === 'torrent' && r.protocol !== 'torrent') return false;
      if (protocolFilter === '4k' && !r.resolution.includes('2160p')) return false;
      if (kindFilter !== 'all' && r.kind !== kindFilter) return false;
      if (q) {
        return (
          matchesTitle(r.title, q) ||
          r.indexer.toLowerCase().includes(q) ||
          r.resolution.toLowerCase().includes(q)
        );
      }
      return true;
    });
  }, [releases, query, protocolFilter, kindFilter, job]);

  return (
    <div className="space-y-6">
      <div className="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            Releases & Indexers
          </h1>
          <p className="text-sm text-on-surface-variant mt-1">
            Search indexers or filter saved results for active requests
          </p>
        </div>

        <button
          type="button"
          onClick={onOpenIndexerSettings}
          className="px-3.5 py-2 rounded-xl bg-surface-container/75 border border-outline-variant/40 text-xs font-medium text-on-surface hover:border-primary/45 inline-flex items-center gap-2 self-start sm:self-auto"
        >
          <Settings className="w-3.5 h-3.5 text-primary" />
          Connection status
        </button>
      </div>

      {jobs.length > 0 && (
        <section className="space-y-2 text-sm">
          <div className="flex flex-col sm:flex-row gap-3">
            <select aria-label="Request or episode" value={job?.id ?? 0} disabled={searching}
              className="min-w-0 flex-1 rounded-xl p-3 bg-surface-container text-on-surface"
              onChange={e=>onSelect(Number(e.target.value))}>
              <option value={0}>Default results per request</option>
              {jobs.map(j=><option key={j.id} value={j.id}>{j.label}</option>)}
            </select>
            <button type="button" disabled={!job?.configured || job.uncertain || searching}
              className="rounded-xl px-4 py-3 bg-primary text-on-primary font-semibold disabled:opacity-50"
              onClick={async ()=>{
                if (!job) return;
                setSearching(true);
                try { await onSearch(job.id); } finally { setSearching(false); }
              }}>{searching ? 'Searching…' : 'Search indexers'}</button>
          </div>
          {job?.uncertain && <Recovery key={`${job.id}:${job.releaseId}`} job={job} onRecover={onRecover} />}
          <p className="text-on-surface-variant">{!job ? 'Choose a request or episode to search.' :
            !job.configured ? 'Enable an indexer to search.' :
            `Built-in search · Configured download protocols: ${job.protocols.join(', ') || 'none'}`}</p>
        </section>
      )}

      {/* Filter Bar */}
      <div className="flex flex-col md:flex-row md:items-center justify-between gap-3">
        <div className="relative flex-1 max-w-md">
          <Search className="w-4 h-4 text-on-surface-variant absolute left-3.5 top-1/2 -translate-y-1/2" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter by release, resolution or indexer…"
            className="w-full pl-10 pr-4 py-2 rounded-xl bg-surface-container/75 border border-outline-variant/35 text-sm text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none focus:border-primary/50"
          />
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {(
            [
              { id: 'all', label: 'All' },
              { id: '4k', label: '4K / 2160p' },
              { id: 'usenet', label: 'Usenet' },
              { id: 'torrent', label: 'Torrents' },
            ] as { id: ProtocolFilter; label: string }[]
          ).map((pf) => (
            <button
              key={pf.id}
              type="button"
              onClick={() => setProtocolFilter(pf.id)}
              className={`px-3 py-1.5 rounded-xl text-xs font-medium border transition-colors ${
                protocolFilter === pf.id
                  ? 'bg-primary/20 border-primary/40 text-primary'
                  : 'bg-surface-container/60 border-outline-variant/30 text-on-surface-variant hover:text-on-surface'
              }`}
            >
              {pf.label}
            </button>
          ))}

          <select
            value={kindFilter}
            onChange={(e) => setKindFilter(e.target.value as MediaKind | 'all')}
            className="px-3 py-1.5 rounded-xl bg-surface-container/75 border border-outline-variant/35 text-xs text-on-surface focus:outline-none focus:border-primary/50"
          >
            <option value="all">All media</option>
            <option value="movie">Movies</option>
            <option value="tv">TV Shows</option>
            <option value="anime">Anime</option>
          </select>
        </div>
      </div>

      {/* Results Table / Cards */}
      <div className="rounded-3xl bg-surface-container/65 backdrop-blur-xl border border-outline-variant/35 overflow-hidden divide-y divide-outline-variant/20">
        {filtered.length === 0 ? (
          <div className="p-12 text-center text-sm text-on-surface-variant">
            No indexed releases match your current filters.
          </div>
        ) : (
          filtered.map((rel) => (
            <div
              key={rel.id}
              className="p-4 flex flex-col lg:flex-row lg:items-center justify-between gap-4 hover:bg-surface-container-high/35 transition-colors"
            >
              <div className="min-w-0 space-y-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="px-2 py-0.5 rounded-md bg-primary/15 text-primary text-[11px] font-mono">
                    {rel.resolution}
                  </span>
                  <span className="px-2 py-0.5 rounded-md bg-surface-container-highest/80 text-on-surface-variant text-[11px] font-mono">
                    {KIND_SINGULAR[rel.kind]}
                  </span>
                  {rel.freeleech && (
                    <span className="px-2 py-0.5 rounded-md bg-success/15 text-success text-[11px] font-mono">
                      Freeleech
                    </span>
                  )}
                  {rel.score !== undefined && (
                    <span className="px-2 py-0.5 rounded-md bg-tertiary/15 text-tertiary text-[11px] font-mono inline-flex items-center gap-1">
                      <ShieldCheck className="w-3 h-3" />
                      Score {rel.score}
                    </span>
                  )}
                </div>

                <div className="text-xs sm:text-sm font-mono text-on-surface break-all">
                  {rel.title}
                </div>

                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] font-mono text-on-surface-variant">
                  <span>{rel.indexer}</span>
                  <span>·</span>
                  <span className="uppercase">{rel.protocol}</span>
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
                className={`px-4 py-2 rounded-xl text-xs font-semibold inline-flex items-center justify-center gap-1.5 shrink-0 transition-all ${
                  !rel.selectable || rel.installed || rel.grabbed
                    ? 'bg-success/15 text-success border border-success/30 cursor-default'
                    : 'bg-primary text-[#07131C] hover:brightness-110'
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
                    Grab Release
                  </>
                )}
              </button>
            </div>
          ))
        )}
      </div>
    </div>
  );
};
