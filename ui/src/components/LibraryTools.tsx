import {OrganizeVideo} from './OrganizeVideo';
import {VideoRepair} from './VideoRepair';
import {useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

const root='admin/library/bulk-import/';
const size=20;

function Pages({data,load}:{data:Row;load:(offset:number)=>void}){
 if(data.total<=data.limit)return null;
 return <div className="actions">
  <button disabled={!data.offset} onClick={()=>load(data.offset-data.limit)}>Previous</button>
  <span>{data.offset+1}–{Math.min(data.offset+data.limit,data.total)} of {data.total}</span>
  <button disabled={!data.hasMore} onClick={()=>load(data.offset+data.limit)}>Next</button>
 </div>
}

export function LibraryTools({csrf,busy,lock}:{csrf:string;busy:boolean;lock:(v:boolean)=>void}){
 const [mount,source]=useState('downloads'),[path,folder]=useState('');
 const [report,list]=useState<Row>(),[batch,show]=useState<Row>();
 const [selected,select]=useState<Row>(),[choices,offer]=useState<Row>(),[plan,review]=useState<Row>();
 const [preset,choose]=useState('');
 const [query,search]=useState(''),[confirmation,type]=useState('');
 const [error,fail]=useState(''),[message,say]=useState('');
 function clearChoice(){choose('');select(undefined);offer(undefined);review(undefined);search('');type('')}
 function reset(){clearChoice();show(undefined);say('');fail('')}
 function send(route:string,body:Row){return api(root+route,undefined,{csrf,body})}
 async function run(task:()=>Promise<void>){
  if(busy)return;
  lock(true);fail('');say('');
  try{await task()}catch(e){fail(e instanceof Error?e.message:'Could not finish this operation.')}finally{lock(false)}
 }
 function duplicates(offset:number){
  return run(async()=>list(await api('admin/library/duplicates?limit='+size+'&offset='+offset)))
 }
 function scan(offset:number,existing?:Row){
  clearChoice();
  if(!existing)show(undefined);
  return run(async()=>show(await send('preview',{...(existing?{batchId:existing.batchId}:{mount,path}),offset,limit:size})))
 }
 const itemRoute=batch?.batchId+'/'+selected?.ordinal;
 function commit(route:string,body:Row){
  reset();list(undefined);
  return run(async()=>say((await send(route,body)).message))
 }
 return <div className="space-y-4 min-w-0 [overflow-wrap:anywhere]">
  <OrganizeVideo csrf={csrf}/>
  <hr/>
  <VideoRepair csrf={csrf}/>
  <hr/>
  <h3>Duplicate titles & editions</h3>
  <p>Compare files that share a catalog ID. Different cuts may be intentional. This report is read-only.</p>
  <button onClick={()=>duplicates(0)}>Check for duplicates</button>
  {report&&<>
   <p role="status">{report.total} groups with multiple paths</p>
   {report.groups.map((group:Row)=><details key={[group.provider,group.kind,group.providerId].join('/')}>
    <summary>{group.paths[0].title || group.kind} · {group.pathCount} paths · {group.provider} {group.providerId}</summary>
    {group.paths.map((file:Row)=><p key={file.path}>{file.edition} <code>{file.path}</code></p>)}
   </details>)}
   <Pages data={report} load={duplicates}/>
  </>}
  <hr/>
  <h3>Review a folder for import</h3>
  <p>Match files to Wanted items. Previewing a folder leaves your library unchanged.</p>
  <div className="actions">
   <label>Source<select value={mount} onChange={e=>{reset();source(e.target.value)}}>
    <option value="downloads">Downloads</option><option value="staging">Staging</option>
   </select></label>
   <label>Subfolder<input placeholder="Entire source" value={path} onChange={e=>{reset();folder(e.target.value)}}/></label>
   <button onClick={()=>scan(0)}>Preview folder</button>
  </div>
  {busy&&<p role="status">Working…</p>}
  {message&&<p role="status">{message}</p>}
  {error&&<p role="alert">{error}</p>}
  {batch&&<>
   <p role="status">{batch.matchCount} matched · {batch.ambiguousCount} ambiguous · {batch.unmatchedCount} unmatched</p>
   {batch.items.map((file:Row)=><div key={file.ordinal} className="border-t py-3 space-y-2">
    <code>{file.path}</code>
    <p>{file.state} · {file.title} {file.unit} {file.detail}</p>
    {file.state!=='matched'&&<button onClick={()=>{clearChoice();select(file)}}>Match manually</button>}
    {selected?.ordinal===file.ordinal&&<div className="space-y-2">
     <div className="actions">
      <label>Wanted title or episode<input maxLength={120} value={query} onChange={e=>{search(e.target.value);offer(undefined);review(undefined)}}/></label>
      <button onClick={()=>run(async()=>{review(undefined);offer(await api(root+itemRoute+'/choices?q='+encodeURIComponent(query)))})}>Find matches</button>
      <button onClick={clearChoice}>Cancel match</button>
     </div>
     {choices&&!choices.items.length&&<p>No eligible Wanted items found.</p>}
     {choices?.hasMore&&<p>Showing the first 25. Narrow your search for more.</p>}
     {choices?.items.some((job:Row)=>['movie','tv','anime'].includes(job.kind))&&<>
      <label>Filename for this import<select value={preset} onChange={e=>{choose(e.target.value);review(undefined)}}>
       <option value="">Use library settings</option>
       {['Portable','Plex','Jellyfin / Emby'].map(name=><option key={name}>{name}</option>)}
      </select></label>
      <p>Only the filename changes. Your folders, original file and saved settings stay the same.</p>
     </>}
     {choices?.items.map((job:Row)=><div key={job.jobId}>
      <button onClick={()=>run(async()=>{review(undefined);review(await send(itemRoute+'/match',{jobId:job.jobId,...(preset&&['movie','tv','anime'].includes(job.kind)?{filenamePreset:preset}:{})}))})}>Preview {job.title} {job.unit}</button>
     </div>)}
     {plan&&<>
      <strong>{plan.title} {plan.unit} · {plan.shared?'Shared library':'Isolated library'}</strong>
      {plan.files.map((f:Row)=><p key={f.destination}><code>{f.source}</code> → <code>{f.destination}</code></p>)}
      <button onClick={()=>commit(itemRoute+'/match',{preview:plan.preview})}>Import this match</button>
     </>}
    </div>}
   </div>)}
   <Pages data={batch} load={offset=>scan(offset,batch)}/>
   {batch.matchCount>0&&!selected&&<>
    <p>Import all {batch.matchCount} matched files across every page. Unresolved files are skipped. Originals stay in place.</p>
    <div className="actions">
     <label>Type {batch.confirmText} to confirm<input autoComplete="off" value={confirmation} onChange={e=>type(e.target.value)}/></label>
     <button disabled={confirmation!==batch.confirmText} onClick={()=>commit('execute',{batchId:batch.batchId,confirmation})}>Import matched files</button>
    </div>
   </>}
  </>}
 </div>
}
