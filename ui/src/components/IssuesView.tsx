import React, { useState, useMemo, useEffect } from 'react';
import { AlertCircle, CheckCircle2, Plus, RotateCcw, X } from 'lucide-react';
import { IssueItem, MediaKind } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';

import {api} from '../api';
import type {Row} from '../hub';

type Reply=(id:string,body:string)=>Promise<boolean>;

function Discussion({id,reply}:{id:string;reply:Reply}){
 const [open,toggle]=useState(false),[thread,set]=useState<Row>(),[failed,fail]=useState(false);
 const [version,refresh]=useState(0),[draft,edit]=useState(''),[sending,wait]=useState(false);
 useEffect(()=>{
  if(!open)return;
  const ctrl=new AbortController();
  fail(false);
  api('issues/'+id,ctrl.signal).then(data=>{
   if(!ctrl.signal.aborted)set(data);
  }).catch(()=>{if(!ctrl.signal.aborted)fail(true)});
  return ()=>ctrl.abort();
 },[id,version,open]);
 async function send(){
  if(sending||!thread?.canReply||draft.trim().length<3)return;
  wait(true);
  try{
   if(await reply(id,draft.trim())){edit('');set(undefined);refresh(v=>v+1)}
  }finally{wait(false)}
 }
 return <details onToggle={e=>{toggle(e.currentTarget.open);if(!e.currentTarget.open)set(undefined)}} className="mt-3">
  <summary className="cursor-pointer text-sm text-primary">Discussion</summary>
  {failed?<button onClick={()=>refresh(v=>v+1)}>Retry loading replies</button>:!thread?<p role="status">Loading replies…</p>:<>
   {thread.comments.length===0&&<p className="text-sm">No replies yet.</p>}
   {thread.comments.map((c:Row,i:number)=><div key={i} className="my-3 border-l border-outline-variant pl-3 text-sm">
    <small>{c.byYou?'You':c.author||'Household member'} · {new Date(c.created_at).toLocaleString()}</small>
    <p className="whitespace-pre-wrap break-words">{c.body}</p>
   </div>)}
   {thread.canReply&&<form onSubmit={e=>{e.preventDefault();void send()}}>
    <textarea className="block w-full border border-outline-variant rounded-xl p-3 my-2 text-sm" aria-label="Reply to issue" placeholder="Write a reply…" minLength={3} maxLength={3000} value={draft} disabled={sending} onChange={e=>edit(e.target.value)}/>
    <button className="px-4 py-2 rounded-xl bg-primary text-on-primary disabled:opacity-50 text-sm" disabled={sending||draft.trim().length<3}>{sending?'Sending…':'Send reply'}</button>
   </form>}
  </>}
 </details>
}

interface IssuesViewProps {
  onReply: Reply;
  issues: IssueItem[];
  onToggleResolve: (id: string) => void;
  choices: import('../types/glassarr').MediaItem[];
  selectedId?: string;
  canResolve: boolean;
  onCreateIssue: (payload: {catalogId: number; category: IssueItem['category']; description: string}) => Promise<boolean>;
}

export const IssuesView: React.FC<IssuesViewProps> = ({
  issues,
  onToggleResolve,
  onReply, onCreateIssue, choices, selectedId, canResolve,
}) => {
  const [tab, setTab] = useState<'open' | 'resolved'>('open');
  const [modalOpen, setModalOpen] = useState(!!selectedId);
  const [mediaId, setMediaId] = useState(selectedId ?? '');
  const [saving, setSaving] = useState(false);
  const [category, setCategory] = useState<IssueItem['category']>('Video / Audio');
  const [description, setDescription] = useState('');

  const openCount = issues.filter((i) => i.status === 'open').length;
  const resolvedCount = issues.filter((i) => i.status === 'resolved').length;

  const visible = useMemo(() => issues.filter((i) => i.status === tab), [issues, tab]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!mediaId || !description.trim() || saving) return;
    setSaving(true);
    try {
      if (!await onCreateIssue({catalogId:Number(mediaId), category, description:description.trim()})) return;
      setDescription(''); setModalOpen(false); setTab('open');
    } finally { setSaving(false); }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
        <div>
          <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
            Issues
          </h1>
          <p className="text-sm text-on-surface-variant mt-1">
            Track playback, subtitle sync, missing episodes, and metadata issues reported by household members
          </p>
        </div>

        <button
          type="button"
          onClick={() => setModalOpen(true)}
          className="px-4 py-2.5 rounded-xl bg-primary text-[#07131C] font-semibold text-xs inline-flex items-center gap-2 hover:brightness-110 transition-all self-start sm:self-auto"
        >
          <Plus className="w-4 h-4" />
          Report Issue
        </button>
      </div>

      {/* Tabs */}
      <div className="inline-flex items-center p-1 rounded-xl bg-surface-container/70 border border-outline-variant/30">
        <button
          type="button"
          onClick={() => setTab('open')}
          className={`px-4 py-1.5 rounded-lg text-xs font-medium inline-flex items-center gap-2 transition-all ${
            tab === 'open'
              ? 'bg-warning/20 text-warning border border-warning/35'
              : 'text-on-surface-variant hover:text-on-surface border border-transparent'
          }`}
        >
          <span>Open</span>
          <span className="font-mono text-[11px]">{openCount}</span>
        </button>
        <button
          type="button"
          onClick={() => setTab('resolved')}
          className={`px-4 py-1.5 rounded-lg text-xs font-medium inline-flex items-center gap-2 transition-all ${
            tab === 'resolved'
              ? 'bg-success/20 text-success border border-success/35'
              : 'text-on-surface-variant hover:text-on-surface border border-transparent'
          }`}
        >
          <span>Resolved</span>
          <span className="font-mono text-[11px]">{resolvedCount}</span>
        </button>
      </div>

      {/* Issue Cards */}
      <div className="space-y-3">
        {visible.length === 0 ? (
          <div className="rounded-3xl p-12 text-center bg-surface-container/60 border border-outline-variant/30 text-sm text-on-surface-variant">
            No {tab} issues right now.
          </div>
        ) : (
          visible.map((iss) => (
            <div
              key={iss.id}
              className="rounded-2xl p-5 bg-surface-container/65 backdrop-blur-xl border border-outline-variant/35 flex flex-col sm:flex-row sm:items-center justify-between gap-4"
            >
              <div className="space-y-1.5 min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  {iss.status === 'open' ? (
                    <AlertCircle className="w-4 h-4 text-warning shrink-0" />
                  ) : (
                    <CheckCircle2 className="w-4 h-4 text-success shrink-0" />
                  )}
                  <span className="font-display font-semibold text-base text-on-surface">
                    {iss.title}
                  </span>
                  <span className="px-2 py-0.5 rounded-md bg-surface-container-highest/80 text-on-surface-variant text-[11px] font-mono">
                    {KIND_SINGULAR[iss.kind]}
                  </span>
                  <span className="px-2 py-0.5 rounded-md bg-tertiary/15 text-tertiary text-[11px] font-mono">
                    {iss.category}
                  </span>
                </div>
                <p className="text-sm text-on-surface-variant leading-relaxed">
                  {iss.description}
                </p>
                <div className="text-xs font-mono text-on-surface-variant/80">
                  Reported by {iss.reportedBy} · {iss.reportedAt}
                </div>
                <Discussion id={iss.id} reply={onReply}/>
              </div>

              {canResolve && <button
                type="button"
                onClick={() => onToggleResolve(iss.id)}
                className={`px-3.5 py-2 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 shrink-0 border transition-colors ${
                  iss.status === 'open'
                    ? 'bg-success/15 text-success border-success/35 hover:bg-success hover:text-[#08150D]'
                    : 'bg-surface-container-highest/70 text-on-surface-variant border-outline-variant/35 hover:text-on-surface'
                }`}
              >
                {iss.status === 'open' ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    Mark Resolved
                  </>
                ) : (
                  <>
                    <RotateCcw className="w-3.5 h-3.5" />
                    Reopen
                  </>
                )}
              </button>}
            </div>
          ))
        )}
      </div>

      {/* Report Issue Modal */}
      {modalOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[#070A0D]/75 backdrop-blur-md"
          onClick={() => setModalOpen(false)}
        >
          <form
            onSubmit={handleSubmit}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-3xl p-6 bg-surface-container/95 backdrop-blur-2xl border border-outline-variant/45 shadow-2xl space-y-4"
          >
            <div className="flex items-center justify-between">
              <h2 className="font-display text-lg font-semibold text-on-surface">
                Report Media Issue
              </h2>
              <button
                type="button"
                onClick={() => setModalOpen(false)}
                className="p-1.5 rounded-lg text-on-surface-variant hover:text-on-surface"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="space-y-3">
              <div>
                <label className="block text-xs text-on-surface-variant mb-1">Media Title</label>
                <select required value={mediaId} onChange={(e) => setMediaId(e.target.value)}
                  className="w-full px-3.5 py-2 rounded-xl bg-surface-container-highest border border-outline-variant/40 text-sm text-on-surface">
                  <option value="">Choose a title</option>
                  {choices.map(m => <option key={m.id} value={m.id}>{m.title} ({m.year}) · {KIND_SINGULAR[m.kind]}</option>)}
                </select>
              </div>
              <div className="grid grid-cols-1 gap-3">
                <div>
                  <label className="block text-xs text-on-surface-variant mb-1">Category</label>
                  <select
                    value={category}
                    onChange={(e) => setCategory(e.target.value as IssueItem['category'])}
                    className="w-full px-3 py-2 rounded-xl bg-surface-container-highest/80 border border-outline-variant/40 text-sm text-on-surface focus:outline-none focus:border-primary/55"
                  >
                    <option value="Video / Audio">Video / Audio</option>
                    <option value="Subtitles">Subtitles</option>
                    <option value="Missing Episode">Missing Episode</option>
                    <option value="Wrong Metadata">Wrong Metadata</option>
                  </select>
                </div>
              </div>

              <div>
                <label className="block text-xs text-on-surface-variant mb-1">Details</label>
                <textarea
                  rows={3}
                  required
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder="Describe the sync, codec, or missing episode issue…"
                  className="w-full px-3.5 py-2 rounded-xl bg-surface-container-highest/80 border border-outline-variant/40 text-sm text-on-surface focus:outline-none focus:border-primary/55 resize-none"
                />
              </div>
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={() => setModalOpen(false)}
                className="px-4 py-2 rounded-xl bg-surface-container-highest/70 text-xs text-on-surface-variant hover:text-on-surface"
              >
                Cancel
              </button>
              <button disabled={saving || !mediaId || !description.trim()}
                type="submit"
                className="px-4 py-2 rounded-xl bg-primary text-[#07131C] font-semibold text-xs hover:brightness-110"
              >
                Submit Issue
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
  );
};
