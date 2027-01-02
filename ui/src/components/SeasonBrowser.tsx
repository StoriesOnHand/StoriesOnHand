import { cardLabel } from '../status';
import React, {useContext, useEffect, useState} from 'react';
import {ChevronDown, Eye} from 'lucide-react';
import {MissingRequests} from '../missingRequests';
import {api} from '../api';
import {rows, text, validId} from '../hub';
import type {Episode} from '../types/glassarr';

type Season = {number:number;total:number|null;available:number[];covered:boolean;missing?:number};
type Props = {id:string;refreshKey?:object;onToggle?:(ep:Episode)=>void};
const pad=(n:number)=>String(n).padStart(2,'0');

export function RequestEpisodes({id}:{id:string}){
  const [open,setOpen]=useState(false);
  return <div className="border-t border-outline-variant/25 pt-2">
    <button type="button" aria-expanded={open} onClick={()=>setOpen(!open)}
      className="flex gap-2 items-center min-h-10 text-sm font-medium text-primary">
      <ChevronDown size={16} className={open?'rotate-180':''}/>{open?'Hide episodes':'Show episodes'}
    </button>
    {open && <SeasonBrowser id={id}/>}
  </div>;
}

export function SeasonBrowser({id,onToggle,refreshKey}:Props){
  const requestMissing=useContext(MissingRequests);
  const [saved,setSaved]=useState<{id:number;createdAt:string}>();
  const [allowed,allow]=useState(false);
  const [picked,pick]=useState<number[]|null>(null);
  const [busy,setBusy]=useState(false);
  const [seasons,setSeasons]=useState<Season[]>([]);
  const [status,setStatus]=useState('Checking library…');
  const [reload,retry]=useState(0);
  useEffect(()=>{
    const c=new AbortController();
    setStatus('Checking library…');
    api(`catalog/${id}/seasons?inventory=1`,c.signal).then(data=>{
      if(c.signal.aborted)return;
      const list=rows(data.items).filter(s=>Number.isInteger(s.number)).map(s=>({
        covered:s.coveredByYou===true,missing:validId(s.missingCount)?s.missingCount:undefined,number:s.number,total:validId(s.episodeCount)&&s.episodeCount<=10000?s.episodeCount:null,
        available:Array.isArray(s.available)?s.available.filter(validId):[],
      })).sort((a,b)=>Number(a.number===0)-Number(b.number===0)||a.number-b.number);
      setSaved(data.savedSeries??undefined);
      allow(data.canAddMissing===true);
      setSeasons(list);
      setStatus(list.length?'':'No seasons listed yet.');
    }).catch(()=>{if(!c.signal.aborted)setStatus('Could not load seasons.')});
    return ()=>c.abort();
  },[id,reload,refreshKey]);
  const regular=seasons.filter(s=>s.number>0);
  const incomplete=regular.filter(s=>s.missing || (s.total!==null && s.available.length<s.total));
  const gaps=incomplete.filter(s=>!s.covered);
  const selection=gaps.map(s=>s.number).filter(n=>picked?.includes(n));
  const have=regular.reduce((n,s)=>n+s.available.length,0);
  const known=regular.length>0 && regular.every(s=>s.total!=null && s.available.length<=s.total) && regular.some(s=>Number(s.total)>0);
  const total=regular.reduce((n,s)=>n+(s.total||0),0);
  return <section className="glass-panel rounded-2xl p-3 sm:p-5 min-w-0">
    <div className="flex flex-wrap gap-2 items-center justify-between pb-3">
      <h2 className="font-display text-lg font-semibold">Episodes</h2>
      {regular.length>0 && <span className="text-sm text-primary">{known && have>0 && have<total && <strong className="block">{cardLabel.partial}</strong>}{have}{known?` of ${total}`:''} in library</span>}
    </div>
    {!status && allowed && requestMissing && incomplete.length>0 && (gaps.length===0?
      <p className="text-sm text-on-surface-variant pb-3">Missing episodes already requested. Check Requests for progress or a saved request waiting to start.</p>:
      picked===null?<button type="button" className="rounded-xl bg-primary/10 text-primary font-semibold text-sm px-4 py-3 mb-3"
        onClick={()=>pick(gaps.map(s=>s.number))}>Request missing episodes</button>:
      <fieldset disabled={busy} className="text-sm pb-4 space-y-3">
        <legend className="font-semibold pb-2">Request missing episodes</legend>
        {saved && <p>Only the seasons you select will be used for your saved request.</p>}
        <p className="text-on-surface-variant">Episodes already in your library are skipped. Upcoming episodes wait until they air.</p>
        <div className="grid sm:grid-cols-2 max-h-52 overflow-y-auto">
          {gaps.map(s=><label key={s.number} className="flex items-center gap-2 min-h-11">
            <input type="checkbox" checked={selection.includes(s.number)}
              onChange={e=>pick(e.target.checked?[...selection,s.number]:selection.filter(n=>n!==s.number))}/>
            Season {s.number} · {s.missing??(Number(s.total)-s.available.length)} missing
          </label>)}
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <button type="button" disabled={!selection.length||busy} className="rounded-xl bg-primary text-on-primary font-semibold px-4 py-3 disabled:opacity-50"
            onClick={async()=>{setBusy(true);try{if(await requestMissing(id,selection,saved))pick(null)}finally{setBusy(false)}}}>
            {busy?'Saving…':'Confirm request'}
          </button>
          <button type="button" className="px-3 py-3" onClick={()=>pick(null)}>Cancel</button>
        </div>
      </fieldset>)}
    {status && <p role="status" className="text-sm text-on-surface-variant">{status}
      {!status.includes('…') && <button type="button" className="ml-3 text-primary" onClick={()=>retry(n=>n+1)}>Retry</button>}</p>}
    {seasons.map((s,index)=><SeasonPanel defaultOpen={!!onToggle&&index===0&&Number(s.total)<=50} key={id+':'+s.number} id={id} season={s} onToggle={onToggle}/>)}
  </section>;
}

function SeasonPanel({id,season:s,onToggle,defaultOpen}:Props & {season:Season;defaultOpen:boolean}){
  const [open,setOpen]=useState(defaultOpen);
  const [entries,setEntries]=useState<Episode[]>([]);
  const [status,setStatus]=useState('');
  const [reload,retry]=useState(0);
  const season=s.number;
  const label=season===0?'Specials':`Season ${season}`;
  useEffect(()=>{
    if(!open)return;
    const c=new AbortController();
    async function load(){
      const result=new Map<number,Episode>();
      setStatus('Loading episode titles…');
      try{
        for(let page=1;page<=200;page++){
          const data=await api(`catalog/${id}/episodes?season=${season}&page=${page}`,c.signal);
          if(c.signal.aborted)return;
          for(const e of rows(data.items)){
            if(e.season!==season || !validId(e.number))continue;
            const downloaded=e.inLibrary===true;
            result.set(e.number,{id:`${season}:${e.number}`,season,number:e.number,page,
              title:text(e.name)||`Episode ${e.number}`,airDate:text(e.airDate),
              monitored:e.requestedByYou===true,downloaded,
              canMonitor:data.canMonitor===true && typeof e.requestedByYou==='boolean',
              quality:downloaded?'In library':e.airDate&&e.aired===false?'Upcoming':e.requested?'Requested':'Not in library'});
          }
          if(!data.hasMore)break;
        }
      }catch{if(c.signal.aborted)return;}
      if(c.signal.aborted)return;
      const missing=result.size<(s.total||0)||s.available.some(n=>!result.has(n));
      const library=new Set(s.available);
      const numbers=new Set(s.available);
      // A provider may use non-contiguous numbering. Never invent gaps in a complete list.
      if(result.size<(s.total||0))for(let n=1;n<=(s.total||0);n++)numbers.add(n);
      for(const n of numbers)if(!result.has(n)){
        result.set(n,{id:`${season}:${n}`,season,number:n,page:1,title:`Episode ${n}`,airDate:'',
          monitored:false,canMonitor:false,downloaded:library.has(n),quality:library.has(n)?'In library':'Not in library'});
      }
      setEntries([...result.values()].sort((a,b)=>a.number-b.number));
      setStatus(missing?'Some episode details are unavailable.':'');
    }
    void load();
    return ()=>c.abort();
  },[open,id,season,reload,s]);
  const count=entries.length?entries.filter(e=>e.downloaded).length:s.available.length;
  const total=s.total==null?null:entries.length||s.total;
  return <div className="border-t border-outline-variant/30">
    <button type="button" aria-expanded={open} onClick={()=>setOpen(!open)}
      className="w-full py-4 flex items-center gap-3 text-left hover:text-primary">
      <ChevronDown size={17} className={open?'rotate-180':''}/>
      <span className="font-medium">{label}</span>
      {!!total&&<progress max={total} value={count} aria-label={label+" in library"}/>}
      <span className={`ml-auto text-xs font-mono ${total===count?'text-success':'text-on-surface-variant'}`}>
        {count}{total?` / ${total}`:''} in library
      </span>
    </button>
    {open && <div className="pb-3">
      {status && <p className="text-xs text-on-surface-variant py-2" role="status">{status}
        {!status.includes('…') && <button type="button" className="ml-3 text-primary" onClick={()=>retry(n=>n+1)}>Retry</button>}</p>}
      <ol className="divide-y divide-white/5">
        {entries.map(ep=><li key={ep.id} className="flex items-center gap-2 sm:gap-4 py-3">
          <span className="text-xs font-mono text-primary">S{pad(season)}E{pad(ep.number)}</span>
          <div className="flex-1 min-w-0">
            <div className="text-sm break-words">{ep.title}</div>
            {ep.airDate && <time className="text-xs text-on-surface-variant">{ep.airDate}</time>}
          </div>
          <span className={`text-xs max-w-20 text-right ${ep.downloaded?'text-success':'text-on-surface-variant'}`}>{ep.quality}</span>
          {onToggle && ep.canMonitor && (ep.monitored || !ep.downloaded) && <button type="button"
            className="p-2 hover:text-primary" aria-label={`${ep.monitored?'Unmonitor':'Request'} S${season}E${ep.number}`}
            onClick={()=>onToggle(ep)}>{ep.monitored?<Eye size={16}/>:<span className="text-xs font-semibold text-primary">Request</span>}</button>}
        </li>)}
      </ol>
    </div>}
  </div>;
}
