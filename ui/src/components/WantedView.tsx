import React, { useMemo, useState } from 'react';
import {
  Search,
  RefreshCw,
  FolderInput,
  CheckSquare,
  Square,
  ArrowUpCircle,
  ArrowRight,
  Clock,
} from 'lucide-react';
import { MediaKind, WantedItem } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

interface WantedViewProps {
  wanted: WantedItem[];
  canSearch: boolean;
  removed:boolean;
  onShowRemoved:()=>void;
  onRemoval:(ids:string[],tab:WantedItem['tab'])=>Promise<boolean>;
  onSearchItems: (ids: string[]) => void;
  onImportFile?: (item: WantedItem) => void;
  onSelectMedia: (mediaId: string) => void;
}

export const WantedView: React.FC<WantedViewProps> = ({
  wanted,
  canSearch, removed, onShowRemoved, onRemoval,
  onSearchItems,
  onImportFile,
  onSelectMedia,
}) => {
  const [busy,setBusy]=useState(false);
  const [activeTab, setActiveTab] = useState<'missing' | 'cutoff'>('missing');
  const [kindFilter, setKindFilter] = useState<MediaKind | 'all'>('all');
  const [selectedIds, setSelectedIds] = useState<Record<string, boolean>>({});

  const missingCount = wanted.filter((w) => w.tab === 'missing').length;
  const cutoffCount = wanted.filter((w) => w.tab === 'cutoff').length;

  const visible = useMemo(() => {
    return wanted.filter((item) => {
      if (item.tab !== activeTab) return false;
      if (kindFilter !== 'all' && item.kind !== kindFilter) return false;
      return true;
    });
  }, [wanted, activeTab, kindFilter]);

  const checkedIds = visible.filter((v) => selectedIds[v.id]).map((v) => v.id);
  const allChecked = visible.length > 0 && checkedIds.length === visible.length;

  const toggleAll = () => {
    if (allChecked) {
      setSelectedIds({});
    } else {
      const next: Record<string, boolean> = {};
      visible.forEach((v) => {
        next[v.id] = true;
      });
      setSelectedIds(next);
    }
  };

  const toggleOne = (id: string) => {
    setSelectedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-col md:flex-row md:items-end justify-between gap-4">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            {removed?'Removed from Wanted':'Wanted'}
          </h1>
          <p className="text-sm text-on-surface-variant mt-1">
            Track missing monitored titles and files waiting to meet your quality profile cutoff
          </p>
        </div>

        {canSearch && <div className="flex flex-wrap items-center gap-2">
          {checkedIds.length>0&&<button type="button" className="px-4 py-3 rounded-xl bg-surface-container-high text-primary font-semibold text-sm disabled:opacity-40"
            disabled={busy||checkedIds.length>500}
            onClick={async()=>{
              const count=checkedIds.length;
              const label=count===1?'1 item':count+' items';
              if(!confirm(removed?'Restore '+label+' to Wanted?':'Remove '+label+' from household Wanted? Future searches will stop until restored. Files, requests and active downloads are kept. You can restore these items under Removed.'))return;
              setBusy(true);
              try{if(await onRemoval(checkedIds,activeTab))setSelectedIds({})}finally{setBusy(false)}
            }}>{removed?'Restore':'Remove'} selected ({checkedIds.length})</button>}
          <button type="button" disabled={busy} onClick={onShowRemoved} className="px-3 py-3 rounded-xl glass-panel text-sm">{removed?'Back to Wanted':'Removed'}</button>
          {!removed&&<>
          <button
            type="button"
            disabled={checkedIds.length === 0 || checkedIds.length>500}
            onClick={() => {
              onSearchItems(checkedIds);
              setSelectedIds({});
            }}
            className="px-3.5 py-2 rounded-xl bg-primary/20 border border-primary/40 text-primary text-xs font-medium inline-flex items-center gap-1.5 disabled:opacity-40 hover:bg-primary hover:text-[#07131C] transition-all"
          >
            <Search className="w-3.5 h-3.5" />
            Search selected ({checkedIds.length})
          </button>
          <button
            type="button"
            disabled={visible.length === 0 || visible.length>500}
            onClick={() => onSearchItems(visible.map((v) => v.id))}
            className="px-3.5 py-2 rounded-xl glass-panel text-on-surface text-xs font-medium inline-flex items-center gap-1.5 hover:border-primary/45 disabled:opacity-40 transition-all"
          >
            <RefreshCw className="w-3.5 h-3.5" />
            Search visible ({visible.length})
          </button></>}
        </div>}
      </div>

      {/* Tabs + Kind Dropdown */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="inline-flex items-center p-1 rounded-xl glass-well">
          <button
            type="button"
            aria-pressed={activeTab === 'missing'}
            onClick={() => {
              setActiveTab('missing');
              setSelectedIds({});
            }}
            className={`px-4 py-1.5 rounded-lg text-xs font-medium inline-flex items-center gap-2 transition-all ${
              activeTab === 'missing'
                ? 'bg-primary/20 text-primary border border-primary/40 shadow-[inset_0_1px_0_rgba(255,255,255,0.12)]'
                : 'text-on-surface-variant hover:text-on-surface border border-transparent'
            }`}
          >
            <span>Missing</span>
            <span className="font-mono text-[11px]">{missingCount}</span>
          </button>
          <button
            type="button"
            aria-pressed={activeTab === 'cutoff'}
            onClick={() => {
              setActiveTab('cutoff');
              setSelectedIds({});
            }}
            className={`px-4 py-1.5 rounded-lg text-xs font-medium inline-flex items-center gap-2 transition-all ${
              activeTab === 'cutoff'
                ? 'bg-tertiary/20 text-tertiary border border-tertiary/40 shadow-[inset_0_1px_0_rgba(255,255,255,0.12)]'
                : 'text-on-surface-variant hover:text-on-surface border border-transparent'
            }`}
          >
            <span>Cutoff unmet</span>
            <span className="font-mono text-[11px]">{cutoffCount}</span>
          </button>
        </div>

        <select
          aria-label="Filter wanted media by type"
          value={kindFilter}
          onChange={(e) => setKindFilter(e.target.value as MediaKind | 'all')}
          className="px-3 py-1.5 rounded-xl glass-well text-xs text-on-surface focus:outline-none focus:border-primary/50"
        >
          <option value="all">All types</option>
          <option value="movie">Movies</option>
          <option value="tv">TV Shows</option>
          <option value="anime">Anime</option>
        </select>
      </div>

      {/* Bulk Select Header + Items */}
      <div className="glass-panel rounded-3xl overflow-hidden">
        {canSearch && <div className="px-4 py-3 border-b border-white/[0.06] flex items-center justify-between text-xs text-on-surface-variant">
          <button
            type="button"
            aria-pressed={allChecked}
            disabled={!visible.length}
            onClick={toggleAll}
            className="inline-flex items-center gap-2 hover:text-on-surface transition-colors"
          >
            {allChecked ? (
              <CheckSquare className="w-4 h-4 text-primary" />
            ) : (
              <Square className="w-4 h-4" />
            )}
            <span>Select all visible ({visible.length})</span>
          </button>
          <span className="font-mono text-[11px]">
            {visible.length>500?'Choose up to 500 at once':checkedIds.length+' selected'}
          </span>
        </div>}

        {visible.length === 0 ? (
          <div className="p-12 text-center text-sm text-on-surface-variant">
            No {activeTab === 'missing' ? 'missing items' : 'cutoff upgrades'} in this filter.
          </div>
        ) : (
          <div className="wanted-rows">
            {visible.map((item) => {
              const checked = !!selectedIds[item.id];
              const scorePct =
                item.formatScore !== undefined && item.cutoffScore !== undefined && item.cutoffScore > 0
                  ? Math.max(0, Math.min(100, Math.round((item.formatScore / item.cutoffScore) * 100)))
                  : null;
              return (
                <div
                  key={item.id}
                  className={`p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-4 transition-colors ${
                    checked ? 'bg-primary/[0.06]' : 'hover:bg-white/[0.025]'
                  }`}
                >
                  <div className="flex items-center gap-3.5 min-w-0 flex-1">
                    {canSearch && <button
                      type="button"
                      aria-label={['Select', item.title, item.unit].filter(Boolean).join(' ')}
                      aria-pressed={checked}
                      onClick={() => toggleOne(item.id)}
                      className="text-on-surface-variant hover:text-primary shrink-0"
                    >
                      {checked ? (
                        <CheckSquare className="w-4 h-4 text-primary" />
                      ) : (
                        <Square className="w-4 h-4" />
                      )}
                    </button>}

                    <button
                      type="button"
                      onClick={() => onSelectMedia(item.mediaId)}
                      className="w-11 h-16 rounded-lg overflow-hidden border border-white/[0.12] shrink-0"
                    >
                      <MediaPoster
                        src={item.posterUrl}
                        alt={item.title}
                        className="w-full h-full object-cover"
                      />
                    </button>

                    <div className="min-w-0 flex-1 space-y-1.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          onClick={() => onSelectMedia(item.mediaId)}
                          className="font-display font-semibold text-sm text-on-surface hover:text-primary transition-colors text-left"
                        >
                          {item.title}
                        </button>
                        {item.unit && (
                          <span className="px-1.5 py-0.5 rounded bg-primary/15 text-primary text-[11px] font-mono">
                            {item.unit}
                          </span>
                        )}
                        <span className="px-2 py-0.5 rounded glass-well text-on-surface-variant text-[11px] font-mono">
                          {KIND_SINGULAR[item.kind]}
                        </span>
                        {item.state === 'searching' && (
                          <span className="px-2 py-0.5 rounded bg-primary/20 text-primary text-[11px] font-mono inline-flex items-center gap-1">
                            <Clock className="w-3 h-3 animate-spin" />
                            Searching…
                          </span>
                        )}
                        {item.state === 'upgrade' && (
                          <span className="px-2 py-0.5 rounded bg-tertiary/20 text-tertiary text-[11px] font-mono inline-flex items-center gap-1">
                            <ArrowUpCircle className="w-3 h-3" />
                            Upgrade
                          </span>
                        )}
                      </div>

                      {/* Visual Quality Cutoff Ladder */}
                      {item.tab === 'cutoff' && item.currentQuality && item.cutoffQuality ? (
                        <div className="space-y-1.5 max-w-md">
                          <div className="flex flex-wrap items-center gap-2 text-xs font-mono">
                            <span className="px-2 py-0.5 rounded bg-white/[0.06] text-on-surface-variant">
                              {item.currentQuality}
                            </span>
                            <ArrowRight className="w-3.5 h-3.5 text-tertiary" />
                            <span className="px-2 py-0.5 rounded bg-tertiary/15 border border-tertiary/30 text-tertiary">
                              {item.cutoffQuality}
                            </span>
                            {item.formatScore !== undefined && item.cutoffScore !== undefined && (
                              <span className="text-[11px] text-on-surface-variant">
                                Score {item.formatScore} / {item.cutoffScore}
                              </span>
                            )}
                          </div>
                          {scorePct !== null && (
                            <div className="h-1.5 rounded-full bg-surface-container-highest overflow-hidden">
                              <div
                                className={`h-full rounded-full ${
                                  item.state === 'searching'
                                    ? 'progress-shimmer-tertiary'
                                    : 'bg-tertiary'
                                }`}
                                style={{ width: `${scorePct}%` }}
                              />
                            </div>
                          )}
                        </div>
                      ) : (
                        <div className="space-y-1.5 max-w-md">
                          <div className="text-xs text-on-surface-variant">{item.message}</div>
                          {item.state === 'searching' && (
                            <div className="h-1 rounded-full bg-surface-container-highest overflow-hidden">
                              <div className="h-full w-full rounded-full progress-shimmer" />
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  </div>

                  <div className="flex items-center gap-2 shrink-0 pl-7 sm:pl-0">
                    {canSearch && !removed && <button
                      type="button"
                      aria-label={['Search for',item.title,item.unit].filter(Boolean).join(' ')}
                      onClick={() => onSearchItems([item.id])}
                      className="px-3 py-1.5 rounded-xl bg-primary/15 border border-primary/35 text-primary hover:bg-primary hover:text-[#07131C] text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
                    >
                      <Search className="w-3.5 h-3.5" />
                      Search
                    </button>}
                    {onImportFile && !removed && <button
                      type="button"
                      aria-label={['Import file for',item.title,item.unit].filter(Boolean).join(' ')}
                      onClick={() => onImportFile(item)}
                      className="px-3 py-1.5 rounded-xl glass-well text-on-surface-variant hover:text-on-surface text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
                    >
                      <FolderInput className="w-3.5 h-3.5" />
                      Import file…
                    </button>}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
