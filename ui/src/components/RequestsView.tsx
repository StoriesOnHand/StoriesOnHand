import { RequestActivity } from './RequestActivity';
import { RequestEpisodes } from './SeasonBrowser';
import { ReleasePicker } from './ReleasePicker';
import React from 'react';
import { Check, X, Plus, Inbox, Copy } from 'lucide-react';
import { HouseholdRequest } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';
import { MediaPoster } from './MediaPoster';
import { PIPELINE_STEPS, errorCode, pipelineCounts, pipelineFor, plainRequestStatus } from '../requestCopy';

interface RequestsViewProps {
  adminCsrf?: string;
  stale?: boolean;
  onRefresh: () => void;
  query: string;
  status: string;
  onStatus: (value: string) => void;
  onSearch: (title: string) => void;
  requests: HouseholdRequest[];
  onRemove: (id: string, createdAt: string) => void;
  onStart: (id: string, createdAt: string, catalogId: string) => void;
  onRetryImport: (id: string, createdAt: string) => void;
  onApprove: (id: string) => void;
  onDecline: (id: string) => void;
  onCreateRequest: () => void;
  onSelectMedia: (mediaId: string) => void;
}

const filters = [
  ['all', 'All'], ['pending', 'Waiting'], ['waiting', 'Approved'],
  ['downloading', 'Downloading'], ['importing', 'Importing'], ['attention', 'Needs attention'], ['ready', 'Available'],
];

export const RequestsView: React.FC<RequestsViewProps> = ({
  requests, query, onSearch, status, onStatus, adminCsrf, onRefresh, stale,
  onRemove, onStart, onRetryImport, onApprove, onDecline, onCreateRequest, onSelectMedia,
}) => {
  const [copied, setCopied] = React.useState<string>();
  async function copyIssue(key:string,code:string) {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(key);
    } catch {
      window.prompt('Copy this error code',code);
    }
  }
  const [picker, setPicker] = React.useState<HouseholdRequest>();
  const canPick = (req: HouseholdRequest) => adminCsrf && !!req.mediaId && req.canPick;
  const counts = pipelineCounts(requests);
  return (
    <div className="space-y-5">
      {picker && adminCsrf && <ReleasePicker req={picker} csrf={adminCsrf} close={() => { setPicker(undefined); onRefresh(); }} />}
      <div className="flex items-end justify-between gap-3">
        <div>
          <h1 className="text-[28px] font-bold tracking-tight">Requests</h1>
          <p className="text-sm text-on-surface-variant mt-1">Follow every request from approval to your library.</p>
        </div>
        <button type="button" onClick={onCreateRequest} className="btn-primary">
          <Plus className="w-4 h-4" />
          New request
        </button>
      </div>

      <div className="pipe-summary" aria-label="Request pipeline">
        {[
          ['Requested', counts.requested],
          ['Approved', counts.approved],
          ['Downloading', counts.downloading],
          ['Importing', counts.importing],
          ['Available', counts.available],
        ].map(([label, value]) => (
          <div className="stg" key={String(label)}>
            <span className="n"><Check className="w-4 h-4" /></span>
            <div><b>{value}</b><span className="l">{label}</span></div>
          </div>
        ))}
      </div>

      <div className="flex flex-wrap items-center gap-3">
        <form role="search" key={query} className="glass-well flex flex-1 min-w-0 items-center gap-1 rounded-xl p-1"
          onSubmit={event => {
            event.preventDefault();
            onSearch(String(new FormData(event.currentTarget).get('title') || '').trim());
          }}>
          <input type="search" name="title" defaultValue={query} maxLength={150}
            aria-label="Search all requests" placeholder="Title…"
            className="min-w-0 flex-1 bg-transparent px-2 py-2 text-base text-on-surface" />
          {query && <button type="button" aria-label="Clear request search" className="p-2" onClick={() => onSearch('')}><X size={18} /></button>}
          <button type="submit" className="rounded-lg text-primary px-2 py-2 text-sm font-semibold">Search</button>
        </form>
        <div className="flex flex-wrap gap-1.5" role="group" aria-label="Request status">
          {filters.map(([id, label]) => (
            <button key={id} type="button" aria-pressed={status === id} onClick={() => onStatus(id)}
              className={`px-3 py-2 rounded-full text-sm font-medium border ${status === id ? 'bg-[var(--navy-700)] text-white border-[var(--line-2)]' : 'glass-well text-on-surface-variant'}`}>
              {label}{id === 'attention' && counts.attention ? ` · ${counts.attention}` : ''}
            </button>
          ))}
        </div>
      </div>

      <div className="space-y-3">
        {requests.length === 0 ? (
          <div className="empty-state">
            <Inbox className="w-8 h-8 text-on-surface-variant mb-3" />
            <h2>No matching requests</h2>
            <p>Search for a title to start a request, or clear the current filters.</p>
          </div>
        ) : requests.map((req) => {
          const pipe = pipelineFor(req);
          const code = req.issueCode || errorCode(req.statusText) || errorCode(req.retryDetails?.map(d => d.reason).join(' '));
          const counts = req.statusText?.match(/\b\d+ of \d+ episodes\b/i)?.[0];
          const plain = [counts,plainRequestStatus(req)].filter(Boolean).join(' · ');
          return (
            <article key={req.id} className={`request-card rounded-2xl p-4 border space-y-3 ${pipe.failed ? 'border-[rgba(255,107,122,.35)]' : 'border-[var(--line)]'}`}>
              <div className="request-overview">
                <div className="flex items-center gap-4 min-w-0 flex-1">
                  <button type="button" disabled={!req.mediaId} onClick={() => req.mediaId && onSelectMedia(req.mediaId)}
                    className="w-12 h-16 rounded-xl overflow-hidden border border-[var(--line)] shrink-0">
                    <MediaPoster src={req.posterUrl} alt={req.title} className="w-full h-full object-cover" />
                  </button>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-base truncate">{req.title}</span>
                      <span className="status-badge">{KIND_SINGULAR[req.kind]}</span>
                      {req.quality && req.quality.toLowerCase() !== 'standard' && <span className="status-badge">{req.quality}</span>}
                      {req.scopeLabel && <span className="status-badge violet">{req.scopeLabel}</span>}
                    </div>
                    <div className="text-xs text-on-surface-variant mt-1">
                      Requested by <span className="text-on-surface font-medium">{req.requestedBy}</span>{req.requestedAt && ' · '+req.requestedAt}
                    </div>
                  </div>
                </div>

                <div className="pipeline" aria-label={`${req.title} progress`}>
                  {PIPELINE_STEPS.map((step, index) => {
                    const done = !pipe.failed && index < pipe.current || pipe.current === 4 && index <= 4;
                    const current = index === pipe.current && pipe.current < 4;
                    const failed = pipe.failed && index === pipe.current;
                    return (
                      <div key={step} className={`step ${done && !failed ? 'done' : ''} ${current ? 'current' : ''} ${failed ? 'failed' : ''}`}>
                        <span className="knob">{(done && !failed) || (pipe.current === 4 && index === 4) ? <Check className="w-3 h-3" /> : null}</span>
                        <span className="label">{step}</span>
                        <span className="short-label">{['Sent','Approved','Download','Import','Ready'][index]}</span>
                      </div>
                    );
                  })}
                </div>

                <div className="request-outcome">
                  <span className={`status-badge ${pipe.tone}`}><span className="w-1.5 h-1.5 rounded-full bg-current" />{pipe.label}</span>
                  <span className="text-xs text-on-surface-variant">{plain}</span>
                </div>
              </div>

              <RequestActivity req={req} stale={stale} />
              {req.retryDetails?.map(d => (
                <div key={d.unit} className="text-xs text-on-surface-variant">
                  {d.unit === 'TITLE' ? 'Movie' : d.unit} · {plainRequestStatus({ ...req, statusText: d.reason, retryDetails: [] })}
                </div>
              ))}

              {(pipe.failed || code) && (
                <div className="error-banner" role="alert">
                  <span>{plain}</span>
                  {code && (
                    <span className="code">
                      {code}
                      <button type="button" className="btn-secondary !h-8 !px-3 text-xs" onClick={() => copyIssue(req.id+code,code)}>
                        <Copy className="w-3.5 h-3.5" /> <span>{copied===req.id+code?'Copied':'Copy'}</span>
                      </button>
                    </span>
                  )}
                </div>
              )}

              {adminCsrf && /digital or physical release|home.release date/i.test(req.statusText || '') &&
                <a className="text-xs text-primary underline" href="/settings?tab=system&panel=server">Review release country and optional fallback</a>}
              {adminCsrf && /Requires (?:4K|[0-9]+p)|GB movie limit|outside the selected profile/i.test(req.statusText || '') &&
                <a className="text-xs text-primary underline" href="/settings?tab=quality">Review resolution and size limits</a>}

              <div className="flex flex-wrap gap-2 pt-1 text-xs font-medium">
                {req.status === 'pending' && req.canManage && (
                  <>
                    <button type="button" onClick={() => onApprove(req.id)} className="px-3.5 py-1.5 rounded-xl bg-success/20 text-success border border-success/35 inline-flex items-center gap-1.5">
                      <Check className="w-3.5 h-3.5" /> Approve
                    </button>
                    <button type="button" onClick={() => onDecline(req.id)} className="px-3 py-1.5 rounded-xl bg-error/15 text-error border border-error/30 inline-flex items-center gap-1.5">
                      <X className="w-3.5 h-3.5" /> Decline
                    </button>
                  </>
                )}
                {req.canStart && req.mediaId && (
                  <button type="button" className="rounded-xl bg-primary text-on-primary px-4 py-2.5 font-bold"
                    onClick={() => req.mediaId && onStart(req.id, req.createdAt, req.mediaId)}>Start request</button>
                )}
                {canPick(req) && (
                  <button type="button" className="rounded-xl bg-primary/15 text-primary px-4 py-2.5 font-semibold" onClick={() => setPicker(req)}>
                    Choose release
                  </button>
                )}
                {canPick(req) && <span className="self-center text-on-surface-variant">Pick a specific copy if automatic search needs help.</span>}
                {req.canRetryImport && (
                  <button type="button" className="rounded-xl bg-primary/15 text-primary px-3 py-2" onClick={() => onRetryImport(req.id, req.createdAt)}>Retry</button>
                )}
                {req.canRemove && (
                  <button type="button" className="rounded-xl border border-[var(--line-2)] text-on-surface-variant px-3 py-2"
                    onClick={() => {
                      if (window.confirm(`Remove your request for ${req.title}? Files, active downloads and other viewers’ requests will be kept.`)) onRemove(req.id, req.createdAt);
                    }}>Remove my request</button>
                )}
              </div>
              {req.nextCheck && <div className="text-xs text-on-surface-variant">Next check: {req.nextCheck}</div>}
              {req.kind !== 'movie' && req.mediaId && <RequestEpisodes id={req.mediaId} />}
            </article>
          );
        })}
      </div>
    </div>
  );
};
