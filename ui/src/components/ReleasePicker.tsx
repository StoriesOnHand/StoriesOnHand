import { useEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { api } from '../api';
import { rows, text, validId, type Row } from '../hub';
import type { HouseholdRequest } from '../types/glassarr';

export function ReleasePicker({req,csrf,close}:{req:HouseholdRequest;csrf:string;close:()=>void}) {
  const dialog=useRef<HTMLDialogElement>(null);
  const [page,setPage]=useState<Row>({});
  const [busy,setBusy]=useState(true);
  const [prepared,setPrepared]=useState(false);
  const [error,setError]=useState('');
  const [query,setQuery]=useState('');
  const base=`requests/${req.id}`;
  const jobs=rows(page.jobs);
  const job=jobs.find(j=>j.id===page.selectedJob);
  const locked=(j:Row)=>!!j.pendingRelease || !['queued','manual','waiting','retrying','blocked','failed'].includes(j.state);
  const blocked=jobs.filter(j=>j.state==='blocked'&&!locked(j));
  const nextBlocked=blocked[(blocked.findIndex(j=>j.id===job?.id)+1)%Math.max(1,blocked.length)];
  const releases=rows(page.items).filter(r=>validId(r.id) && text(r.title).toLowerCase().includes(query.trim().toLowerCase()));
  const post=(path:string,body:Row)=>api(path,undefined,{csrf,body});
  async function load(id?:number, signal?:AbortSignal) {
    const result=await api(base+'/releases'+(id?'?jobId='+id:''),signal);
    const first=rows(result.jobs).find(j=>!locked(j));
    if (!id && first && first.id!==result.selectedJob) {
      setPage(await api(base+'/releases?jobId='+first.id,signal));
    } else setPage(result);
    setQuery('');
  }
  async function run(action:()=>Promise<void>,signal?:AbortSignal) {
    setBusy(true);setError('');
    try {await action()} catch(e) {
      if (!signal?.aborted) setError(e instanceof Error?e.message:'Refresh the request and try again.');
    } finally {if(!signal?.aborted)setBusy(false)}
  }
  useEffect(()=>{
    const controller=new AbortController();
    dialog.current?.showModal();
    void run(()=>load(undefined,controller.signal),controller.signal);
    return ()=>controller.abort();
  },[]);
  useEffect(()=>{
    if(busy||error||query||(!page.preparing&&!['searching','expanding','queued'].includes(job?.state)))return;
    const controller=new AbortController();
    let attempts=0;
    let timer=0;
    async function check(){
      if(controller.signal.aborted||++attempts>30)return;
      if(!document.hidden){
        try{
          const result=await api(base+'/releases'+(job?'?jobId='+job.id:''),controller.signal);
          if(controller.signal.aborted)return;
          if(result.selectedJob!==page.selectedJob||result.preparing!==page.preparing||
             rows(result.jobs).find(j=>j.id===result.selectedJob)?.state!==job?.state||rows(result.items).length!==rows(page.items).length){
            setPage(result);
            return;
          }
        }catch{ return }
      }
      timer=window.setTimeout(check,2000);
    }
    timer=window.setTimeout(check,2000);
    return ()=>{controller.abort();clearTimeout(timer)};
  },[base,busy,error,query,page]);
  const button='rounded-xl bg-primary px-4 py-2.5 text-on-primary font-semibold disabled:opacity-50';
  return <dialog ref={dialog} aria-labelledby="release-heading" onCancel={e=>{e.preventDefault();if(!busy)close()}}
    className="m-auto max-h-[88dvh] w-[min(94vw,46rem)] overflow-y-auto bg-surface-container rounded-3xl border border-outline-variant/40 text-on-surface backdrop:bg-black/70">
    <div className="sticky top-0 bg-surface-container p-4 space-y-3 text-sm border-b border-outline-variant/30">
      <div className="flex justify-between items-center gap-3">
        <h2 id="release-heading" className="font-display font-semibold text-lg break-words min-w-0">{req.title}</h2>
        <button type="button" aria-label="Close releases" className="p-2" onClick={close}><X size={20}/></button>
      </div>
      {!!jobs.length && <div className="flex flex-wrap gap-2">
        <select aria-label="Movie or episode" className="w-full sm:w-auto flex-auto bg-surface rounded-xl p-3 min-w-0 max-w-full"
          disabled={busy} value={page.selectedJob} onChange={e=>void run(()=>load(Number(e.target.value)))}>
          {jobs.map(j=><option key={j.id} value={j.id}>{j.label || j.unit_key} · {j.state}</option>)}
        </select>
        <button className={button} disabled={busy||!job||locked(job)||!page.searchConfigured||!page.acquisitionEnabled}
          onClick={()=>void run(async()=>{await post(`admin/jobs/${job!.id}/search`,{force:true});await load(job!.id)})}>Search now</button>
      </div>}
      {!!blocked.length && <div className="flex flex-wrap items-center gap-2 rounded-xl bg-amber-300/10 p-3">
        <span className="text-amber-200">{blocked.length} blocked</span>
        {nextBlocked?.id!==job?.id && <button type="button" disabled={busy}
          className="rounded-lg px-3 py-2 text-primary font-semibold disabled:opacity-50"
          onClick={()=>void run(()=>load(nextBlocked.id))}>Review {nextBlocked.label || nextBlocked.unit_key}</button>}
        {job?.state==='blocked' && <p className="w-full break-words">{job.message || 'Check this request before choosing a release.'}</p>}
      </div>}
      {busy && <p role="status">Checking releases…</p>}
      {error && <p role="alert" className="text-error">{error}</p>}
      {/digital or physical release|home.release date/i.test(error||'')&&<a href="/settings?tab=system&panel=server" className="text-xs text-primary underline">Review release country and optional fallback</a>}
      {job && <p className="text-xs text-on-surface-variant">{locked(job)?'This job is active, complete or awaiting review.':page.readOnly?'Demo only. Search and download actions are disabled.':!page.acquisitionEnabled?'Downloads are paused.':job.state==='blocked'?'Search now respects the retry timer and only refreshes results. Choose a release to start a download. Force download skips the timer once.':!page.searchConfigured?'Enable an indexer first.':'Search now refreshes results without starting a download. Force download skips the retry timer once. Release dates still apply.'}</p>}
      {!!page.items?.length && <input type="search" value={query} onChange={e=>setQuery(e.target.value)} placeholder="Filter releases" aria-label="Filter releases" className="rounded-xl px-3 py-2 w-full text-base bg-surface"/>}
    </div>
    <div className="p-4 space-y-3 text-sm">
      {!busy && !job && prepared && <p className="mb-2">Preparing episodes. This list refreshes automatically for one minute.</p>}
      {!busy && !job && (req.canStart && !prepared ?
        <button className={button} onClick={()=>void run(async()=>{
          await post(base+'/start',{manual:true,savedAt:req.createdAt,catalogId:Number(req.mediaId)});
          setPrepared(true);await load();
        })}>Prepare manual selection</button> :
        <button className={button} onClick={()=>void run(()=>load())}>Refresh episodes</button>)}
      {!busy && job && !releases.length && <p>{query?'No matching releases.':'No current results. Use Search now to check indexers.'}</p>}
      {job && releases.map(r=>{
        const a=r.assessment;
        const checks=Array.isArray(a?.reasons)?[...new Set(a.reasons)].join(' · '):'';
        const review=page.kind==='movie' && a?.yearReview && page.protocols?.includes(r.protocol) ? a.yearReview : null;
        const reason= !a?.identityMatches || !a?.selectable ? checks||'Unsupported release' :
          !page.protocols?.includes(r.protocol)?'No matching download client':'';
        return <article key={r.id} className="rounded-2xl bg-surface p-4 space-y-2">
          <h3 className="font-semibold break-all">{r.title}</h3>
          <p className="text-xs text-on-surface-variant break-words">{[r.protocol,r.provider,a?.quality,r.size>0?(r.size/1073741824).toFixed(2)+' GB':'',r.seeders!=null?r.seeders+' seeds':''].filter(Boolean).join(' · ')}</p>
          {Number.isFinite(a?.customFormatScore)&&<details className="rounded-xl border border-white/10 px-3 py-2 text-sm">
            <summary className="cursor-pointer">Format score · {a.customFormatScore}
              {Number.isFinite(a.minFormatScore)&&<> · Minimum {a.minFormatScore}</>}
            </summary>
            {rows(a.customFormats).length ? <ul className="mt-2 space-y-1">
              {rows(a.customFormats).map((format,i)=><li className="flex justify-between gap-3" key={i}>
                <span className="min-w-0 break-words">{format.name}</span>
                <span className="shrink-0 tabular-nums">{format.score>0?'+':''}{format.score}</span>
              </li>)}
            </ul> : <p className="mt-2">No matching custom formats.</p>}
            <p className="mt-2 text-xs text-on-surface-variant">Quality, size and request restrictions are checked separately.</p>
          </details>}
          {review?<div className="space-y-2 rounded-xl border border-amber-300/30 p-3">
            <p className="font-semibold text-amber-300">Catalog {review.catalog} · Release {review.release}</p>
            <p>{checks}</p>
            <p className="text-xs">Check that this is the same movie. Approval applies to this copy once. Home release rules still apply.</p>
            <button className={button} disabled={busy||locked(job)||!page.acquisitionEnabled} onClick={()=>{
              if(confirm(`Download this copy of ${req.title} once?\n\n${r.title}\nCatalog year ${review.catalog} · Release year ${review.release}\n${checks}\n\nThis overrides the year mismatch, automatic preferences and retry timer for this selection only.`))
                void run(async()=>{await post(`admin/jobs/${job.id}/select`,{releaseId:r.id,force:true,yearReview:review.token});close()});
            }}>Review year &amp; force download</button>
          </div>:reason?<p>{reason}</p>:<>
            {!a.eligible && <p className="text-amber-300">{checks||'Outside the automatic quality profile'}</p>}
            <button className={button} disabled={busy||locked(job)||!page.acquisitionEnabled} onClick={()=>{
              if(confirm(`Force download for ${req.title} · ${job.label || job.unit_key}?\n\n${r.title}\n\nSkip this retry timer once${a.eligible?'':' and override automatic preferences'}?`))
                void run(async()=>{await post(`admin/jobs/${job.id}/select`,{releaseId:r.id,force:true});close()});
            }}>Force download</button>
          </>}
        </article>;
      })}
    </div>
  </dialog>
}
