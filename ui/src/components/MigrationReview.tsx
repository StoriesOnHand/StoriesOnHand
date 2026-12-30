import {useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

export function MigrationReview({csrf,active}:{csrf:string;active:boolean}){
 const [source,pick]=useState('sonarr'),[plan,setPlan]=useState<Row>(),[history,show]=useState<Row[]>();
 const [busy,lock]=useState(false),[notice,say]=useState(''),[error,fail]=useState('');
 const [fields,setFields]=useState<string[]>([]),[profiles,setProfiles]=useState<number[]>([]),[excluded,include]=useState(false);
 function clear(){setPlan(undefined);setFields([]);setProfiles([]);include(false)}
 async function run(task:()=>Promise<void>){
   if(busy)return;
   lock(true);say('');fail('');
   try{await task()}catch(e){fail((e as Error).message)}finally{lock(false)}
 }
 const root='admin/migration/arr';
 async function refresh(){show(rows((await api(root)).items))}
 async function transition(id:string,undo:boolean){
   if(!confirm(undo?'Undo this import? Later edits will be kept.':'Apply only the selected settings? Existing files and default profiles stay unchanged.'))return;
   await run(async()=>{
     const result=await api(root+'/'+encodeURIComponent(id)+(undo?'/undo':'/apply'),undefined,
       {csrf,body:undo?{confirmed:true}:{fields,profiles,exclusions:excluded}});
     clear();say(result.message);await refresh();
   });
 }
 return <article className="break-words">
 <h2>Import Sonarr or Radarr settings</h2>
 <p>Review naming rules, quality profiles and list exclusions. The source stays unchanged. The key is used for this preview only.</p>
 <fieldset disabled={busy}>
 <form className="actions" autoComplete="off" onSubmit={event=>{
   event.preventDefault();
   const form=event.currentTarget,values=new FormData(form);
   (form.elements.namedItem('apiKey') as HTMLInputElement).value='';
   clear();
   void run(async()=>setPlan(await api(root+'/preview',undefined,{csrf,body:{source,url:String(values.get('address')).trim(),apiKey:String(values.get('apiKey')).trim()}})));
 }}>
 <label>Source<select value={source} onChange={e=>{clear();pick(e.target.value)}}><option value="sonarr">Sonarr</option><option value="radarr">Radarr</option></select></label>
 <label className="grow">Server address<input name="address" type="url" required onChange={clear}/></label>
 <label>Source API key<input name="apiKey" type="password" required autoComplete="off" onChange={clear}/></label>
 <button type="submit">Preview settings</button></form>
 {plan&&<section className="space-y-3">
 <h3>Review changes</h3>
 {active&&plan.changes?.length>0&&<p>Pause downloads and let active jobs finish before importing naming rules.</p>}
 {rows(plan.changes).map(f=><div className="review-item" key={f.id}>
 <label><input type="checkbox" checked={fields.includes(f.id)} disabled={active} onChange={e=>setFields(e.target.checked?[...fields,f.id]:fields.filter(k=>k!==f.id))}/> {f.label}</label>
 <p>Current · {String(f.before)}</p><p>Proposed · {String(f.after)}</p></div>)}
 {rows(plan.qualityProfiles).map(f=><div className="review-item" key={f.id}>
 <label><input type="checkbox" disabled={f.duplicate} checked={profiles.includes(f.id)} onChange={e=>setProfiles(e.target.checked?[...profiles,f.id]:profiles.filter(k=>k!==f.id))}/> {f.name} · {f.duplicate?'Already imported':f.ready?'Ready':'Draft only'}</label>
 <small>Minimum score {f.minimumScore} · Cutoff {String(f.cutoff)}</small>
 {f.issues?.map((issue:string,i:number)=><p key={i}>{String(issue)}</p>)}</div>)}
 {!!plan.newExclusions&&<label><input type="checkbox" checked={excluded} onChange={e=>include(e.target.checked)}/> Import {plan.newExclusions} new list exclusions</label>}
 {plan.skipped?.map((s:string,i:number)=><p key={i}>{s}</p>)}
 {plan.planId?<div className="actions"><button className="primary" disabled={!fields.length&&!profiles.length&&!excluded} onClick={()=>transition(plan.planId,false)}>Apply selected settings</button><button onClick={clear}>Discard preview</button></div>:<p>No compatible changes found.</p>}
 </section>}
 <button onClick={()=>run(refresh)}>View import history</button>
 {history?.length===0&&<p>No imports yet.</p>}
 {history?.map(r=><div className="review-item" key={r.id}><strong>{r.source} · {new Date(r.created*1000).toLocaleString()}</strong>
 <p>{r.fields.join(' · ')}</p>{r.status==='applied'?<button onClick={()=>transition(r.id,true)}>Undo import</button>:<span>Undone</span>}</div>)}
 </fieldset>
 {error&&<p role="alert">{error}</p>}<p role="status">{busy?'Checking…':notice}</p>
 </article>
}
