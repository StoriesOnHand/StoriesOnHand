import {useEffect,useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

type Props={csrf:string};
export function FolderLanguages({settings,csrf}:Props&{settings:Row}){
 const [profiles,update]=useState<Row[]>(rows(settings.folderProfiles));
 const [id,pick]=useState(''),[busy,lock]=useState(false),[message,say]=useState('');
 const folder=profiles.find(p=>String(p.id)===id);
 if(!profiles.length)return null;
 async function save(languages:string[]){
   lock(true);say('');
   try{
     const result=await api('admin/subtitles/folders/'+id,undefined,{csrf,body:{languages}});
     update(result.folderProfiles);say(result.message);
   }catch(e){say((e as Error).message)}finally{lock(false)}
 }
 return <details><summary>Languages by library folder</summary>
 <fieldset disabled={busy}>
 <label>Library folder<select value={id} onChange={e=>{pick(e.target.value);say('')}}>
 <option value="">Select a folder</option>{profiles.map(f=><option key={f.id} value={f.id}>{f.name} · {f.kind}</option>)}
 </select></label>
 {folder&&<form key={id+JSON.stringify(folder.languages)} onSubmit={e=>{
   e.preventDefault();void save(new FormData(e.currentTarget).getAll('languages').map(String))
 }}>
 <label>Folder languages<select multiple required size={6} name="languages" defaultValue={folder.languages}>
 {Object.entries(settings.languagesAvailable||{}).map(([code,n])=><option key={code} value={code}>{String(n)} ({code})</option>)}
 </select></label>
 <div className="actions"><button>Save folder languages</button>
 <button type="button" disabled={!folder.languages.length} onClick={()=>save([])}>Use server languages</button></div></form>}
 </fieldset><p role="status">{message}</p></details>
}

type DoAction=(action:string,body?:Row)=>Promise<void>;
function Choices({job,run}:{job:Row;run:DoAction}){
 const [offsetMs,delay]=useState(0),[fromFps,source]=useState('same'),[toFps,target]=useState('same'),[captionLayout,layout]=useState('source');
 const preview=job.timingPreview;
 const rates=['same','23.976','24','25','29.97','30'].map(n=><option key={n}>{n}</option>);
 const adjustable=['review','preview','missing','failed','blocked','cancelled'].includes(job.state);
 return <>
 {preview&&!preview.expired&&<section>
 <h4>Review adjusted captions</h4>
 {['before','after'].map(k=><div key={k}><strong>{k==='before'?'Original':'Adjusted'}</strong>
 {rows(preview[k]).map(sample=><div key={sample.number}><small>{sample.timing}</small><p className="whitespace-pre-wrap">{sample.text}</p></div>)}</div>)}
 <button className="primary" onClick={()=>run('confirm')}>Save reviewed subtitle</button>
 </section>}
 {preview?.expired&&<p>Preview expired. Search again to refresh the choices.</p>}
 {adjustable&&['review','failed'].includes(job.state)&&job.candidates?.length>0&&<details>
 <summary>Review {job.candidates.length} matches</summary>
 <div className="actions">
 <label>Delay in ms<input type="number" min={-600000} max={600000} value={offsetMs} onChange={e=>delay(Number(e.target.value))}/></label>
 <label>Subtitle FPS<select value={fromFps} onChange={e=>source(e.target.value)}>{rates}</select></label>
 <label>Video FPS<select value={toFps} onChange={e=>target(e.target.value)}>{rates}</select></label>
 <label>Line breaks<select value={captionLayout} onChange={e=>layout(e.target.value)}>
 <option value="source">Original</option><option value="spacing">Clean spacing</option>
 <option value="wrap32">32 characters</option><option value="wrap42">42 characters</option></select></label>
 </div>
 {rows(job.candidates).map(c=><div key={c.id} className="review-item">
 <strong>{c.release||c.provider}</strong><p>{c.provider} · {c.language} {c.hashMatch?'· Verified file match':c.exact?'· Release name matches':'· Check timing'} {c.forced?'· Forced':''} {c.hearingImpaired?'· SDH':''}</p>
 {Number.isFinite(c.matchScore)&&<p>Match {c.matchScore}/100{c.matchReasons?.map((reason:string)=><span key={reason}> · {reason}</span>)}</p>}
 <div className="actions">
 <button disabled={(fromFps==='same')!==(toFps==='same')} onClick={()=>run('preview',{candidateId:c.id,timing:{offsetMs,fromFps,toFps,captionLayout}})}>Preview timing</button>
 <button onClick={()=>run('exclude',{candidateId:c.id})}>Skip match</button>
 </div></div>)}
 </details>}
 <div className="actions">
 {adjustable&&<button onClick={()=>run('retry')}>Search again</button>}
 {adjustable&&job.excludedCount>0&&<details className="w-full">
  <summary className="cursor-pointer">Skipped matches ({job.excludedCount})</summary>
  <p>Restoring matches queues a new check for this file. Other providers’ skips stay in place.</p>
  {rows(job.skippedProviders).map(group=><button key={group.token} onClick={()=>run('restore-provider',{token:group.token})}>
   Restore {group.provider} ({group.count})
  </button>)}
  <button onClick={()=>run('restore-exclusions')}>Restore all skipped matches</button>
 </details>}
 {['queued','missing','review','preview','blocked'].includes(job.state)&&<button onClick={()=>run('cancel')}>Cancel check</button>}
 </div></>
}

export function SubtitleQueue({csrf,paused}:Props&{paused:boolean}){
 const [status,filter]=useState('all'),[page,go]=useState(1),[revision,refresh]=useState(0);
 const [data,show]=useState<Row>(),[busy,lock]=useState(false),[notice,say]=useState(''),[error,fail]=useState('');
 useEffect(()=>{
   const c=new AbortController();
   fail('');
   api('admin/subtitles?status='+status+'&page='+page,c.signal).then(r=>{if(!c.signal.aborted)show(r)})
    .catch(e=>{if(!c.signal.aborted)fail(e.message)});
   return ()=>c.abort()
 },[status,page,revision]);
 useEffect(()=>{
   if(paused||busy||!rows(data?.items).some(i=>['queued','searching','downloading'].includes(i.state)))return;
   const timer=window.setTimeout(()=>{if(!document.hidden)refresh(n=>n+1)},10000);
   return ()=>window.clearTimeout(timer);
 },[data,busy,paused]);
 async function run(id:string,action:string,body:Row={}){
   if(busy)return;
   lock(true);fail('');say('');
   try{
     const result=await api('admin/subtitles/'+encodeURIComponent(id)+'/'+action,undefined,{csrf,body});
     show(undefined);say(result.message);refresh(n=>n+1);
   }catch(e){fail((e as Error).message)}finally{lock(false)}
 }
 return <section className="space-y-3 break-words">
 <h3>Subtitle queue</h3>
 {paused&&<p>Downloads are paused. Queued checks will wait.</p>}
 <fieldset disabled={busy}>
 <div className="actions"><label>Job status<select value={status} onChange={e=>{show(undefined);filter(e.target.value);go(1);say('')}}>
 {['all','review','preview','failed','blocked','missing','queued','searching','downloading','available','skipped','cancelled'].map(s=><option key={s} value={s}>{s}</option>)}
 </select></label><button onClick={()=>refresh(n=>n+1)}>Refresh queue</button></div>
 {error&&<p role="alert">{error}</p>}<p role="status">{busy?'Updating…':notice}</p>
 {data&&<><p>{data.total??0} jobs · Page {data.page||1} of {data.totalPages||1}</p>
 {rows(data.items).map(job=><article key={job.id} className="review-item">
 <h4>{job.title} · {job.language} {job.forced?'· Forced':''}</h4><small>{job.file}</small>
 <p>{job.state} · {job.message}</p>
 {job.upgradeScores&&<div className="my-2 rounded-xl bg-primary/10 px-3 py-2 text-sm">
 <strong>File match · {job.upgradeScores.original}/100 → {job.upgradeScores.verified}/100</strong>
 <p>The alternate matches the video file hash. Both tracks are saved. Check timing and translation during playback.</p>
 </div>}
 {rows(job.history).length>0&&<details>
 <summary>Check history</summary>
 <ol className="my-2 space-y-1">
 {rows(job.history).map((event,i)=><li key={i}>
 <span className="capitalize">{event.state}</span> · <small>{new Date(event.changed*1000).toLocaleString()}</small>
 </li>)}
 </ol>
 </details>}
 <Choices job={job} run={(action,body)=>run(job.id,action,body)}/>
 </article>)}
 {data.totalPages>1&&<div className="actions">
 <button disabled={data.page<=1} onClick={()=>{show(undefined);go(data.page-1)}}>Previous page</button>
 <button disabled={data.page>=data.totalPages} onClick={()=>{show(undefined);go(data.page+1)}}>Next page</button></div>}</>}
 </fieldset></section>
}
