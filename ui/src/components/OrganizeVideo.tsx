import {useEffect,useRef,useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

const key='soh-library-task';
function resume(){
 try{
  const value=JSON.parse(sessionStorage.getItem(key)||'null');
  if(value&&/^[a-f0-9]{32}$/.test(value.taskId)&&Number.isSafeInteger(value.id))return value;
 }catch{/* Storage is optional. */}
 return null;
}
function remember(value:Row|null){
 try{if(value)sessionStorage.setItem(key,JSON.stringify(value));else sessionStorage.removeItem(key)}catch{/* Poll in memory. */}
}
export function OrganizeVideo({csrf}:{csrf:string}){
 const panel=useRef<HTMLDetailsElement>(null);
 const [query,search]=useState(''),[matches,list]=useState<Row>(),[item,pick]=useState<Row>();
 const [target,choose]=useState(''),[confirmation,type]=useState(''),[plan,review]=useState<Row>();
 const [busy,lock]=useState(false),[status,say]=useState(''),[task,track]=useState<Row|null>(resume);
 const [paused,pause]=useState(false);
 function reset(){review(undefined);type('');say('');pause(false)}
 function finish(result:Row,id:number){
  if(result.planId)review({...result,id});
  say(result.message||'Check finished.');
 }
 useEffect(()=>{
  if(!task||paused)return;
  if(panel.current)panel.current.open=true;
  const controller=new AbortController();
  let timer:ReturnType<typeof setTimeout>;
  async function check(id:number,taskId:string){
   try{
    const data=await api('admin/library/operations/'+taskId,controller.signal);
    if(controller.signal.aborted)return;
    if(['running','queued'].includes(data.state)){
     say(data.phase==='execute'?'Applying reviewed changes…':'Checking paths and playback…');
     timer=setTimeout(()=>check(id,taskId),1500);
    }else{
     remember(null);track(null);
     if(data.state==='complete')finish(data.result,id);
     else say(data.result?.message||'Check the library before retrying.');
    }
   }catch{
    if(!controller.signal.aborted){pause(true);say('Status unavailable. The task may still be running. Check again before repeating it.')}
   }
  }
  void check(task.id,task.taskId);
  return ()=>{controller.abort();clearTimeout(timer)};
 },[task,paused]);
 async function run(action:'find'|'preview'|'apply'){
  if(busy||task)return;
  lock(true);say('');
  try{
   if(action==='find'){
    list(undefined);
    list(await api('admin/library/organize?q='+encodeURIComponent(query.trim())));
    return;
   }
   const apply=action==='apply';
   const id=apply?plan?.id:item?.id;
   const body=apply?{planId:plan?.planId,confirmation}:target?{destinationId:Number(target)}:{};
   const data=await api('admin/catalog/'+id+'/organize-'+action,undefined,{csrf,body});
   reset();pick(undefined);choose('');list(undefined);
   if(data.taskId){
    const next={id,taskId:data.taskId};remember(next);track(next);say(data.message);
   }else finish(data,id);
  }catch(e){say(e instanceof Error?e.message:'Could not complete this check.')}
  finally{lock(false)}
 }
 return <details ref={panel} className="min-w-0">
  <summary className="cursor-pointer font-semibold">Rename or move existing videos</summary>
  <p role="status" className="mt-3">{busy?'Checking…':status}</p>
  {paused&&<div className="actions">
   <button onClick={()=>pause(false)}>Check status again</button>
   <button onClick={()=>{remember(null);track(null);reset()}}>Dismiss tracking only</button>
  </div>}
  <fieldset className="min-w-0 mt-3 space-y-3" disabled={busy||!!task}>
   {!plan&&!task&&<>
    <p>Find a saved title. Only verified library files are eligible. A preview leaves filenames unchanged. Stop playback on all editions before applying changes.</p>
    <div className="actions">
     <label>Video title<input value={query} maxLength={150} onChange={e=>{reset();search(e.target.value);list(undefined);pick(undefined)}}/></label>
     <button disabled={!query.trim()} onClick={()=>run('find')}>Find video</button>
    </div>
    {matches&&!matches.items.length&&<p>No matching video titles.</p>}
    {matches?.more&&<p>Narrow your search to see other matches.</p>}
    {matches?.items.map((row:Row)=><div key={row.id}>
     <button aria-pressed={item?.id===row.id} onClick={()=>{pick(row);choose('');reset()}}>{row.title} {row.year} · {row.kind} · {row.provider} {row.providerId}</button>
    </div>)}
    {item&&<>
     <h3>{item.title}</h3>
     <label>File operation<select className="max-w-full" value={target} onChange={e=>{choose(e.target.value);reset()}}>
      <option value="">Rename using saved rules</option>
      {matches?.folders.filter((f:Row)=>f.kind===item.kind).map((f:Row)=><option key={f.id} value={f.id}>Move to {f.name} · {f.path}</option>)}
     </select></label>
     <p>{target?'Keep filenames and move verified files to the selected folder. Future imports still follow your request settings.':'Check the saved naming rules against the current filenames.'}</p>
     <button onClick={()=>run('preview')}>{target?'Preview move':'Preview filenames'}</button>
    </>}
   </>}
   {plan&&<>
    <h3>{plan.title} · {plan.fileCount} files</h3>
    {!plan.fileCount&&<p>No eligible files need changes. Check library matching and folder mappings if files are missing.</p>}
    {plan.files.map((f:Row)=><div key={f.from} className="border-t py-3 [overflow-wrap:anywhere]">
     <p>Current</p><code>{f.from}</code><p>Proposed</p><code>{f.to}</code>
    </div>)}
    {plan.canApply&&<>
     <p>This preview expires after ten minutes. Review every path, including subtitles.</p>
     <label>Type {plan.title} to confirm<input value={confirmation} autoComplete="off" onChange={e=>type(e.target.value)}/></label>
     <button disabled={confirmation!==plan.title} onClick={()=>run('apply')}>Apply reviewed changes</button>
    </>}
    <button onClick={reset}>Close preview</button>
   </>}
  </fieldset>
 </details>
}
