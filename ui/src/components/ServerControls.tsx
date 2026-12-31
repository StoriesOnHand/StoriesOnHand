import {NamingEditor,HistoryImport} from './ImportSettings';
import {TrackMode} from './LocalSubtitles';
import {SubtitleQueue,FolderLanguages} from './SubtitleQueue';
import {useEffect,useState} from 'react';
import {api} from '../api';
import type {Row} from '../hub';

import {LibraryTools} from './LibraryTools';

const panels=[
 ['server','Release rules','settings'],
 ['library-tools','Library tools','settings'],
 ['naming','File naming','naming'],
 ['seerr','Seerr history','migration/seerr'],
 ['subtitles','Subtitles','subtitles/settings'],
 ['instance','Instance','instance'],
 ['notifications-admin','Notifications','notification-settings'],
 ['lists','Import lists','lists'],
 ['backups','Backup schedule','backups'],
 ['blocklist','Blocklist','blocklist'],
 ['diagnostics','Diagnostics','diagnostics']
] as const;
type Save=(endpoint:string,body:Row,remove?:boolean)=>Promise<void>;
export function ServerControls({csrf,reload,panel}:{csrf:string;reload:()=>void;panel:string}){
 const [value,set]=useState<Row>(),[revision,bump]=useState(0),[busy,lock]=useState(false),[error,fail]=useState(''),[notice,say]=useState('');
 const endpoint=panels.find(x=>x[0]===panel)![2];
 useEffect(()=>{
   const controller=new AbortController();
   set(undefined);fail('');
   api('admin/'+endpoint,controller.signal).then(v=>{if(!controller.signal.aborted)set(v)})
    .catch(e=>{if(!controller.signal.aborted)fail(e.message)});
   return ()=>controller.abort()
 },[endpoint,revision,panel]);
 const save:Save=async(path,body,remove=false)=>{
   if(busy)return;
   lock(true);fail('');say('');
   try{
     const result=await api('admin/'+path,undefined,{csrf,body,method:remove?'DELETE':'POST'});
     set(undefined);say(result.message||'Changes saved.');bump(n=>n+1);reload()
   }catch(e){fail((e as Error).message)}finally{lock(false)}
 };
 return <article>
 <h2>{panels.find(x=>x[0]===panel)?.[1]}</h2>
 {error&&<p role="alert">{error} <button onClick={()=>bump(n=>n+1)}>Reload</button></p>}
 {notice&&<p role="status">{notice}</p>}
 {!value&&!error&&<p>Loading settings…</p>}
 {value&&<fieldset disabled={busy||((!!value.fictional||!!value.readOnly)&&!(panel==='library-tools'&&value.fictional)&&!(panel==='seerr'&&value.readOnly&&value.examplePreview))} key={panel+revision}>
 {panel==='library-tools'?<LibraryTools csrf={csrf} busy={busy} lock={lock}/>:panel==='naming'?<NamingEditor data={value} csrf={csrf} save={save}/>:
 panel==='seerr'?<HistoryImport data={value} csrf={csrf}/>:<Controls panel={panel} data={value} save={save}/>}
 </fieldset>}
 {panel==='subtitles'&&value?.fictional&&<SubtitleQueue csrf={csrf} paused={false}/>}
 {panel==='subtitles'&&value&&!value.fictional&&!value.readOnly&&<>
 <FolderLanguages settings={value} csrf={csrf}/>
 <SubtitleQueue csrf={csrf} paused={value.acquisitionPaused}/>
 </>}
 </article>
}
function Controls({panel,data,save}:{panel:string;data:Row;save:Save}){
 const [v,set]=useState<Row>(()=>structuredClone(data.settings||data));
 const edit=(key:string,value:unknown)=>set(prev=>({...prev,[key]:value}));
 const field=(name:string,key:string,min?:number,max?:number)=><label key={key}>{name}
 <input required type={min==null?'text':'number'} min={min} max={max} value={v[key]??''} onChange={e=>edit(key,min==null||!e.target.value?e.target.value:Number(e.target.value))}/></label>;
 const toggle=(name:string,key:string)=><label><input type="checkbox" checked={!!v[key]} onChange={e=>edit(key,e.target.checked)}/> {name}</label>;
 const submit=(name:string,path:string,body:Row)=><button className="primary" onClick={()=>save(path,body)}>{name}</button>;
 if(panel==='server'){
   const source=data.searchConnector||{};
   const rule=v.movieWindow||{};
   return <>
   <p>Active configuration · {data.sharedLibrary?'Shared library':'Isolated imports'} · Setup {data.setupRequired?'incomplete':'complete'}</p>
   <small>Saved library and setup choices take precedence over the original settings file.</small>
   <h3>Movie home releases</h3>
   <p>Search only after a confirmed digital or physical release. Use two-letter country codes. An optional second country applies only when the first has no home date. A future local date always wins.</p>
   <div className="actions">{['country','fallbackCountry'].map((k,i)=><label key={k}>{i?'Fallback country (optional)':'Release country'}
    <input maxLength={2} placeholder={i?'None':'US'} value={rule[k]||''} onChange={e=>edit('movieWindow',{...rule,[k]:e.target.value.toUpperCase()})}/></label>)}
   <button className="primary" disabled={!/^[A-Z]{2}$/.test(rule.country||'')||!!rule.fallbackCountry&&(!/^[A-Z]{2}$/.test(rule.fallbackCountry)||rule.fallbackCountry===rule.country)} onClick={()=>save('movie-window',{window:'home',country:rule.country,...(rule.fallbackCountry?{fallbackCountry:rule.fallbackCountry}:{})})}>Save release countries</button></div>
   <p>Setup and library changes are stored in the database. The startup file stays unchanged. <a className="text-primary underline" download href="/api/admin/effective-settings">Download current setup and import mode</a></p>
   <h3>New-release monitoring</h3>
   <p>Monitoring {data.releaseFeedEnabled?(source.feedSupported?"enabled":"unavailable"):"off"} · {source.feedSupported?(source.builtin?'Built-in catalog':source.legacy?'Saved Prowlarr connector':'Direct feeds'):(source.direct?'Direct indexers support scheduled searches only. Enable a catalog indexer to monitor new releases.':'Enable a catalog indexer to monitor new releases.')}</p>
   {data.futureOnly&&<p>The video upgrade paused automatic downloads and new-release monitoring for review. Older saved requests stay on hold. Use Start request on each title. Check Download processing below to resume future requests.</p>}
   {data.releaseFeedEnabled&&data.releaseFeedStatus?.checkedAt&&<div className="space-y-1">
    <p>Last feed check · {new Date(data.releaseFeedStatus.checkedAt).toLocaleString()}</p>
    <p>{data.releaseFeedStatus.respondingSources} of {data.releaseFeedStatus.sources} responding · {data.releaseFeedStatus.message}</p>
    {!!data.releaseFeedStatus.checks?.length&&<ul className="divide-y divide-white/10">
     {data.releaseFeedStatus.checks.map((check:{label:string,state:string,checked:number|null},i:number)=>
      <li key={i} className="flex flex-wrap justify-between gap-2 py-2">
       <span className="min-w-0 break-all">{check.label}</span>
       <span className={check.state==='failed'?'text-amber-300':''}>
        {check.state==='failed'?'Failed':check.state==='responding'?'Responding':'Pending'}
        {check.checked?' · '+new Date(check.checked*1000).toLocaleString():''}
       </span>
      </li>)}
    </ul>}
    {!data.releaseFeedStatus.checks?.length&&!!data.releaseFeedStatus.affectedIndexers?.length&&<p>Check direct indexers · {data.releaseFeedStatus.affectedIndexers.join(', ')}</p>}
   </div>}
   {data.releaseFeedEnabled&&!data.downloadsEnabled&&<p>Monitoring is configured. Downloads are paused.</p>}
   <button disabled={!data.releaseFeedEnabled&&!source.feedSupported} onClick={()=>save('release-feed',{enabled:!data.releaseFeedEnabled})}>{data.releaseFeedEnabled?'Pause monitoring':'Enable monitoring'}</button>
   <h3>Download order and minimum release age</h3>
   <div className="actions"><label>Preferred route<select value={v.downloadPreference} onChange={e=>edit('downloadPreference',e.target.value)}><option value="usenet-first">Usenet first</option><option value="torrent-first">Torrents first</option></select></label>
   {submit('Save order','download-preference',{preference:v.downloadPreference})}</div>
   <div className="actions">{['usenet','torrent'].map(k=><label key={k}>{k==='usenet'?'Usenet':'Torrent'} age in minutes<input type="number" min="0" max="10080" value={v.releaseDelays?.[k]??0} onChange={e=>edit('releaseDelays',{...v.releaseDelays,[k]:e.target.value===''?'':+e.target.value})}/></label>)}
   {submit('Save waiting periods','release-delays',v.releaseDelays)}</div>
   <p>These delays apply before downloading. Seeding and import settings apply after completion.</p>
   </>
 }
 if(panel==='instance'){
   const proxy={...v.outboundProxy};delete proxy.passwordConfigured;
   return <><div className="actions">{field('Instance name','name')}{field('Welcome message','welcome')}{field('Metadata language','metadataLanguage')}{field('Metadata region','metadataRegion')}{field('Cache seconds','cacheSeconds',60,86400)}{field('Connect timeout','connectTimeout',1,5)}{field('Read timeout','readTimeout',3,20)}</div>
   {submit('Save instance','instance',{...v,outboundProxy:proxy})}</>
 }
 if(panel==='backups')return <><div className="actions">{toggle('Schedule backups','enabled')}{field('Hours between backups','intervalHours',1,720)}{field('Backups to retain','keep',1,60)}</div><p>Older backups beyond the retention limit can be removed during scheduled backups.</p>{submit('Save schedule','backups/settings',v)}</>;
 if(panel==='subtitles')return <><div className="actions">{toggle('Find subtitles','enabled')}<TrackMode value={v} update={set}/>{toggle('Skip matching audio','skipMatchingAudio')}
 <label>Hearing impaired<select value={v.hearing} onChange={e=>edit('hearing',e.target.value)}>{['any','prefer','exclude'].map(k=><option key={k}>{k}</option>)}</select></label></div>
 <label>Languages · select up to five<select multiple size={6} value={v.languages} onChange={e=>edit('languages',Array.from(e.target.selectedOptions,o=>o.value))}>{Object.entries(v.languagesAvailable||{}).map(([k,n])=><option key={k} value={k}>{String(n)} ({k})</option>)}</select></label>
 <div className="actions">{field('Verified upgrade window in days (0 disables)','upgradeDays',0,30)}</div>
 {(v.forced||v.bothTracks)&&v.providers&&!v.providers.some((p:Row)=>p.id==='opensubtitles'&&p.configured)&&
  <p role="status">Forced tracks can be detected locally. Connect OpenSubtitles to search for missing forced tracks.</p>}
 {v.providers?.map((p:Row)=><p key={p.id}>{p.name} · {p.configured?'Configured':'Needs credentials'} · {p.scope}</p>)}
 {submit('Save subtitle policy','subtitles/settings',{languages:v.languages,enabled:v.enabled,forced:v.forced,bothTracks:!!v.bothTracks,hearing:v.hearing,skipMatchingAudio:!!v.skipMatchingAudio,upgradeDays:v.upgradeDays||0})}</>;
 if(panel==='blocklist')return <>{!v.items.length&&<p>No blocked video titles.</p>}{v.items.filter((r:Row)=>['movie','tv','anime'].includes(r.kind)).map((r:Row)=><div className="actions" key={r.id}>{r.title}<button onClick={()=>save('catalog/'+r.id+'/block',{enabled:false})}>Unblock</button></div>)}</>;
 if(panel==='lists')return <>
 <p>Synced lists can create requests automatically. Existing requests remain if a list is removed.</p>
 {v.items.filter((r:Row)=>r.source!=='hardcover').map((r:Row)=><div className="actions" key={r.id}>{r.name} · {r.source}
 <button onClick={()=>save('lists/'+r.id+'/sync',{})}>Sync</button>
 <button onClick={()=>{if(confirm('Remove this list? Existing requests will stay.'))save('lists/'+r.id,{},true)}}>Remove</button></div>)}
 <div className="actions"><label>Source<select value={v.source||'tmdb'} onChange={e=>edit('source',e.target.value)}><option value="tmdb">TMDB</option><option value="imdb">IMDb</option><option value="trakt">Trakt</option></select></label>
 {field('List name','name')}{field('List ID or Trakt user/list','identifier')}
 {submit('Add list','lists',{source:v.source||'tmdb',name:v.name,identifier:v.identifier,kind:'both'})}</div>
 <div className="actions"><label>Trakt client ID<input type="password" onChange={e=>edit('clientId',e.target.value)}/></label>{submit('Save Trakt ID','lists/settings',{traktClientId:v.clientId})}</div></>;
 if(panel==='notifications-admin')return <Channels data={v} save={save}/>;
 return <><h3>Redacted diagnostics</h3><textarea aria-label="Diagnostics" rows={12} readOnly className="w-full text-xs font-mono" value={JSON.stringify(data,null,2)} onFocus={e=>e.currentTarget.select()}/></>
}
function Channels({data,save}:{data:Row;save:Save}){
 const [c,set]=useState<Row>();
 return <>
 <div className="actions">{data.channels.map((r:Row)=><button key={r.id} onClick={()=>set({...r,fields:Object.fromEntries(r.fields.map((f:Row)=>[f.key,f.value]))})}>{r.name} · {r.enabled?'On':'Off'}</button>)}</div>
 <div className="actions">{Object.keys(data.kinds).map(k=><button key={k} onClick={()=>set({kind:k,name:data.kinds[k].name,fields:{},events:[],enabled:false})}>Add {data.kinds[k].name}</button>)}</div>
 {c&&<><div className="actions"><label>Channel name<input value={c.name} onChange={e=>set({...c,name:e.target.value})}/></label>
 {data.kinds[c.kind].fields.map((f:Row)=><label key={f.key}>{f.label}<input type={f.secret?'password':'text'} autoComplete="off" placeholder={c.id&&f.secret?'Leave blank to keep':''} value={c.fields[f.key]||''} onChange={e=>set({...c,fields:{...c.fields,[f.key]:e.target.value}})}/></label>)}</div>
 <div className="actions">{data.categories.map((k:string)=><label key={k}><input type="checkbox" checked={c.events.includes(k)} onChange={e=>set({...c,events:e.target.checked?[...c.events,k]:c.events.filter((x:string)=>x!==k)})}/>{k}</label>)}</div>
 <label><input type="checkbox" checked={c.enabled} onChange={e=>set({...c,enabled:e.target.checked})}/> Enabled</label>
 <button onClick={()=>save('notification-settings/channels',{id:c.id,name:c.name,kind:c.kind,fields:c.fields,events:c.events,enabled:c.enabled})}>Save channel</button>
 {c.id&&<button onClick={()=>{if(confirm('Remove this channel?'))save('notification-settings/channels/'+c.id,{},true)}}>Remove channel</button>}</>}
 </>
}
