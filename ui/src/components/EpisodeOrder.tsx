import {useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

import {mapRange,type Mapping} from '../episodeRange';
const fields=['sceneSeason','sceneEpisode','absolute'] as const;
const labels=['Release season','Release episode','Absolute'];
const button='rounded-xl bg-primary/15 px-4 py-2 text-sm font-medium text-primary disabled:opacity-40';
const input='w-full min-w-0 rounded-xl border border-white/15 bg-surface-container px-3 py-2 text-base';

export function EpisodeOrder({id,csrf}:{id:string;csrf:string}){
 const root='admin/catalog/'+id+'/numbering';
 const [data,set]=useState<Row>(),[values,edit]=useState<Mapping[]>([]),[groups,choose]=useState<Row[]>([]);
 const [busy,wait]=useState(false),[message,say]=useState(''),[dirty,mark]=useState(false);
 const query=(season:number,page:number)=>'?season='+season+'&page='+page;
 async function run(task:()=>Promise<void>){
  if(busy)return;
  wait(true);say('');
  try{await task()}catch(e){say((e as Error).message)}finally{wait(false)}
 }
 async function load(season?:number,page=1){
  const v=await api(root+(season===undefined?'':query(season,page)));
  set(v);mark(false);
  edit(v.items.map((r:Row)=>({episode:r.number,sceneSeason:r.mapping?.scene?.season??null,
   sceneEpisode:r.mapping?.scene?.episode??null,absolute:r.mapping?.absolute??null,date:!!r.mapping?.airDate})));
 }
 function navigate(season?:number,page=1){
  if(!dirty||confirm('Discard the edits on this page?'))void run(()=>load(season,page))
 }
 function change(i:number,patch:Partial<Mapping>){
  edit(values.map((v,j)=>i===j?{...v,...patch}:v));mark(true);say('')
 }
 function preview(groupId:string){
  if(!data||!groupId||(dirty&&!confirm('Replace the edits for matched episodes with this preview?')))return;
  void run(async()=>{
   const v=await api(root+'/preview'+query(data.season,data.page),undefined,{csrf,body:{groupId}});
   if(!v.items.length){say('This order has no matching episodes on this page.');return}
   edit(values.map(r=>({...r,...v.items.find((a:Row)=>a.episode===r.episode)})));
   mark(true);say(v.message)
  })
 }
 function save(){
  if(!data)return;
  void run(async()=>{
   const v=await api(root+query(data.season,data.page),undefined,{csrf,body:{revision:data.revision,mappings:values}});
   set({...data,revision:v.revision});mark(false);say(v.message)
  })
 }
 return <section className="glass-panel rounded-2xl p-5 mt-5 space-y-3">
  <h2 className="text-lg font-semibold">Episode matching</h2>
  <p className="text-sm text-on-surface-variant">Match releases that use a different order or continuous anime numbering. Your library keeps its original episode names and folders.</p>
  {!data?<button className={button} disabled={busy} onClick={()=>navigate()}>Review episode order</button>:
   <fieldset disabled={busy} className="min-w-0 space-y-4">
    <div className="flex gap-3 flex-wrap items-end">
     <label className="min-w-0 text-sm">Season<select className={input} value={data.season} onChange={e=>navigate(Number(e.target.value))}>
      {data.seasons.map((s:Row)=><option key={s.number} value={s.number}>{s.name||'Season '+s.number}</option>)}</select></label>
     {data.readOnly?<span className="text-sm">Demo preview only. Changes are not saved.</span>:!groups.length?<button className={button} onClick={()=>run(async()=>{const v=await api(root+'/groups');choose(v.items);if(!v.items.length)say('No alternate orders found. You can still enter numbers below.')})}>Find alternate orders</button>:
      <label className="min-w-0 text-sm">Preview an order<select className={input} value="" onChange={e=>preview(e.target.value)}><option value="">Choose an order</option>{groups.map(g=><option key={g.id} value={g.id}>{g.name}</option>)}</select></label>}
    </div>
    {values.length>1&&<RangeEditor key={data.season+'-'+data.page+'-'+data.revision}
      rows={values} apply={rows=>{edit(rows);mark(true);say(data.readOnly?'Preview only. No changes saved.':'Review the changed numbers below. Save this page to apply them.')}}/>}
    {values.map((v,i)=><div key={v.episode} className="border-t border-white/10 pt-3 space-y-2">
     <strong>{v.episode} · {data.items[i].name||'Untitled'}</strong>
     <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">{fields.map((f,j)=><label key={f} className="text-xs text-on-surface-variant">{labels[j]}
      <input className={input} type="number" min={j?1:0} max={j?10000:1000} value={v[f]??''} onChange={e=>change(i,{[f]:e.target.value===''?null:Number(e.target.value)})}/></label>)}</div>
     <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
      {data.items[i].airDate&&<label><input type="checkbox" checked={v.date} onChange={e=>change(i,{date:e.target.checked})}/> Match by air date · {data.items[i].airDate}</label>}
      <button className="text-primary" onClick={()=>change(i,{sceneSeason:null,sceneEpisode:null,absolute:null,date:false})}>Reset episode</button>
     </div>
    </div>)}
    {!values.length&&<p>No numbered episodes in this season.</p>}
    <div className="flex flex-wrap gap-2 items-center">
     <button className={button} disabled={!dirty||data.readOnly} onClick={save}>Save this page</button>
     {data.totalPages>1&&<><button className={button} disabled={data.page===1} onClick={()=>navigate(data.season,data.page-1)}>Previous</button>
     {data.page} / {data.totalPages}<button className={button} disabled={!data.hasMore} onClick={()=>navigate(data.season,data.page+1)}>Next</button></>}
    </div>
   </fieldset>}
  <p role="status" className="text-sm text-on-surface-variant">{busy?'Checking episode order…':message}</p>
 </section>
}


function RangeEditor({rows,apply}:{rows:Mapping[];apply:(rows:Mapping[])=>void}){
 const [absolute,setAbsolute]=useState(false);
 const [first,setFirst]=useState(String(rows[0].episode));
 const [last,setLast]=useState(String(rows[rows.length-1].episode));
 const [season,setSeason]=useState('');
 const [start,setStart]=useState('');
 let next:Mapping[]|undefined;
 let error='';
 if(start&&(absolute||season)){
  try{next=mapRange(rows,Number(first),Number(last),absolute?null:Number(season),Number(start))}
  catch(e){error=(e as Error).message}
 }
 const changed=next?.filter((r,i)=>r.absolute!==rows[i].absolute||r.sceneSeason!==rows[i].sceneSeason||r.sceneEpisode!==rows[i].sceneEpisode);
 const label=(row:Mapping)=>absolute?row.absolute??'—':row.sceneSeason===null?'—':'S'+row.sceneSeason+' E'+row.sceneEpisode;
 return <details className="border-t border-white/10">
  <summary className="py-3 cursor-pointer text-sm font-semibold text-primary">Number several episodes</summary>
  <div className="space-y-3 text-sm">
   <label className="block">Numbering
    <select className={input} value={absolute?'absolute':'season'} onChange={e=>{setAbsolute(e.target.value==='absolute');setStart('')}}>
     <option value="season">Release season and episode</option><option value="absolute">Continuous episode numbers</option>
    </select>
   </label>
   <div className="grid grid-cols-2 gap-3">
    <label>First episode<select className={input} value={first} onChange={e=>setFirst(e.target.value)}>
     {rows.map(r=><option key={r.episode}>{r.episode}</option>)}
    </select></label>
    <label>Last episode<select className={input} value={last} onChange={e=>setLast(e.target.value)}>
     {rows.map(r=><option key={r.episode}>{r.episode}</option>)}
    </select></label>
    {!absolute&&<label>New season<input className={input} type="number" min={0} max={1000} value={season} onChange={e=>setSeason(e.target.value)}/></label>}
    <label>Start at<input className={input} type="number" min={1} max={10000} value={start} onChange={e=>setStart(e.target.value)}/></label>
   </div>
   {!absolute&&<p>Alternate season numbering applies to this entire show. Episodes without a mapping will no longer match by season and episode number.</p>}
   {error&&<p role="alert">{error}</p>}
   {next&&changed&&<div>
    <p role="status">{changed.length} changes on this page</p>
    <ul className="max-h-44 overflow-auto divide-y divide-white/10">{next.map((r,i)=>label(r)!==label(rows[i])&&
      <li className="flex justify-between py-2" key={r.episode}><span>Episode {r.episode}</span><span>{label(rows[i])} → {label(r)}</span></li>)}</ul>
    <button type="button" className={button} disabled={!changed.length} onClick={()=>{apply(next);setStart('')}}>Fill for review</button>
   </div>}
  </div>
 </details>
}
