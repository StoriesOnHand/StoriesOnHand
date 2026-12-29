import {useEffect, useState} from 'react';
import {RefreshCw} from 'lucide-react';
import {api} from '../api';
import type {Row} from '../hub';

const control='rounded-xl border border-outline-variant/40 bg-surface px-3 py-2 text-sm min-w-0 disabled:opacity-50';
const date=(iso:string)=>new Date(iso).toLocaleString();

export function ErrorsLog({csrf}:{csrf:string}) {
  const [filters,setFilters]=useState({status:'open',level:'all',q:'',page:1});
  const [version,refresh]=useState(0);
  const [data,setData]=useState<Row>();
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  const {status,level,q,page}=filters;
  useEffect(()=>{
    const c=new AbortController();
    setData(undefined);
    setError('');
    const timer=setTimeout(()=>{
      const params=new URLSearchParams({status,level,q:q.trim(),page:String(page)});
      api('admin/problems?'+params,c.signal).then(result=>{
        if(!c.signal.aborted)setData(result);
      }).catch(()=>{if(!c.signal.aborted)setError('Could not load the log. Try Refresh.');});
    },q?250:0);
    return ()=>{clearTimeout(timer);c.abort();};
  },[status,level,q,page,version]);
  async function review(reference:string){
    setBusy(true);
    try {
      await api('admin/problems/'+encodeURIComponent(reference)+'/review',undefined,{csrf,body:{confirm:true}});
      refresh(v=>v+1);
    } catch {setError('Could not mark this entry reviewed. Refresh and try again.');}
    finally {setBusy(false);}
  }
  return <section className="glass-panel rounded-2xl p-4 sm:p-6 space-y-4 min-w-0">
    <div className="flex items-center justify-between flex-wrap gap-2">
      <h2 className="font-display text-xl font-semibold">Errors &amp; Logs</h2>
      <button className={control} onClick={()=>refresh(v=>v+1)}><RefreshCw className="inline size-4 mr-2"/>Refresh</button>
    </div>
    <p className="text-sm text-on-surface-variant">Application diagnostics from the last 30 days. Repeated events are grouped. Reviewing an entry won’t retry a job. It reopens if the problem returns.</p>
    <div className="flex flex-wrap gap-2">
      <input type="search" aria-label="Search logs" placeholder="Search service, error or SOH reference" className={control+' flex-auto'} maxLength={100} value={q} onChange={e=>setFilters({...filters,q:e.target.value,page:1})}/>
      <select className={control} aria-label="Severity" value={level} onChange={e=>setFilters({...filters,level:e.target.value,status:e.target.value==='info'?'all':status,page:1})}>
        <option value="all">All levels</option><option value="error">Errors only</option><option value="warning">Warnings</option><option value="info">Information</option>
      </select>
      <select className={control} aria-label="Review status" disabled={level==='info'} value={status} onChange={e=>setFilters({...filters,status:e.target.value,page:1})}>
        <option value="open">Open</option><option value="reviewed">Reviewed</option><option value="all">All entries</option>
      </select>
    </div>
    {error && <p role="alert">{error}</p>}
    {!data && !error && <p role="status">Loading diagnostics…</p>}
    {data && <>
      <p role="status" className="text-sm text-primary">{data.total?data.total+' matching entries':'No matching entries'} · {data.open} open overall</p>
      {data.items.map((r:Row)=><article key={r.reference} className="border-t border-outline-variant/30 pt-4 space-y-2 text-sm [overflow-wrap:anywhere]">
        <div className="flex flex-wrap gap-2 items-center">
          <strong className={r.severity==='error'?'text-red-300':r.severity==='warning'?'text-amber-300':'text-primary'}>{r.severity.toUpperCase()}</strong>
          <span>{r.area} · {r.action}</span>
          <span className="sm:ml-auto text-on-surface-variant">{date(r.lastAt)} · {r.occurrences}×</span>
        </div>
        <h3 className="font-semibold text-base">{r.title}</h3>
        <p>{r.impact}</p><p className="text-primary">{r.nextStep}</p>
        <details><summary className="cursor-pointer">Details · {r.reference}</summary>
          <p>First seen {date(r.firstAt)} {r.details?.jobId && ' · Job '+r.details.jobId}</p>
          <code>{r.details?.errorType}</code>
          {r.details?.locations?.map((l:Row,i:number)=><div className="font-mono text-xs" key={i}>{l.file}:{l.line} · {l.function}</div>)}
        </details>
        {r.reviewed?<span>Reviewed</span>:!data.readOnly && r.severity!=='info' && <button disabled={busy} className={control} onClick={()=>review(r.reference)}>Mark reviewed</button>}
      </article>)}
      {data.totalPages>1 && <div className="flex items-center justify-between gap-2">
        <button className={control} disabled={data.page<=1} onClick={()=>setFilters({...filters,page:data.page-1})}>Previous</button>
        <span>{data.page} / {data.totalPages}</span>
        <button className={control} disabled={data.page>=data.totalPages} onClick={()=>setFilters({...filters,page:data.page+1})}>Next</button>
      </div>}
    </>}
  </section>;
}
