import {useState,useEffect} from 'react';
import type {Row} from '../hub';
import {api} from '../api';

import {useIndexerTest,type IndexerAction} from './IndexerTest';
type Props={act:IndexerAction;busy:boolean};
export function ProviderCatalog({act,busy}:Props){
 const [data,load]=useState<Row>(),[q,find]=useState(''),[kind,filter]=useState('all');
 const test=useIndexerTest(act);
 function pick(id:string){test.clear();selectKey(id)}
 const [key,selectKey]=useState(''),[form,edit]=useState<Row>(),[values,change]=useState<Row>({});
 const [version,refresh]=useState(0),[limit,show]=useState(40),[error,say]=useState('');
 useEffect(()=>{
   const ctrl=new AbortController();
   let timer=0;
   async function reload(){
     try{
       const next=await api('admin/provider-catalog',ctrl.signal);
       if(ctrl.signal.aborted)return;
       load(next);
       if(next.loading)timer=window.setTimeout(reload,1800);
     }catch(e){if(!ctrl.signal.aborted)load({failed:true})}
   }
   void reload();
   return ()=>{ctrl.abort();clearTimeout(timer)};
 },[version]);
 useEffect(()=>{
   edit(undefined);change({});say('');
   if(!key)return;
   const ctrl=new AbortController();
   api('admin/provider-catalog/'+key,ctrl.signal).then(r=>{if(!ctrl.signal.aborted)edit(r)}).catch(()=>{if(!ctrl.signal.aborted)say('Could not open provider settings.')});
   return ()=>ctrl.abort();
 },[key]);
 if(data?.failed)return <article>Catalog unavailable. <button onClick={async()=>{await act('provider-retry',{});refresh(n=>n+1)}}>Retry</button></article>;
 if(!data?.providers||data.loading)return <article role="status">Starting the built-in indexer catalog…</article>;
 const results:Row[]=data.providers.filter((x:Row)=>(kind==='all'||x.protocol===kind)&&[x.name,x.language,x.privacy].join(' ').toLowerCase().includes(q.toLowerCase()));
 async function send(action:string){
   if(action==='remove'&&!confirm('Remove this indexer from Stories on Hand?'))return;
   const path='provider-catalog/'+key+'/'+action;
   const body={name:form?.name,priority:Number(form?.priority),enabled:form?.enabled,values};
   if(action==='test')return test.run(path,body);
   test.clear();
   const r=await act(path,body);
   if(r.ok){pick('');refresh(n=>n+1)}
 }
 function field(f:Row){
   const value=values[f.name]??f.value??'';
   const set=(v:unknown)=>change({...values,[f.name]:v});
   if(f.kind==='info')return null;
   return <label key={f.name}>{f.label}
    {f.kind==='checkbox'?<input type="checkbox" checked={!!value} onChange={e=>set(e.target.checked)}/>:
     f.options.length>0?<select multiple={Array.isArray(value)} value={value} onChange={e=>{
        const parse=(v:string)=>f.options.find((opt:Row)=>String(opt.value)===v)?.value??v;
        set(Array.isArray(value)?Array.from(e.target.selectedOptions,o=>parse(o.value)):parse(e.target.value));
     }}><option value="">Select</option>{f.options.map((o:Row)=><option key={o.value} value={o.value}>{o.label}</option>)}</select>:
     <input type={f.kind==='password'?'password':f.kind==='number'?'number':'text'} autoComplete="off" placeholder={key.startsWith('saved-')?'Leave blank to keep':''} value={Array.isArray(value)?value.join(','):value} onChange={e=>set(Array.isArray(value)?e.target.value.split(','):f.kind==='number'&&e.target.value!==''?Number(e.target.value):e.target.value)}/>}
    {f.challenge&&<small>Complete the security check on the provider site before testing here.</small>}
   </label>
 }
 return <article><small>Built-in catalog · {data.providers.length} providers</small>
 <h2>Find an indexer</h2>
 <div className="actions">{data.configured.map((r:Row)=><button key={r.id} disabled={busy} onClick={()=>pick('saved-'+r.id)}>{r.name} · {r.enabled?'On':'Off'}</button>)}</div>
 {key?<><button disabled={busy} onClick={()=>pick('')}>← All providers</button>{form?<fieldset disabled={busy} onChangeCapture={test.clear}>
 <fieldset disabled={!!form.readOnly}><label>Name<input value={form.name} onChange={e=>edit({...form,name:e.target.value})}/></label>
 <label><input type="checkbox" checked={form.enabled} onChange={e=>edit({...form,enabled:e.target.checked})}/> Enabled</label>
 <label>Priority (1–50)<input type="number" min="1" max="50" value={form.priority} onChange={e=>edit({...form,priority:e.target.value})}/></label>
 <small>{key.startsWith('saved-')?'Blank fields keep your saved entries. ':''}Use this provider’s own sign-in details if requested. Test checks access without saving.</small>
 {form.fields.filter((f:Row)=>!f.advanced).map(field)}
 <details><summary>Advanced options</summary>{form.fields.filter((f:Row)=>f.advanced).map(field)}</details>
 </fieldset>
 <div className="actions"><button onClick={()=>send('test')}>{test.pending?'Testing…':'Test'}</button>{!form.readOnly&&<button className="primary" onClick={()=>send('save')}>Save indexer</button>}{key.startsWith('saved-')&&<button onClick={()=>send('remove')}>Remove</button>}</div>
 {test.feedback}
 </fieldset>:<p>{error||'Loading fields…'}</p>}</>:<>
 <div className="actions"><input className="grow" aria-label="Search indexers" placeholder="Search providers, languages or access" value={q} onChange={e=>{find(e.target.value);show(40)}}/>
 {['all','torrent','usenet'].map(k=><button key={k} aria-pressed={kind===k} onClick={()=>filter(k)}>{k}</button>)}</div>
 <p>{results.length} matches</p><div className="profile-grid">{results.slice(0,limit).map(i=><button key={i.key} onClick={()=>pick(i.key)}><strong>{i.name}</strong><small>{i.protocol} · {i.privacy}</small></button>)}</div>
 {results.length>limit&&<button onClick={()=>show(n=>n+60)}>Show more</button>}
 </>}</article>
}
