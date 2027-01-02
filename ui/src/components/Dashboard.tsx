import {Inbox,Search,Clock,Users} from 'lucide-react';
import {useEffect,useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';
import type {HouseholdRequest} from '../types/glassarr';

type Props={requests:HouseholdRequest[];approve:(id:string)=>void;decline:(id:string)=>void;stale:boolean;demo:boolean};
export function Dashboard({requests,approve,decline,stale,demo}:Props){
  const [system,setSystem]=useState<Row>();
  const [services,setServices]=useState<Row[]>();
  const [error,fail]=useState(false);
  useEffect(()=>{
    const controller=new AbortController();
    const read=(url:string,set:(v:Row)=>void)=>api(url,controller.signal)
      .then(v=>{if(!controller.signal.aborted)set(v)})
      .catch(()=>{if(!controller.signal.aborted)fail(true)});
    void read('admin/video-system',setSystem);
    void read('admin/connections/configuration',v=>setServices(rows(v.items)));
    return ()=>controller.abort();
  },[]);
  const pending=requests.filter(r=>r.status==='pending');
  return <section className="dashboard">
    <header><h1>Dashboard</h1><a href="/requests">Review requests →</a></header>
    {error&&<p role="alert">Some details could not load. Refresh to try again.</p>}
    <dl className="kpis">{Object.entries({'Requests':system?.requests,'Searching':system?.queueCounts?.searching,
      'Queued':system?.queueCounts?.queued,'Household members':system?.members}).map(([label,n],i)=>{const Icon=[Inbox,Search,Clock,Users][i];return <div key={label} className="kpi"><dt><span className={'n '+['b','a','g','v'][i]}><Icon size={22}/></span><span className="l">{label}</span></dt><dd><b>{n??'—'}</b></dd></div>})}</dl>
    <article><h2>Approvals</h2>
      {!pending.length&&<p>No pending approvals in recent requests.</p>}
      {pending.slice(0,5).map(r=><div key={r.id}>
        {r.posterUrl&&<img alt="" src={r.posterUrl}/>}
        <span><strong>{r.title}</strong><small>{r.requestedBy} · {r.quality}</small></span>
        {r.canManage&&!demo&&<>
          <button disabled={stale} onClick={()=>decline(r.id)}>Decline</button>
          <button disabled={stale} onClick={()=>approve(r.id)}>Approve</button>
        </>}
      </div>)}
      <a href="/requests">All requests →</a>
    </article>
    <article><h2>Services</h2>
      {services?.map(s=><div key={s.id}><span>{s.label||s.name||s.id}</span><small>{s.configured?'Configured':'Off'}</small></div>)}
      {services?.length===0&&<p>{demo?'Connections are disabled in the demo.':'No connections configured.'}</p>}
      <a href="/settings?tab=connections">Manage connections →</a>
    </article>
    <article><h2>Recent requests</h2>{requests.slice(0,6).map(r=>
      <div key={r.id}><span><strong>{r.title}</strong><small>{r.statusText||r.status}</small></span></div>)}</article>
    <article><h2>Storage and downloads</h2>
      <div>Free on the data drive <strong>{system?system.freeGB+' GB':'—'}</strong></div>
      <div>Database <strong>{system?system.dbMB+' MB':'—'}</strong></div>
      <div>Downloads <strong>{system?(system.downloads?'Enabled':'Paused'):'—'}</strong></div>
      <div>Worker <strong>{system?(system.worker?'Running':'Idle'):'—'}</strong></div>
    </article>
  </section>
}
