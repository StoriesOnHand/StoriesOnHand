import {useEffect,useState} from 'react';
import {api} from '../api';
import type {IndexerAction} from './IndexerTest';

type Grants=Record<string,boolean>;
type Access={labels:Record<string,string>; saved:Grants; readOnly:boolean};
export function DelegatedAccess({id,name,act,busy,suggestions}:{id:number;name:string;act:IndexerAction;busy:boolean;suggestions?:string[]}){
 const [open,toggle]=useState(false),[data,set]=useState<Access>(),[draft,edit]=useState<Grants>({});
 const [error,fail]=useState(false),[refresh,retry]=useState(0);
 useEffect(()=>{
  if(!open)return;
  const ctrl=new AbortController();
  fail(false);
  api('admin/users/'+id+'/privileges',ctrl.signal).then(r=>{
   if(ctrl.signal.aborted)return;
   if(r.id!==id||!r.capabilities||!r.labels)throw Error();
   set({labels:r.labels,saved:r.capabilities,readOnly:!!r.readOnly});
   edit(r.capabilities);
  }).catch(()=>{if(!ctrl.signal.aborted)fail(true)});
  return ()=>ctrl.abort();
 },[open,id,refresh]);
 function update(key:string,checked:boolean){
  const next={...draft,[key]:checked};
  if(!checked&&key.endsWith('.view')){
   for(const k of Object.keys(next))if(k.split('.')[0]===key.split('.')[0])next[k]=false;
  }
  edit(next);
 }
 const changed=data?Object.keys(data.labels).filter(k=>draft[k]!==data.saved[k]):[];
 async function save(){
  if(!data||data.readOnly||!changed.length||!confirm('Change permissions for '+name+'?\n'+changed.map(k=>(draft[k]?'Allow · ':'Remove · ')+data.labels[k]).join('\n')))return;
  const res=await act('privileges/bulk',{userIds:[id],changes:Object.fromEntries(changed.map(k=>[k,draft[k]]))});
  const saved=res.members?.find((m:{id:number})=>m.id===id)?.capabilities;
  if(saved){set({...data,saved});edit(saved)}
 }
 return <details onToggle={e=>{toggle(e.currentTarget.open);if(!e.currentTarget.open)set(undefined)}}>
  <summary>{suggestions?'Compare Seerr helper permissions':'Help with requests and issues'}</summary>
  {suggestions&&<p>Seerr matches are suggestions. Checkboxes show current local access. Saving changes takes effect separately from the history import.</p>}
  <p>Choose what {name} can do for others. Requester names and admin settings stay private. Turning off viewing removes related permissions.</p>
  {error?<button onClick={()=>retry(refresh+1)}>Retry loading permissions</button>:!data?<p role="status">Loading permissions…</p>:<>
   {suggestions&&<div className="flex flex-wrap gap-3">
    <button type="button" disabled={busy||!suggestions.some(k=>Object.hasOwn(data.labels,k)&&!draft[k])}
     onClick={()=>edit({...draft,...Object.fromEntries(suggestions.filter(k=>Object.hasOwn(data.labels,k)).map(k=>[k,true]))})}>Add matches to draft</button>
    <button type="button" disabled={busy||!changed.length} onClick={()=>edit(data.saved)}>Reset draft</button>
   </div>}
   {['requests','issues'].map(group=><fieldset key={group} disabled={busy}>
    <legend>{group==='requests'?'Request queue':'Reported issues'}</legend>
    {Object.entries(data.labels).filter(([key])=>key.startsWith(group+'.')).map(([key,label])=>
     <label key={key}><input type="checkbox" disabled={key!==group+'.view'&&!draft[group+'.view']} checked={!!draft[key]} onChange={e=>update(key,e.target.checked)}/>{label}{suggestions?.includes(key)&&<small className="text-primary"> · Seerr match</small>}</label>)}
   </fieldset>)}
   {data.readOnly?<p>Demo preview only. Changes reset when you close this panel.</p>:<button className="primary" disabled={busy||!changed.length} onClick={save}>Save permissions</button>}
  </>}
 </details>
}
