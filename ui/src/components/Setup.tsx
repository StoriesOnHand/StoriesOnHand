import {CategoryPicker} from './CategoryPicker';
import {chosenShelves,preferenceUpdate} from '../hub';
import {useEffect,useRef,useState} from 'react';
import {Admin} from './Admin';
import {api} from '../api';
import type {Row} from '../hub';

const steps=[
 ['connections','Connect your services','Browse without a key. For downloads, test and save a download client. Media servers and metadata keys are optional.'],
 ['indexers','Choose sources','Enable the indexers you use. Check each connection before continuing.'],
 ['libraries','Choose library folders','Use a writable folder inside the container for each category you download.'],
 ['quality','Choose quality','Choose profiles for the formats and sizes you prefer. You can keep the defaults.'],
 ['review','Review your setup','You can change these settings anytime. Review the release country and download settings before finishing.']
];
export function Setup({csrf,user,preferences}:{csrf:string;user:Row;preferences:Row}){
 const [automatic,setAutomatic]=useState(true);
 const [country,region]=useState('');
 const [categories,choose]=useState(()=>chosenShelves(preferences));
 const [step,set]=useState(-1), [msg,say]=useState(''),[busy,wait]=useState(false),[review,show]=useState<Row>();
 useEffect(()=>{api('admin/setup').then(v=>set(v.completed?0:v.step)).catch(e=>say(e.message))},[]);
 useEffect(()=>{
  if(step!==4)return;
  Promise.all([api('admin/setup'),api('admin/video-indexers'),api('admin/settings')]).then(([s,i,r])=>{
    const code=r.movieWindow?.country||'US';
    let localeRegion:string|undefined;
    try {localeRegion=new Intl.Locale(navigator.language).region} catch { /* browser has no region */ }
    const suggestion=r.instanceCountry&&r.instanceCountry!=='US'?r.instanceCountry:localeRegion;
    region(!r.releaseCountrySet&&/^[A-Z]{2}$/.test(suggestion||'')?suggestion:code);show({...s,code,releaseCountrySet:r.releaseCountrySet,fallback:r.movieWindow?.fallbackCountry,indexers:i.items.filter((v:Row)=>v.enabled).length,catalog:i.catalogActive,legacy:i.legacyConnected})
  }).catch(e=>say(e.message))
 },[step]);
 async function move(n:number){
  wait(true);say('');
  try{
   if(n===5){
    if(!review||!/^[A-Z]{2}$/.test(country))throw Error('Enter a two-letter release country.');
    if(country!==review.code||!review.releaseCountrySet)await api('admin/movie-window',undefined,{csrf,body:{window:'home',country,...(review.fallback&&review.fallback!==country?{fallbackCountry:review.fallback}:{})}});
    const videoShelves=categories.join(',');
    const current=await api('preferences');
    await api('preferences',undefined,{csrf,body:preferenceUpdate(current,{videoShelves})});
    if((await api('preferences')).videoShelves!==videoShelves)throw Error('Categories were not saved. Try again.');
    await api('admin/setup/finish',undefined,{csrf,body:{confirm:true,...(review.automaticDefault?{automaticDownloads:automatic}:{})}});
    location.replace('/discover');return
   }
   await api('admin/setup/progress',undefined,{csrf,body:{step:n}});
   show(undefined);set(n);window.scrollTo(0,0)
  }catch(e){say((e as Error).message)}finally{wait(false)}
 }
 const [tab,title,help]=steps[step]||[];
 return <main className="studio max-w-5xl mx-auto p-4 sm:p-8">
 <article><small>Stories on Hand · Guided setup</small>
 {step>=0&&<><progress className="w-full accent-sky-400" max={5} value={step+1}/>
 <h1 className="text-2xl font-bold">{step+1} / 5 · {title}</h1><p>{help}</p>
 {step===4&&<label>Movie home-release country<input aria-label="Release country" value={country} maxLength={2} placeholder="US or GB" onChange={e=>region(e.target.value.toUpperCase())}/><small>Use the country where you want a confirmed digital or physical release. This is separate from recommendations.</small></label>}
 {step===4&&review?.automaticDefault&&<label className="block rounded-2xl p-4 glass-well">
   <input type="checkbox" checked={automatic} disabled={busy} onChange={e=>setAutomatic(e.target.checked)}/> Automatically download new approved requests
   <small>Movies wait for home release. Episodes wait until they air. Set up an indexer, download client and library folders first. Earlier saved requests stay on hold.</small>
 </label>}
 {step===4&&<CategoryPicker selected={categories} change={choose} busy={busy}/>}
 {review&&<p>{review.connections.filter((r:Row)=>r.configured).length} services configured · {review.indexers} direct indexers enabled {review.catalog?"· Catalog active":review.legacy?"· Saved connector active":""} · {review.folders.length} folders · Downloads {(review.automaticDefault?automatic:review.downloadsEnabled)?'enabled':'paused'}</p>}
 <fieldset disabled={busy} className="actions">
 {step>0&&<button onClick={()=>move(step-1)}>Back</button>}
 <button className="primary" onClick={()=>move(step+1)}>{step===4?'Finish setup':'Continue'}</button></fieldset>
 {step<4&&<small>Save changes below before continuing. Optional steps can be skipped.</small>}</>}
 <button onClick={()=>{sessionStorage.setItem('setup-later','1');location.assign('/discover')}}>Browse now · resume in Settings</button>
 <p role="alert">{msg}</p></article>
 {step>=0&&step<4&&<Admin key={tab} csrf={csrf} tab={tab} user={user}/>}</main>
}

export function Removal({id,csrf,refresh,dismiss}:{id:string;csrf:string;refresh:(message:string)=>void;dismiss?:()=>void}){
 const dialog=useRef<HTMLDialogElement>(null);
 const started=useRef(false);
 useEffect(()=>{
   if(!dialog.current)return;
   const node=dialog.current;
   node.showModal();
   if(!started.current){started.current=true;void run(false)}
   return ()=>node.close();
 },[]);
 const [plan,set]=useState<Row>(),[busy,wait]=useState(false),[msg,say]=useState('');
 const [selected,choose]=useState<number[]>([]);
 const [entire,setEntire]=useState(false);
 const scoped=plan?.series===true && !entire;
 const files:Row[]=plan?.files??[];
 const groups=new Map<number,number>();
 for(const file of files)if(Number.isInteger(file.season))groups.set(file.season,(groups.get(file.season)??0)+1);
 const matched=scoped?files.filter(f=>selected.includes(f.season)):files;
 const unknown=files.filter(f=>!Number.isInteger(f.season)).length;
 async function run(remove:boolean){
  wait(true);say('');
  try{
   const body=remove?{planId:plan!.planId,confirmation:plan!.title,...(scoped?{seasons:selected}:{entireSeries:entire,requestRevision:plan!.requestRevision,removeRequests:Boolean(plan!.removeRequests)})}:{};
   const v=await api('admin/catalog/'+id+(remove?'/remove-library':'/removal-preview'),undefined,{csrf,body});
   if(!remove){choose([]);setEntire(false);set(v)}else{set(undefined);say(v.message);refresh(v.message)}
  }catch(e){say((e as Error).message);set(undefined)}finally{wait(false)}
 }
 const content=<section className="studio"><article><fieldset disabled={busy}>
 {busy?<p role="status">{plan?"Removing files…":"Checking files…"}</p>:!plan?<button onClick={()=>run(false)}>Review library removal</button>:<>
 <h2>Remove {plan.title}?</h2>
 {plan.demo&&<p>Demo only. This preview uses sample files and won’t change your library.</p>}
 {plan.series&&<fieldset className="my-3 grid gap-2">
   <legend className="font-semibold">Choose what to remove</legend>
   <label><input type="radio" name="removal-scope" checked={scoped} onChange={()=>setEntire(false)}/> Selected seasons</label>
   {scoped&&<>
    <div className="grid grid-cols-2 gap-2 max-h-56 overflow-y-auto">
     {[...groups.keys()].sort((a,b)=>a-b).map(n=><label key={n} className="flex items-center gap-2 p-2 rounded-xl border border-white/15 min-h-11">
      <input type="checkbox" checked={selected.includes(n)} onChange={e=>choose(e.target.checked?[...selected,n]:selected.filter(i=>i!==n))}/>
      <span>{n===0?'Specials':'Season '+n} <small>({groups.get(n)})</small></span>
     </label>)}
    </div>
    {unknown>0&&<p>{unknown} files without a clear season will be kept.</p>}
    <p>Monitoring stops for the selected seasons only. Household requests stay in place.</p>
   </>}
   <label><input type="radio" name="removal-scope" checked={entire} onChange={()=>{setEntire(true);choose([])}}/> Entire series</label>
 </fieldset>}
 {scoped&&selected.length>0&&<p role="status">Selected: {[...selected].sort((a,b)=>a-b).map(n=>n===0?'Specials':'Season '+n).join(', ')}</p>}
 <p>{matched.length} matched files · {plan.retentionDays?'Recoverable for '+plan.retentionDays+' days':'Permanent deletion. The recycle bin is disabled.'} {!scoped&&'Monitoring stops for this title.'}</p>
 <details><summary>Review files</summary>{matched.map((f:Row)=><p key={f.name} className="break-all">{f.name}</p>)}</details>
 {!scoped&&plan.requestCount>0&&<label><input type="checkbox" checked={!!plan.removeRequests} onChange={e=>set({...plan,removeRequests:e.target.checked})}/> Also permanently remove {plan.requestCount} matching household requests. Restoring files will not restore requests.</label>}
 {!plan.canDelete&&<p>{plan.activeDownloads?'Wait for the active transfer to finish.':'No verified files to remove.'}</p>}
 <button onClick={()=>dismiss?dismiss():set(undefined)}>Cancel</button>
 <button disabled={!plan.canDelete||!matched.length} onClick={()=>run(true)}>{plan.demo?'Simulate removal':plan.retentionDays?'Move to recycle bin':'Permanently delete files'}</button></>}
 </fieldset><p role="status">{msg}</p></article></section>;
 if(!dismiss)return content;
 return <dialog ref={dialog} aria-label="Review library removal" onCancel={e=>{e.preventDefault();if(!busy)dismiss()}}
   className="m-auto w-[min(32rem,94vw)] max-h-[85dvh] overflow-auto rounded-2xl bg-[#101820] p-4 text-white backdrop:bg-black/70">
   <button type="button" className="p-2 text-sm underline" disabled={busy} onClick={dismiss}>Close</button>
   {content}
 </dialog>
}

export function Recycle({act,busy}:{act:(path:string,body:Row)=>Promise<Row>;busy:boolean}){
 const [storage,access]=useState<Row>();
 const [task,track]=useState(''),[notice,report]=useState(''),[offline,interrupt]=useState(false);
 useEffect(()=>{
  if(!task||offline)return;
  const c=new AbortController();
  let timer=0;
  async function check(){
   try{
    const result=await api('admin/library/operations/'+encodeURIComponent(task),c.signal);
    if(c.signal.aborted)return;
    if(['queued','running'].includes(result.state)){
     timer=window.setTimeout(check,1500);
     return;
    }
    if(result.state==='complete')report(result.result.message||'Library updated.');
    else{report('');say(result.result?.message||'Check the recycle bin before trying again.')}
    track('');
    if(result.state==='complete')update(x=>x+1);
   }catch{
    if(!c.signal.aborted){interrupt(true);report('Status unavailable. Check again without repeating the operation.')}
   }
  }
  void check();
  return ()=>{c.abort();clearTimeout(timer)};
 },[task,offline]);
 async function operate(i:Row,operation:'restore'|'purge'){
  const restore=operation==='restore';
  if(!confirm(restore?'Restore files for '+i.title+'?':'Permanently delete retained files for '+i.title+'? This cannot be undone.'))return;
  say('');report('');
  const r=await act('library/recycle-bin/'+i.id+'/'+operation,{confirmation:i.title});
  if(r.taskId){
   report((restore?'Restoring ':'Permanently deleting ')+i.title+'…');
   track(r.taskId);
  }
 }
 const [data,set]=useState<Row>(),[days,change]=useState(''),[remove,toggle]=useState(false),[offset,page]=useState(0),[err,say]=useState(''),[tick,update]=useState(0);
 useEffect(()=>{
  const c=new AbortController();
  Promise.all([api('admin/library/recycle-bin?offset='+offset,c.signal),api('admin/removal-default',c.signal),api('admin/library/setup',c.signal)]).then(([v,d,s])=>{if(!c.signal.aborted){access(s);set(v);change(String(v.retentionDays));toggle(d.removeRequests);say('')}}).catch(e=>{if(!c.signal.aborted)say(e.message)});
  return ()=>c.abort()
 },[offset,tick]);
 const reload=()=>update(x=>x+1);
 return <article>{storage?.mode==='isolated'&&<><h2>Library access</h2>
 <p>Imports currently stay in a test folder. Mount a writable media directory at /library to use your shared library.</p>
 <button disabled={busy} onClick={async()=>{if(confirm('Allow imports into your writable library folders? Existing files will stay in place.')){await act('video-storage',{allowLibraryWrites:true});reload()}}}>Enable shared imports</button></>}
 <h2>Recycle bin</h2><p role="alert">{err}</p>
 <p role="status">{notice}</p>
 {offline&&<button onClick={()=>interrupt(false)}>Check status</button>}
 <button disabled={busy||!!task} onClick={reload}>Refresh</button>
 {data&&<fieldset disabled={busy||!!task}>
 <label>Keep removed files for 0–30 days<input type="number" min="0" max="30" value={days} onChange={e=>change(e.target.value)}/></label>
 <p>{days==='0'?'Zero disables the recycle bin. Retained files expire immediately and future removals are permanent.':'Applies to existing items too. Expired files are permanently removed.'}</p>
 <button disabled={+days===data.retentionDays||!Number.isInteger(+days)||days===''||+days<0||+days>30} onClick={async()=>{if(+days<data.retentionDays&&!confirm(+days===0?'Disable the recycle bin and expire all retained files immediately? This cannot be undone.':'Shortening retention may permanently delete older items. Continue?'))return;await act('library/recycle-bin/policy',{retentionDays:+days});reload()}}>Save retention</button>
 <label><input type="checkbox" checked={remove} onChange={e=>toggle(e.target.checked)}/> Select matching household requests for removal by default</label>
 <button onClick={async()=>{await act('removal-default',{removeRequests:remove});reload()}}>Save request preference</button>
 {!data.items.length&&<p>No retained files on this page.</p>}
 {data.items.map((i:Row)=><div className="retained-media" key={i.id}>
 <strong>{i.title}</strong>
 <small>{i.fileCount} {i.fileCount===1?'file':'files'} · {i.state==='purging'?'Permanent cleanup started':i.state==='review'?'Interrupted removal · review before restoring':'Expires '+new Date(i.expiresAt*1000).toLocaleString()}</small>
 <div className="actions">
 <button disabled={i.state==='purging'} onClick={()=>operate(i,'restore')}>Restore</button>
 {['recycled','purging'].includes(i.state)&&<button className="permanent" onClick={()=>operate(i,'purge')}>{i.state==='purging'?'Resume cleanup':'Delete permanently'}</button>}
 </div></div>)}
 {offset>0&&<button onClick={()=>page(offset-50)}>Previous</button>}
 {data.hasMore&&<button onClick={()=>page(offset+50)}>Next</button>}</fieldset>}</article>
}
