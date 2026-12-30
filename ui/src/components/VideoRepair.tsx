import {useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

const names:Record<string,string>={cover:'Poster',backdrop:'Backdrop',description:'Synopsis',rating:'Audience score'};
function Field({name,value}:{name:string;value:string|number}){
 if(!value)return <span>Missing</span>;
 if(name==='cover'||name==='backdrop')return <img src={String(value)} alt={names[name]} referrerPolicy="no-referrer" className="max-h-48 w-full object-contain"/>;
 return <p>{value}</p>
}

export function VideoRepair({csrf}:{csrf:string}){
 const [query,search]=useState(''),[results,list]=useState<Row>(),[plan,preview]=useState<Row>();
 const [busy,lock]=useState(false),[message,say]=useState(''),[fields,select]=useState<string[]>([]);
 async function run(job?:Row,apply=false){
  if(busy)return;
  lock(true);say('');
  try{
   if(!job){
    list(undefined);preview(undefined);
    list(await api('admin/video-repair?q='+encodeURIComponent(query.trim())));
    return;
   }
   const body=apply?{preview:plan?.preview,fields}:{preview:true};
   preview(undefined);select([]);
   const result=await api('admin/video-repair/'+job.id,undefined,{csrf,body});
   if(apply)say(result.message);
   else preview({...result,job});
  }catch(e){say(e instanceof Error?e.message:'Could not check this title.')}
  finally{lock(false)}
 }
 return <details className="min-w-0">
  <summary className="cursor-pointer font-semibold">Repair artwork and details</summary>
  <fieldset disabled={busy} className="space-y-3 min-w-0 mt-3">
   <p>Look up a saved movie or series. Compare the same provider ID before saving. Files, requests and release dates stay unchanged.</p>
   <div className="actions">
    <label>Saved title<input maxLength={150} value={query} onChange={e=>{search(e.target.value);list(undefined);preview(undefined);say('')}} onKeyDown={e=>{if(e.key==='Enter'){e.preventDefault();if(query.trim())void run()}}}/></label>
    <button disabled={!query.trim()} onClick={()=>run()}>Find saved titles</button>
   </div>
   <p role="status">{busy?'Checking…':message}</p>
   {results&&!results.items.length&&<p>No saved TMDB or Cinemeta titles found.</p>}
   {results?.more&&<p>Try a more specific title to narrow the results.</p>}
   {!plan&&results?.items.map((job:Row)=><div key={job.id}>
    <button onClick={()=>run(job)}>Check {job.title} {job.year} · {job.kind} · {job.provider} {job.providerId}</button>
   </div>)}
   {plan&&<>
    <h3>{plan.job.title} · {plan.job.provider} {plan.job.providerId}</h3>
    {!Object.keys(plan.changes).length&&<p>The provider has no new details for this title.</p>}
    {Object.keys(plan.changes).map(name=><div key={name} className="border-t py-3 space-y-2">
     <label><input type="checkbox" checked={fields.includes(name)} onChange={e=>select(e.target.checked?[...fields,name]:fields.filter(k=>k!==name))}/> Update {names[name]}</label>
     <div className="grid sm:grid-cols-2 gap-3">
      <div><strong>Saved</strong><Field name={name} value={plan.current[name]}/></div>
      <div><strong>Provider</strong><Field name={name} value={plan.changes[name]}/></div>
     </div>
    </div>)}
    <div className="actions">
     <button disabled={!fields.length} onClick={()=>run(plan.job,true)}>Save selected fields</button>
     <button onClick={()=>preview(undefined)}>Back to results</button>
    </div>
   </>}
  </fieldset>
 </details>
}
