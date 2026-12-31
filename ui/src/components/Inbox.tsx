import {useEffect,useState} from 'react';
import {Bell} from 'lucide-react';
import {api} from '../api';
import {validId,type Row} from '../hub';

const labels:Record<string,string>={ready:'Ready',approval:'Approval',request:'Request',problem:'Needs attention',issue:'Issue'};
export function Inbox({csrf,admin}:{csrf:string;admin:boolean}){
 const [open,toggle]=useState(()=>new URLSearchParams(location.search).get('inbox')==='1');
 const [page,go]=useState(1),[revision,retry]=useState(0),[busy,wait]=useState(false);
 const [data,set]=useState<Row>(),[error,fail]=useState('');
 useEffect(()=>{
  if(!open)return;
  const ctl=new AbortController();
  fail('');set(undefined);
  api('notifications?page='+page+(admin?'':'&scope=personal'),ctl.signal)
   .then(r=>{if(!ctl.signal.aborted)set(r)})
   .catch(()=>{if(!ctl.signal.aborted)fail('Could not load notifications.')});
  return ()=>ctl.abort();
 },[open,page,revision,admin]);
 async function read(id:number){
  if(busy||!validId(id))return;
  wait(true);fail('');
  try{
   await api('notifications/read',undefined,{csrf,body:{id}});
   set(current=>current&&current.page===page?{...current,unread:Math.max(0,current.unread-1),
    items:current.items.map((r:Row)=>r.id===id?{...r,isRead:true}:r)}:current);
  }catch{fail('Could not mark this notification as read.')}
  finally{wait(false)}
 }
 return <details open={open} onToggle={e=>toggle(e.currentTarget.open)}>
  <summary className="cursor-pointer py-3 text-sm font-semibold"><Bell aria-hidden className="inline mr-2" size={16}/>Notifications</summary>
  {open&&<div className="pb-3 text-sm space-y-3">
   {error&&<p role="alert">{error} <button className="text-primary" onClick={()=>retry(x=>x+1)}>Refresh</button></p>}
   {!data&&!error&&<p role="status">Loading notifications…</p>}
   <Delivery csrf={csrf} admin={admin}/>
   {data&&<>
    <p role="status" className="text-on-surface-variant">{data.unread} unread · Last 90 days</p>
    {!data.items.length&&<p>No notifications here yet.</p>}
    {data.items.map((r:Row)=><article key={r.id} className="border-t border-outline-variant/40 py-3 space-y-2 break-words">
     <div className="flex flex-wrap gap-2 text-xs text-on-surface-variant">
      {!r.isRead&&<strong className="text-primary">Unread</strong>}
      <span>{labels[r.category]||'Update'}</span><span>{new Date(r.created*1000).toLocaleString()}</span>
     </div>
     <h3 className="font-semibold">{r.title}</h3><p>{r.message}</p>
     <div className="flex flex-wrap items-center gap-x-5 text-primary">
      {validId(r.catalogId)&&<a className="py-3" href={'/discover?title='+r.catalogId}>Open title</a>}
      {!r.isRead&&<button className="py-3" disabled={busy} onClick={()=>read(r.id)}>Mark as read</button>}
     </div>
    </article>)}
    <div className="flex justify-between text-primary">
     {page>1&&<button disabled={busy} onClick={()=>go(page-1)}>Newer</button>}
     {data.hasMore&&<button disabled={busy} onClick={()=>go(page+1)}>Older</button>}
    </div>
   </>}
  </div>}
 </details>
}

function Delivery({csrf,admin}:{csrf:string;admin:boolean}){
 const [data,set]=useState<Row>(),[draft,edit]=useState<Row>(),[code,setCode]=useState('');
 const [busy,wait]=useState(false),[message,say]=useState('');
 const [visible,show]=useState(false);
 useEffect(()=>{
  if(!visible)return;
  const ctrl=new AbortController();
  api('notification-settings',ctrl.signal).then(r=>{if(!ctrl.signal.aborted)set(r)})
   .catch(()=>{if(!ctrl.signal.aborted)say('Could not load delivery settings. Close and reopen to retry.')});
  return ()=>ctrl.abort();
 },[visible]);
 const choose=(c?:Row)=>{
  edit(c?{...c,original:c.fields.find((f:Row)=>f.key==='address')?.value,
   fields:Object.fromEntries(c.fields.map((f:Row)=>[f.key,f.value]))}:undefined);
  setCode('');
 };
 const base='notification-settings/channels';
 async function update(path:string,body:Row,remove=false){
  if(busy||data?.readOnly)return;
  wait(true);say('');
  try{
   const res=await api(path,undefined,{csrf,body,method:remove?'DELETE':'POST'});
   say(res.message||'Saved.');
   choose();
   const refreshed=await api('notification-settings');
   set(refreshed);
   if(!remove)choose(refreshed.channels.find((c:Row)=>c.id===(res.id||draft?.id)));
  }catch(e){say((e as Error).message)}
  finally{wait(false)}
 }
 const fieldStyle="block w-full mt-1 rounded-xl glass-well p-3";
 const actionStyle="rounded-xl px-4 py-3 glass-well text-primary disabled:opacity-50";
 const email=draft?.kind==='email';
 const canEnable=!email||(data?.emailAvailable&&draft?.verified&&draft.original===draft.fields.address);
 return <details onToggle={e=>{show(e.currentTarget.open);if(!e.currentTarget.open){choose();say('');set(undefined)}}}>
  <summary className="cursor-pointer py-3 font-semibold">Personal delivery</summary>
  {message&&<p role="status" className="py-2">{message}</p>}
  {data&&<fieldset disabled={busy} className="space-y-3 min-w-0">
   <p>Choose where to send your own updates. Messages can include titles and request details.</p>
   {data.readOnly&&<p>Demo preview only. No messages will be sent.</p>}
   {data.channels.filter((c:Row)=>admin||c.kind!=='webhook').map((c:Row)=>
    <button key={c.id} className={actionStyle+' block w-full break-all'} onClick={()=>{say('');choose(c)}}>{c.name} · {c.enabled?'On':'Off'}</button>)}
   <label className="block">Add delivery method
    <select className={fieldStyle} value="" onChange={e=>{
     const kind=e.target.value;
     if(kind){say('');setCode('');edit({kind,name:data.kinds[kind].name,fields:{},enabled:false,events:['ready']})}
    }}>
     <option value="">Select a service</option>
     {Object.keys(data.kinds).filter(k=>admin||k!=='webhook').map(k=>
      <option key={k} value={k}>{data.kinds[k].name}</option>)}
    </select>
   </label>
   {draft&&<div className="space-y-3">
    <h4 className="font-semibold">{data.kinds[draft.kind].name}</h4>
    {email&&!data.emailAvailable&&<p>Email needs a mail server configured by an administrator.</p>}
    <label className="block">Name<input className={fieldStyle} maxLength={80} value={draft.name} onChange={e=>edit({...draft,name:e.target.value})}/></label>
    {data.kinds[draft.kind].fields.map((f:Row)=><label key={f.key} className="block">
     {f.label}{f.optional?' (optional)':''}
     {f.key==='serverId'?<select className={fieldStyle} value={draft.fields.serverId||''} onChange={e=>edit({...draft,fields:{...draft.fields,serverId:e.target.value}})}>
       <option value="">Select an approved server</option>
       {data.servers.filter((r:Row)=>r.kind===draft.kind).map((r:Row)=><option key={r.id} value={r.id}>{r.name}</option>)}
      </select>:<input className={fieldStyle} type={f.secret?'password':email?'email':'text'} autoComplete="off" disabled={data.readOnly}
       placeholder={draft.id&&f.secret?'Leave blank to keep':''} value={draft.fields[f.key]||''}
       onChange={e=>edit({...draft,fields:{...draft.fields,[f.key]:e.target.value}})}/>}
    </label>)}
    {email&&data.emailAvailable&&!canEnable&&(draft.id&&draft.fields.address===draft.original?
      <div className="space-y-2">
       <button className={actionStyle} onClick={()=>update(base+'/'+draft.id+'/email-code',{})}>Send verification email</button>
       <label className="block">Six-digit code<input className={fieldStyle} inputMode="numeric" autoComplete="one-time-code" maxLength={6} value={code} onChange={e=>setCode(e.target.value)}/></label>
       <button className={actionStyle} disabled={!/^\d{6}$/.test(code)} onClick={()=>update(base+'/'+draft.id+'/email-verify',{code})}>Verify email</button>
      </div>:<p>Save the address first, then verify it before enabling email.</p>)}
    {data.eventDrafts?.[draft.kind]?.length>0&&<div>
      <button className={actionStyle} type="button" onClick={()=>edit({...draft,events:data.eventDrafts[draft.kind]})}>Use Seerr events in draft</button>
      <p>Review the categories below before saving. Your destination and delivery switch stay as they are.</p>
    </div>}
    <fieldset className="flex flex-wrap gap-x-4"><legend>Notify me about</legend>
     {data.categories.map((key:string)=><label key={key} className="py-2"><input type="checkbox" checked={draft.events.includes(key)}
      onChange={e=>edit({...draft,events:e.target.checked?[...draft.events,key]:draft.events.filter((x:string)=>x!==key)})}/> {labels[key]||key}</label>)}
    </fieldset>
    <label className="block py-2"><input type="checkbox" disabled={!canEnable} checked={!!canEnable&&draft.enabled} onChange={e=>edit({...draft,enabled:e.target.checked})}/> Enable delivery</label>
    <div className="flex flex-wrap gap-2">
     <button className={actionStyle} disabled={data.readOnly||!draft.name.trim()||(canEnable&&draft.enabled&&!draft.events.length)}
      onClick={()=>{const {id,name,kind,fields,events}=draft;void update(base,{id,name,kind,fields,events,enabled:!!canEnable&&draft.enabled})}}>Save delivery</button>
     {draft.id&&<button className={actionStyle} onClick={()=>{if(confirm('Remove '+draft.name+' from personal delivery?'))void update(base+'/'+draft.id,{},true)}}>Remove</button>}
     <button className={actionStyle} onClick={()=>choose()}>Close editor</button>
    </div>
   </div>}
  </fieldset>}
 </details>
}
