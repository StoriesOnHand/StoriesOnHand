import {useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

type Mapping={episode:number;sceneSeason:number|null;sceneEpisode:number|null;absolute:number|null;date:boolean};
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
     {!groups.length?<button className={button} onClick={()=>run(async()=>{const v=await api(root+'/groups');choose(v.items);if(!v.items.length)say('No alternate orders found. You can still enter numbers below.')})}>Find alternate orders</button>:
      <label className="min-w-0 text-sm">Preview an order<select className={input} value="" onChange={e=>preview(e.target.value)}><option value="">Choose an order</option>{groups.map(g=><option key={g.id} value={g.id}>{g.name}</option>)}</select></label>}
    </div>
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
     <button className={button} disabled={!dirty} onClick={save}>Save this page</button>
     {data.totalPages>1&&<><button className={button} disabled={data.page===1} onClick={()=>navigate(data.season,data.page-1)}>Previous</button>
     {data.page} / {data.totalPages}<button className={button} disabled={!data.hasMore} onClick={()=>navigate(data.season,data.page+1)}>Next</button></>}
    </div>
   </fieldset>}
  <p role="status" className="text-sm text-on-surface-variant">{busy?'Checking episode order…':message}</p>
 </section>
}
