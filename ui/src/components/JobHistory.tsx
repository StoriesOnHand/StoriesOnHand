import {useEffect,useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

const control='rounded-xl border border-outline-variant/40 bg-surface px-3 py-2 text-sm min-w-0 disabled:opacity-50';
const date=(value:string)=>new Date(value).toLocaleString();
const filters={all:'All jobs',active:'In progress',waiting:'Waiting',attention:'Needs attention',completed:'Completed',detached:'Detached'};

function Reconnect({job,csrf}:{job:Row;csrf:string}){
 const [busy,lock]=useState(false),[done,finish]=useState(false),[notice,say]=useState('');
 return <div className="space-y-2 py-3">
  <p role="status">{notice||'The download disappeared from the client. Check for the original transfer without submitting another copy.'}</p>
  {!done&&<button className={control} disabled={busy} onClick={async()=>{
   lock(true);
   try{
    const result=await api('admin/activity/history/'+job.id+'/reconnect',undefined,{csrf,body:{releaseId:job.missingRelease}});
    finish(true);say(result.message+' Refresh history to see the latest status.');
   }catch(e){say(e instanceof Error?e.message:'Check job history before trying again.')}
   finally{lock(false)}
  }}>{busy?'Checking client…':'Check and resume tracking'}</button>}
 </div>
}

function SeedStatus({job}:{job:Row}){
 const [busy,lock]=useState(false),[notice,say]=useState('');
 async function check(){
  lock(true);say('');
  try{
   const result=await api('admin/activity/history/'+job.id+'/seed-status');
   say(result.message);
  }catch(e){say(e instanceof Error?e.message:'Check qBittorrent and try again.')}
  finally{lock(false)}
 }
 return <div className="mt-3 space-y-2 text-sm">
  <button type="button" className={control} disabled={busy} onClick={check}>{busy?'Checking…':'Check seeding status'}</button>
  <p role="status">{notice}</p>
 </div>
}

function SeedReview({job,csrf,refresh}:{job:Row;csrf:string;refresh:()=>void}){
 const [busy,lock]=useState(false),[notice,say]=useState(''),[receipt,save]=useState('');
 const path='admin/activity/history/'+job.id+'/seed-review';
 async function review(ack:boolean){
  lock(true);save('');say('');
  try{
   if(ack){
    await api(path,undefined,{csrf,body:{receipt}});
    refresh();
   }else{
    const result=await api(path);
    say((result.readOnly?'Demo. ':'')+(result.status==='present'?'The original torrent is still listed.':'The original torrent is no longer listed. Verify the library file separately.'));
    if(!result.readOnly)save(result.receipt);
   }
  }catch(e){say(e instanceof Error?e.message:'Check the client and try again.')}
  finally{lock(false)}
 }
 return <div className="mt-3 space-y-2 text-sm">
  <p>Cleanup could not be confirmed. Automatic retries are paused. Check the original torrent and verify your library copy. Marking this reviewed only clears the reminder.</p>
  <button type="button" className={control} disabled={busy} onClick={()=>review(false)}>Check qBittorrent</button>
  <p role="status">{notice}</p>
  {receipt&&<button type="button" disabled={busy} className={control} onClick={()=>review(true)}>Mark reviewed</button>}
 </div>
}

export function JobHistory({csrf}:{csrf:string}){
 const [q,search]=useState(()=>{
  const job=new URLSearchParams(location.search).get('job');
  return job&&/^\d+$/.test(job)?'#'+job:'';
 });
 const [status,filter]=useState('all'),[page,go]=useState(1),[eventPage,events]=useState(1);
 const [refresh,reload]=useState(0),[data,set]=useState<Row|null>(null);
 const reset=()=>{go(1);events(1)};
 useEffect(()=>{
  const c=new AbortController();
  const timer=setTimeout(()=>{
   const params=new URLSearchParams({q,status,page:String(page),eventPage:String(eventPage)});
   api('admin/activity/history?'+params,c.signal).then(result=>{
    if(!c.signal.aborted)set(result);
   }).catch(()=>{if(!c.signal.aborted)set({error:true})});
  },200);
  return ()=>{clearTimeout(timer);c.abort()};
 },[q,status,page,eventPage,refresh]);
 const change=(fn:()=>void)=>{set(null);fn()};
 return <section className="grid min-w-0 gap-4">
  <h2>Job history</h2>
  <p className="text-sm">Tracking starts with 0.9.24. The latest 10,000 changes across all jobs are kept. Times are local, newest first.</p>
  <div className="flex flex-wrap gap-2">
   <input type="search" className={control+' flex-auto'} aria-label="Search job history" placeholder="Title or #job number" maxLength={150} value={q} onChange={e=>change(()=>{search(e.target.value);reset()})}/>
   <select aria-label="Filter jobs" className={control} value={status} onChange={e=>change(()=>{filter(e.target.value);reset()})}>
    {Object.entries(filters).map(([id,label])=><option value={id} key={id}>{label}</option>)}
   </select>
   <button className={control} onClick={()=>change(()=>reload(refresh+1))}>Refresh</button>
   {(q||status!=='all')&&<button className={control} onClick={()=>change(()=>{search('');filter('all');reset()})}>Clear filters</button>}
  </div>
  <p role="status">{!data?'Loading history…':data.error?'Could not load history. Try Refresh.':data.total?data.total+(data.total===1?' job':' jobs'):'No jobs match these filters.'}</p>
  {data?.items?.map((r:Row)=><details className="rounded-xl border border-outline-variant/40 p-4 [overflow-wrap:anywhere]" key={r.id} open={data.total===1}>
   <summary className="cursor-pointer">
    <strong>{r.title}</strong> · {r.label} · #{r.id}
    <span className="block text-sm mt-1 capitalize text-primary">{r.state} {r.state==='downloading'&&r.percent+'%'} · {date(r.updated)}</span>
    {r.seedReview&&<span className="block text-sm mt-1 font-semibold text-amber-300">Check torrent cleanup</span>}
    {r.state==='downloading'&&<progress className="w-full" aria-label="Download progress" max="100" value={r.percent}/>}
   </summary>
   {r.seedMinimumMinutes>0&&<p className="mt-2 text-sm">Original seeding minimum · {r.seedMinimumMinutes%1440===0
    ? (r.seedMinimumMinutes/1440)+(r.seedMinimumMinutes===1440?' day':' days')
    : r.seedMinimumMinutes.toLocaleString()+(r.seedMinimumMinutes===1?' minute':' minutes')}. A longer qBittorrent limit also applies.</p>}
   {r.canCheckSeed&&<SeedStatus key={r.id+":"+r.updated} job={r}/>}
   {r.seedReview&&<SeedReview job={r} csrf={csrf} refresh={()=>reload(n=>n+1)}/>}
   {!!r.missingRelease&&<Reconnect job={r} csrf={csrf}/>}
   <ol className="mt-3 border-l border-outline-variant/50 pl-4 text-sm">
    {r.events.map((event:Row,i:number)=><li key={i} className="py-1 flex flex-wrap gap-x-4">
     <time dateTime={event.occurred} className="text-on-surface-variant">{date(event.occurred)}</time>
     <span className="capitalize">{event.state}{!!event.selected&&' · Release selected'}</span>
    </li>)}
   </ol>
   {!r.events.length&&<p>No recorded changes remain for this job.</p>}
   {data.eventPage>1&&<button className={control} onClick={()=>change(()=>events(data.eventPage-1))}>Newer changes</button>}
   {r.more&&<button className={control} onClick={()=>change(()=>{search('#'+r.id);go(1);events(data.eventPage+1)})}>Older changes</button>}
  </details>)}
  {data&&data.pages>1&&<div className="flex flex-wrap items-center gap-2">
   <button className={control} disabled={data.page===1} onClick={()=>change(()=>go(data.page-1))}>Previous</button>
   {data.page} / {data.pages}
   <button className={control} disabled={data.page===data.pages} onClick={()=>change(()=>go(data.page+1))}>Next</button>
  </div>}
 </section>
}
