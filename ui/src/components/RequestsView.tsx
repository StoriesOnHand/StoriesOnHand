import {Journey} from './Journey';
import {RequestActivity} from './RequestActivity';
import { RequestEpisodes } from './SeasonBrowser';
import { ReleasePicker } from './ReleasePicker';
import React from 'react';
import { Download, Library, FolderInput, Check, X, Plus, Clock, CheckCircle2, Inbox, Ban } from 'lucide-react';
import { HouseholdRequest, MediaKind } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';

interface RequestsViewProps {
  adminCsrf?:string;
  stale?:boolean;
  onRefresh:()=>void;
  query: string;
  status: string;
  onStatus: (value:string)=>void;
  onSearch: (title: string) => void;
  requests: HouseholdRequest[];
  onRemove: (id: string, createdAt: string) => void;
  onStart: (id:string, createdAt:string, catalogId:string)=>void;
  onRetryImport: (id: string, createdAt: string) => void;
  onApprove: (id: string) => void;
  onDecline: (id: string) => void;
  onCreateRequest: () => void;
  onSelectMedia: (mediaId: string) => void;
}

const filters = [
  ['all','All'], ['pending','Pending'], ['saved','Saved'], ['waiting','Waiting'],
  ['searching','Searching'], ['downloading','Downloading'], ['importing','Importing'], ['attention','Needs attention'], ['ready','Ready'],
];

export const RequestsView: React.FC<RequestsViewProps> = ({
  requests, query, onSearch, status, onStatus, adminCsrf, onRefresh, stale,
  onRemove,
  onStart, onRetryImport,
  onApprove,
  onDecline,
  onCreateRequest,
  onSelectMedia,
}) => {
  const [picker,setPicker]=React.useState<HouseholdRequest>();
  const canPick=(req:HouseholdRequest)=>adminCsrf && !!req.mediaId && req.canPick;
  return (
    <div className="space-y-4">
      {picker && adminCsrf && <ReleasePicker req={picker} csrf={adminCsrf} close={()=>{setPicker(undefined);onRefresh()}}/>}
      <div className="flex items-center justify-between gap-2">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            Requests
          </h1>
          <p className="text-sm text-on-surface-variant">Follow every request from approval to your library.</p>
        </div>

        <button
          type="button"
          onClick={onCreateRequest}
          className="px-4 py-2.5 rounded-xl bg-primary text-[#07131C] font-semibold text-xs inline-flex items-center gap-2 hover:brightness-110 transition-all self-start sm:self-auto"
        >
          <Plus className="w-4 h-4" />
          New Request
        </button>
      </div>

      {requests.length>0&&<dl aria-label="Requests shown" className="pipe">
        {['Pending','Approved','Downloading','Importing','Ready'].map((label,i)=>{const Icon=[Clock,Check,Download,FolderInput,Library][i];return <div key={label} className={'stg '+['amber','blue','blue','blue','green'][i]}><dt><span className="n"><Icon size={19}/></span><span className="l">{label}</span></dt><dd><b>{requests.filter(r=>
            (r.phase==='importing'?3:r.status==='ready'?4:r.transfers.length||r.status==='downloading'?2:r.status==='pending'?0:r.status==='declined'||r.phase==='saved'?-1:1)===i).length}</b></dd></div>})}
      </dl>}
      <div className="flex flex-wrap items-center gap-3">
      <form role="search" key={query} className="glass-well flex flex-1 min-w-0 items-center gap-1 rounded-xl p-1"
        onSubmit={event=>{
          event.preventDefault();
          onSearch(String(new FormData(event.currentTarget).get('title') || '').trim());
        }}>
        <input type="search" name="title" defaultValue={query} maxLength={150}
          aria-label="Search all requests" placeholder="Title…"
          className="min-w-0 flex-1 bg-transparent px-2 py-2 text-base text-on-surface"/>
        {query && <button type="button" aria-label="Clear request search" className="p-2"
          onClick={()=>onSearch('')}><X size={18}/></button>}
        <button type="submit" className="rounded-lg text-primary px-2 py-2 text-sm font-semibold">Search</button>
      </form>

      <label className="flex items-center gap-2 text-sm text-on-surface-variant">
        <span className="hidden sm:inline">Status</span>
        <select aria-label="Request status" className="max-w-32 min-h-11 rounded-xl px-2 bg-surface-container text-on-surface border border-outline-variant/40" value={status} onChange={e=>onStatus(e.target.value)}>
          {filters.map(([id,label])=><option key={id} value={id}>{id==='all'?'All statuses':label}</option>)}
        </select>
      </label>
      </div>
      <nav className="request-filters" aria-label="Filter requests">{filters.map(([value,label])=>
        <button key={value} aria-pressed={status===value} onClick={()=>onStatus(value)}>{label}</button>)}</nav>
      {/* Requests List */}
      <div className="space-y-3">
        {requests.length === 0 ? (
          <div className="rounded-3xl p-12 text-center bg-surface-container/60 border border-outline-variant/30">
            <Inbox className="w-8 h-8 text-on-surface-variant/60 mx-auto mb-2" />
            <div className="font-display font-semibold text-on-surface">No matching requests</div>
          </div>
        ) : (
          requests.map((req) => (
            <div
              key={req.id}
              className="request-card rounded-2xl p-4 bg-surface-container/65 backdrop-blur-xl border border-outline-variant/35 space-y-3"
            >
              <div className="rq flex flex-col sm:flex-row sm:items-center justify-between gap-4">
              <div className="rq-group flex items-center gap-4 min-w-0 flex-1">
                <button
                  type="button"
                  disabled={!req.mediaId}
                  onClick={() => req.mediaId && onSelectMedia(req.mediaId)}
                  className="th w-12 h-16 rounded-xl overflow-hidden border border-outline-variant/35 shrink-0"
                >
                  <MediaPoster
                    src={req.posterUrl}
                    alt={req.title}
                    className="w-full h-full object-cover"
                  />
                </button>
                <div className="rq-content min-w-0 space-y-1 flex-1">
                  <div className="who">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-display font-semibold text-base text-on-surface truncate">
                      {req.title}
                    </span>
                    <span className="px-2 py-0.5 rounded-md bg-surface-container-highest/80 border border-outline-variant/35 text-[11px] font-mono text-on-surface-variant">
                      {KIND_SINGULAR[req.kind]}
                    </span>
                    <span className="px-2 py-0.5 rounded-md bg-primary/15 text-primary text-[11px] font-mono">
                      {req.quality}
                    </span>
                  </div>
                  <div className="text-xs text-on-surface-variant">
                    Requested by <span className="text-on-surface font-medium">{req.requestedBy}</span>{' '}
                    · {req.requestedAt}
                    {req.note ? ` · ${req.note}` : ''}
                  </div>
                  {req.scopeLabel&&<p className="text-xs mt-1 break-words">{req.scopeLabel}</p>}
                  </div>
                  <Journey item={req}/>
                  <div className="rq-state">
                  <div className="text-xs text-primary break-words mt-1">{req.statusText}</div>
                  {adminCsrf&&/digital or physical release|home.release date/i.test(req.statusText||'')&&
                    <a className="text-xs text-primary underline" href="/settings?tab=system&panel=server">Review release country and optional fallback</a>}
                  {adminCsrf&&/Requires (?:4K|[0-9]+p)|GB movie limit|outside the selected profile/i.test(req.statusText||'')&&
                    <a className="text-xs text-primary underline" href="/settings?tab=quality">Review resolution and size limits</a>}
                  <RequestActivity req={req} stale={stale}/>
                  {req.retryDetails?.map(d=><div key={d.unit} className="mt-1 text-xs text-on-surface-variant">
                    {d.unit==='TITLE'?'Movie':d.unit} · {d.reason} · Next attempt after {new Date(d.retryAt*1000).toLocaleString()}
                  </div>)}
                  {(canPick(req) || req.canStart || req.canRemove || req.canRetryImport) && (
                    <div className="flex flex-wrap gap-2 pt-2 text-xs font-medium">
                      {req.canStart && req.mediaId && <button type="button" className="rounded-xl bg-primary text-on-primary px-4 py-2.5 font-bold"
                        onClick={()=>req.mediaId&&onStart(req.id,req.createdAt,req.mediaId)}>Start request</button>}
                      {canPick(req) && <button type="button" className="rounded-xl bg-primary/15 text-primary px-4 py-2.5 font-semibold"
                        onClick={()=>setPicker(req)}>Choose release</button>}
                      {req.canRetryImport && (
                        <button type="button" className="rounded-xl bg-primary/15 text-primary px-3 py-2"
                          onClick={() => onRetryImport(req.id, req.createdAt)}>Retry import</button>
                      )}
                      {req.canRemove && (
                        <button type="button" className="rounded-xl border border-outline-variant/40 text-on-surface-variant px-3 py-2"
                          onClick={() => {
                            if (window.confirm(`Remove your request for ${req.title}? Files, active downloads and other viewers’ requests will be kept.`)) onRemove(req.id, req.createdAt);
                          }}>Remove my request</button>
                      )}
                    </div>
                  )}
                  {req.nextCheck && <div className="text-xs text-on-surface-variant">Next metadata check: {req.nextCheck}</div>}


                  <div className="rq-actions flex items-center gap-2 shrink-0">
                {req.status === 'pending' && req.canManage && (
                  <>
                    <button
                      type="button"
                      onClick={() => onApprove(req.id)}
                      className="px-3.5 py-1.5 rounded-xl bg-success/20 text-success border border-success/35 hover:bg-success hover:text-[#08150D] text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
                    >
                      <Check className="w-3.5 h-3.5" />
                      Approve
                    </button>
                    <button
                      type="button"
                      onClick={() => onDecline(req.id)}
                      className="px-3 py-1.5 rounded-xl bg-error/15 text-error border border-error/30 hover:bg-error/25 text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
                    >
                      <X className="w-3.5 h-3.5" />
                      Decline
                    </button>
                  </>
                )}
                {req.status === 'downloading' && (
                  <span className="px-3 py-1.5 rounded-xl bg-primary/15 border border-primary/35 text-primary text-xs font-mono inline-flex items-center gap-1.5">
                    <Clock className="w-3.5 h-3.5" />
                    In Queue
                  </span>
                )}
                {req.status === 'ready' && (
                  <span className="px-3 py-1.5 rounded-xl bg-success/15 border border-success/35 text-success text-xs font-mono inline-flex items-center gap-1.5">
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    Available
                  </span>
                )}
                {req.status === 'declined' && (
                  <span className="px-3 py-1.5 rounded-xl bg-surface-container-highest border border-outline-variant/35 text-on-surface-variant text-xs font-mono inline-flex items-center gap-1.5">
                    <Ban className="w-3.5 h-3.5" />
                    Declined
                  </span>
                )}
              </div>
                </div>
                </div>
              </div>


              </div>
              {req.kind!=='movie' && req.mediaId && <RequestEpisodes id={req.mediaId} />}
            </div>
          ))
        )}
      </div>

    </div>
  );
};
