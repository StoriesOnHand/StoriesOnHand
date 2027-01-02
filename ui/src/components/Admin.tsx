import {useState,useEffect} from 'react';
import {DelegatedAccess} from './DelegatedAccess';
import {MigrationReview} from './MigrationReview';
import {systemTasks,allSystemTasks,indexerTasks,taskUrl} from '../settingsTasks';
import {JobHistory} from './JobHistory';
import {ServerControls} from './ServerControls';
import {Recycle} from './Setup';
import {ShieldCheck, UserRound, ChevronRight, PlugZap, SlidersHorizontal, Crown, Clapperboard, Tv, Sparkles} from 'lucide-react';
import {api} from '../api';
import type {Row} from '../hub';
import './Admin.css';
import {useIndexerTest,type IndexerAction} from './IndexerTest';
import {ProviderCatalog} from './ProviderCatalog';

const labels:Record<string,string>={movie:'Movies',tv:'TV shows',anime:'Anime',url:'Server URL',username:'Username',save_path:'Save path',model:'Model',remote_download_root:'Remote download folder',local_download_root:'Local download folder'};
const video=['movie','tv','anime'];
type Action = IndexerAction;
type Props={data:Row;act:Action;busy:boolean;reload:()=>void;user:Row};
export function Admin({tab,csrf,user}:{tab:string;csrf:string;user:Row}){
 const [data,set]=useState<Row>(),[version,update]=useState(0),[msg,say]=useState(''),[busy,wait]=useState(false),[failed,fail]=useState(false);
 function reload(){update(x=>x+1)}
 useEffect(()=>{
   const ctrl=new AbortController();
   const read=(p:string)=>api('admin/'+p,ctrl.signal);
   const job=tab==='household'?Promise.all([read('users'),read('request-policy')]).then(([s,rules])=>({...s,rules})):tab==='system'?Promise.all([read('video-system'),read('problems'),read('backups')]).then(([s,problems,backups])=>({...s,problems,backups})):tab==='indexers'?read('video-indexers'):tab==='libraries'?read('profiles'):tab==='quality'?Promise.all([read('profiles'),read('guides')]).then(([p,g])=>({...p,guides:g})):read(tab==='connections'?'connections/configuration':'users');
   job.then(x=>{if(!ctrl.signal.aborted)set(x)}).catch(e=>{if(!ctrl.signal.aborted){fail(true);say(e.message)}});
   return ()=>ctrl.abort();
 },[tab,version]);
 async function act(path:string,body:Row,inline?:AbortSignal){
   wait(true);say('');fail(false);
   try{const res=await api('admin/'+path,inline,{csrf,body});if(!inline)say(res.message||'Saved');return res}
   catch(e){if(inline)throw e;fail(true);say((e as Error).message);return {}}
   finally{wait(false)}
 }
 const props={data:data||{},act,busy,reload,user};
 return <section className="studio">
 {msg&&<div role="status" className={failed?'notice bad':'notice'}>{msg}<button onClick={()=>say('')} aria-label="Dismiss">×</button></div>}
 {!data? failed?<button onClick={reload}>Retry</button>:<p>Loading {tab}…</p>:tab==='system'?<System {...props} csrf={csrf}/>:tab==='indexers'?<Indexers {...props}/>:tab==='libraries'?<><Libraries {...props}/><Recycle act={act} busy={busy}/></>:tab==='quality'?<Quality key={data.guides.revision} {...props}/>:tab==='connections'?<Connections {...props}/>:<Household {...props}/>}
 </section>
}
function Connections({data,act,busy,reload}:Props){
 const [selected,pick]=useState(''),[query,filter]=useState('');
 const [scope,group]=useState('All');
 const items:Row[]=data.items, current=items.find(i=>i.id===selected)??items[0];
 const [secret,change]=useState(''),[fields,edit]=useState<Row>({});
 function select(i:Row){pick(i.id);change('');edit({})}
 async function send(save:boolean){
   const r=await act('connections/'+current.id+(save?'':'/test'),{...current.fields,...fields,...(secret?{credential:secret}:{})});
   if(r.ok&&save){change('');edit({});reload()}
 }
 return <div className="split"><aside><h2>Connections</h2><p>{items.filter(i=>i.configured).length} of {items.length} configured</p>
 <input aria-label="Filter services" placeholder="Find a service" value={query} onChange={e=>filter(e.target.value)}/>
 <div className="actions">{['All','Saved','Set up'].map(s=><button key={s} aria-pressed={scope===s} onClick={()=>group(s)}>{s}</button>)}</div>
 <div className="picker">{items.filter(x=>x.name.toLowerCase().includes(query.toLowerCase())&&(scope==='All'||(scope==='Saved')===!!x.configured)).sort((a,b)=>Number(b.configured)-Number(a.configured)||a.group?.localeCompare(b.group)).map(i=><button key={i.id} aria-pressed={i===current} onClick={()=>select(i)}><PlugZap size={17}/>{i.name}<small>{i.configured?'Saved':'Set up'}</small></button>)}</div></aside>
 <article><small>{current.group} · {current.configured?'Configured':'Setup'}</small><h2>{current.name}</h2>
 <p>{current.group==='Service status'?'Check service availability from this server. Playback analytics, invitations and live TV stay in the original service.':current.id==='tmdb'?'Optional. Browse and search without a key. Add TMDB for more detailed filters, credits and episode data.':current.group==='Subtitles'?'Optional. Local files and embedded text tracks work without keys. This service may require an account.':current.group==='Downloads'?'Map the folder your client sees to the same folder inside Stories on Hand.':'Test the service before saving. Your current settings stay active until verification succeeds.'}</p>
 {current.id==='opensubtitles'&&<p>Use a personal API key from <a href="https://www.opensubtitles.com/en/consumers" target="_blank" rel="noopener noreferrer" className="underline">OpenSubtitles API Consumers</a>. Select New Consumer if you need a key. Test the connection, then choose Verify &amp; save.</p>}
 <form key={current.id} onSubmit={e=>{e.preventDefault();void send(true)}} autoComplete="off">
 <fieldset disabled={busy}>
 {Object.keys(current.fields).sort((a,b)=>Number(b==='url')-Number(a==='url')).map(k=><label key={k}>{labels[k]||k}<input value={fields[k]??current.fields[k]??''} readOnly={k==='url'&&['tmdb','opensubtitles','subdl'].includes(current.id)} onChange={e=>edit({...fields,[k]:e.target.value})}/></label>)}
 {current.credentialField&&<label>{current.credentialField==='password'?'Password':'API key or token'}<input type="password" autoComplete="new-password" value={secret} onChange={e=>change(e.target.value)} placeholder={current.credentialConfigured?'Saved · leave blank to keep':current.id==='tmdb'||current.group==='Subtitles'?'Optional service credential':'Enter credential'}/></label>}
 {current.id==='sabnzbd'&&<p>Saving creates the gather category if missing.</p>}
 <div className="actions"><button type="button" onClick={()=>send(false)}>Test connection</button><button className="primary">{busy?'Checking…':'Verify & save'}</button></div>
 </fieldset></form></article></div>
}
function Household({data,user,act,busy,reload}:Props){
 const [id,select]=useState(0);
 const items:Row[]=data.items;
 const current=items.find(x=>x.id===id);
 return <div className="roster"><article><h2>Household members</h2><p>{items.length} {items.length===1?'member':'members'} · {(()=>{const n=items.reduce((n,i)=>n+i.accounts.length,0);return n+' linked sign-in'+(n===1?'':'s')})()}</p>
 <div className="members">{items.map(i=>{
 const Icon=i.id===1?Crown:i.is_admin?ShieldCheck:UserRound;
 return <button key={i.id} aria-expanded={i===current} onClick={()=>select(id===i.id?0:i.id)}><span className={'avatar color'+(i.id%4)}>{(i.display_name||i.username).slice(0,1).toUpperCase()}</span>
 <span><strong><Icon size={14}/>{i.display_name||i.username}</strong><small>{i.disabled?'Disabled':i.id===1?'Owner':i.is_admin?'Administrator':i.can_request?'Member':'Viewer'}</small>
 <span className="providers">{i.accounts.map((a:Row,j:number)=><span key={j}>{['plex','jellyfin','emby'].includes(a.provider)&&<img src={'/assets/providers/'+a.provider+'.svg'} alt={a.provider}/>}</span>)}</span></span><ChevronRight size={16}/></button>})}</div>
 {current&&<Member key={current.id} {...{current,user,act,busy,reload}}/>}</article><Rules {...{data,user,act,busy,reload}}/></div>
}
function JellyfinReview({id}:{id:number}){
 const [result,setResult]=useState<Row>();
 const [status,setStatus]=useState('');
 const label=(value:unknown)=>value===true?'On':value===false?'Off':'Unknown';
 async function review(){
  setResult(undefined);setStatus('Checking...');
  try{
   const report=await api('admin/users/'+id+'/jellyfin-access');
   setResult(report);setStatus('');
  }catch{setStatus('Could not verify access. Check the linked account and Jellyfin connection.')}
 }
 return <>
  <button type="button" disabled={status==='Checking...'} onClick={review}>Check Jellyfin access</button>
  <div role="status">{status}
  {result&&<>
   <p>{result.readOnly?'Demo account. ':''}Libraries: {({all:'All libraries',selected:'Selected libraries',none:'None'} as Record<string,string>)[result.libraryAccess]||'Unknown'}</p>
   <p>Media playback: {label(result.mediaPlayback)} · Downloads: {label(result.downloads)} · Live TV: {label(result.liveTV)}</p>
   {result.libraryAccess==='all'&&result.mediaPlayback===true&&<p className="font-semibold">Playback is enabled with all libraries selected, including future libraries.</p>}
   <p>Playback remains unverified. In Jellyfin Dashboard → Users → Library access, give this member only libraries containing approved titles. Review downloads and Live TV separately.</p>
  </>}</div>
 </>;
}

function Member({current:c,user,act,busy,reload}:Omit<Props,'data'>&{current:Row}){
 const [access,set]=useState({isAdmin:!!c.is_admin,canRequest:!!c.can_request,disabled:!!c.disabled});
 const [policy,edit]=useState<Row>(c.contentPolicy);
 const protectedUser=c.id===1||user.id===c.id;
 useEffect(()=>{document.getElementById('member-edit')?.scrollIntoView({block:'nearest'})},[]);
 return <article id="member-edit"><h2>{c.display_name||c.username}</h2>
 <fieldset disabled={busy||protectedUser}><legend>Access</legend>
 {access.disabled&&<p>Disabled profiles stay separate during account linking. Re-enabling sign-in lets previously approved links apply on the next sync.</p>}
 {(['isAdmin','canRequest','disabled'] as const).map((k,i)=><label key={k}><input type="checkbox" checked={access[k]} onChange={e=>set({...access,[k]:e.target.checked})}/>{['Administrator','Can request titles','Disable sign-in'][i]}</label>)}
 {protectedUser?<p>Owner and current administrator access is protected.</p>:<button className="primary" onClick={async()=>{if((access.isAdmin&&!c.is_admin||access.disabled&&!c.disabled)&&!confirm('Apply this access change to '+c.display_name+'?'))return;if((await act('users/'+c.id+'/access',access)).ok)reload()}}>Save access</button>}</fieldset>
 {!protectedUser&&!c.disabled&&!c.is_admin&&!access.isAdmin&&!access.disabled&&<DelegatedAccess id={c.id} name={c.display_name||c.username} act={act} busy={busy}/>}
 <fieldset disabled={busy}><legend>Viewing limits</legend>
 {c.accounts.some((a:Row)=>a.provider==='jellyfin')&&<div role="alert" className="notice bad">
 <strong>Jellyfin playback needs separate protection</strong>
 <p>In a Jellyfin 12.4.0 test, hidden videos could still play. Keep restricted viewers away from mixed libraries until access is verified.</p>
 {!protectedUser&&!c.disabled&&!c.is_admin&&<JellyfinReview key={c.id} id={c.id}/>}
 </div>}
 <p>These limits filter Stories on Hand. Check playback separately with the member’s account on each media server, including an unrated title.</p>
 <label>Age limit<input type="number" min="0" max="100" placeholder="No age limit" value={policy.age??''} onChange={e=>edit({...policy,age:e.target.value===''?null:Number(e.target.value)})}/></label>
 {video.map(k=><label key={k}><input type="checkbox" checked={policy.allowedKinds.includes(k)} onChange={e=>edit({...policy,allowedKinds:e.target.checked?[...policy.allowedKinds,k]:policy.allowedKinds.filter((v:string)=>v!==k)})}/>{labels[k]}</label>)}
 {['movieRating','tvRating'].map((k,i)=><label key={k}>{i?'TV rating':'Movie rating'}<select value={policy[k]??''} onChange={e=>edit({...policy,[k]:e.target.value||null})}><option value="">Use age limit</option>{(i?['TV-Y','TV-G','TV-Y7','TV-Y7-FV','TV-PG','TV-14','TV-MA']:['G','PG','PG-13','R','NC-17']).map(r=><option key={r}>{r}</option>)}</select></label>)}
 <button className="primary" onClick={async()=>{const {age,allowedKinds,movieRating,tvRating}=policy;const r=await act('users/'+c.id+'/content-policy',{age,allowedKinds,movieRating,tvRating});if(r.ok){reload();edit({...policy,...r.contentPolicy})}}}>Save limits</button>
 </fieldset></article>
}
function Policy({profile,act,reload,busy}:{profile:Row;act:Action;reload:()=>void;busy:boolean}){
 const d=profile.definition??{};
 const [rules,change]=useState<Row>({sizes:[],upgrades:false,seasonPacks:false,corrections:'ignore',...d.videoPolicy});
 const options:string[]=(d.profile?.items??[]).flatMap((tier:Row)=>tier.items??[tier.name]).filter((x:unknown)=>typeof x==='string');
 const available=options.filter(q=>!rules.sizes.some((s:Row)=>s.quality===q));
 const update=(i:number,key:string,value:string|number)=>change({...rules,sizes:rules.sizes.map((s:Row,j:number)=>i===j?{...s,[key]:value}:s)});
 return <article><small>Selected profile</small><h2>{profile.name}</h2>
 <fieldset disabled={busy}>
 <div className="actions">
 <label><input type="checkbox" disabled={!d.acquisitionReady||!d.profile?.upgradeAllowed} checked={rules.upgrades} onChange={e=>change({...rules,upgrades:e.target.checked})}/> Monitor upgrades</label>
 {profile.mediaTypes.some((m:string)=>m!=='movie')&&<label><input type="checkbox" checked={rules.seasonPacks} onChange={e=>change({...rules,seasonPacks:e.target.checked})}/> Search season packs</label>}
 <label>Corrected releases<select value={rules.corrections} onChange={e=>change({...rules,corrections:e.target.value})}>{['ignore','prefer','upgrade'].map(v=><option key={v} value={v}>{v}</option>)}</select></label>
 </div>
 {rules.seasonPacks&&<small>Separate ranges like S01E01-E08 + S02E01-E06 must match every requested episode. Files are checked again before import. Numbered anime files need verified episode mappings.</small>}
 <details><summary>Quality sizes · {rules.sizes.length} rules</summary>
 <p>Set MB per minute for each quality. A two-hour movie at 50 MB/min is about 6 GB.</p>
 {rules.sizes.map((s:Row,i:number)=><div key={i} className="policy-row"><label>Quality<select value={s.quality} onChange={e=>update(i,'quality',e.target.value)}>{[s.quality,...available].map(q=><option key={q}>{q}</option>)}</select></label>
 {['minimum','preferred','maximum'].map(k=><label key={k}>{k}<input type="number" min="0" max="5000" value={s[k]} onChange={e=>update(i,k,Number(e.target.value))}/></label>)}
 <button onClick={()=>change({...rules,sizes:rules.sizes.filter((_:Row,j:number)=>j!==i)})}>Remove</button></div>)}
 {available.length>0?<button onClick={()=>change({...rules,sizes:[...rules.sizes,{quality:available[0],minimum:0,preferred:50,maximum:150}]})}>Add quality rule</button>:!options.length&&<p>Activate a guide preset to use named quality tiers.</p>}</details>
 <button className="primary" onClick={async()=>{if((await act('profiles/'+profile.id+'/video-policy',rules)).policy)reload()}}>Save profile rules</button>
 </fieldset></article>
}
function SampleScore({act,profile}:{act:Action;profile:Row}){
 const [flags,setFlags]=useState<string[]>([]);
 const [fields,setFields]=useState({title:profile.demo?'Fictional.Harbor.1080p.WEB-DL':'',sizeGB:'4',audio:'en',original:'en'});
 const [result,setResult]=useState<Row>();
 function field(key:keyof typeof fields,label:string){
   return <label>{label}<input value={fields[key]} maxLength={key==='title'?300:key==='sizeGB'?10:2}
     onChange={event=>{setFields({...fields,[key]:event.target.value});setResult(undefined)}}/></label>;
 }
 async function test(){
   setResult(undefined);
   const sample=await act('guides/sample',{...profile,...fields,indexerFlags:flags,sizeGB:Number(fields.sizeGB),
     audio:fields.audio.toLowerCase(),original:fields.original.toLowerCase()});
   setResult(sample.result);
 }
 return <details>
   <summary>Test a release name</summary>
   <p>Preview quality and format points without searching or downloading. Select any flags reported by your indexer. Try 1080p or 1920x1080. Conflicting resolutions stop scoring. Other request rules still apply.</p>
   {field('title','Release name')}
   {field('sizeGB','File size (GB)')}
   {field('audio','Audio language (two letters)')}
   {field('original','Original language (two letters)')}
   <fieldset><legend>Sample indexer flags</legend>
    <div className="flex flex-wrap gap-3">{Object.entries({freeleech:'Freeleech',halfleech:'Half leech',doubleupload:'Double upload',internal:'Internal',scene:'Scene'}).map(([id,label])=>
      <label key={id}><input type="checkbox" checked={flags.includes(id)} onChange={e=>{setFlags(e.target.checked?[...flags,id]:flags.filter(v=>v!==id));setResult(undefined)}}/> {label}</label>)}</div>
   </fieldset>
   <button type="button" disabled={!fields.title.trim()} onClick={test}>Score sample</button>
   {result&&<div role="status">
     <strong>{result.quality} · {result.qualityRank?'Enabled':'Disabled'}</strong>
     <p>Format score {result.customFormatScore} · Minimum {result.minFormatScore} · {result.meetsMinimum?'Meets minimum':'Below minimum'}</p>
     {result.customFormats.map((match:Row,i:number)=><p key={i}>{match.name} · {match.score>0?'+':''}{match.score}</p>)}
     {result.formatReview?.some((r:Row)=>r.failures.length>0)&&<details>
       <summary>Why other formats did not match</summary>
       <ul className="max-h-72 overflow-auto">{result.formatReview.filter((r:Row)=>r.failures.length).map((r:Row,i:number)=>
        <li key={i} className="py-2 border-t border-white/10 break-words"><strong>{r.name}</strong>
         {r.failures.map((f:Row,j:number)=><p key={j}>{f.condition.replace(/([a-z])([A-Z])/g,'$1 $2')} · {f.required.length?'Unmet required rules: '+f.required.join(', '):'No matching rule'}</p>)}</li>)}</ul>
     </details>}
   </div>}
 </details>
}

function GuideUpdates({data,act,busy,reload}:Omit<Props,'user'>){
 const info=data.guides.updates||{};
 const [interval,setIntervalDays]=useState<number>(info.interval??0);
 const pending=info.checking;
 useEffect(()=>{
   if(!pending||data.guides.fictional)return;
   const timer=window.setTimeout(reload,5000);
   return ()=>window.clearTimeout(timer);
 },[pending,reload,data.guides.fictional]);
 async function save(check:boolean){
   if((await act('guides/schedule',{interval,check})).ok)reload();
 }
 const when=(s:number)=>new Date(s*1000).toLocaleString();
 return <article className="guide-updates"><h2>TRaSH Guides</h2>
 <p>Refresh movie and TV presets together. Review differences in Guide presets before applying them to a profile.</p>
 <div className="actions"><label className="grow">Check for updates<select value={interval} onChange={e=>setIntervalDays(Number(e.target.value))}>
 <option value={0}>Manual only</option><option value={1}>Daily</option><option value={7}>Weekly</option><option value={30}>Every 30 days</option>
 </select></label>
 <button disabled={busy||data.guides.fictional||interval===info.interval} onClick={()=>save(false)}>Save schedule</button>
 <button disabled={busy||data.guides.fictional||!!pending||interval!==info.interval} onClick={()=>save(true)}>Check now</button></div>
 <p role="status">{data.guides.fictional?'Demo only. No external checks.':pending?'Checking for updates…':info.failed?'Check failed. Previous presets retained.':info.checked?'Last checked '+when(info.checked):'No checks yet'}</p>
 {info.nextCheck&&!pending&&<p>Next check · {when(info.nextCheck)}</p>}
 <small>Catalog · {data.guides.snapshotDate} · {data.guides.revision.slice(0,8)}</small></article>
}
function GuideIssues({issues}:{issues:string[]}) {
 if(!issues?.length)return null;
 return <details open className="my-3 rounded-xl border border-amber-300/30 bg-amber-300/5 p-3 text-sm">
  <summary className="cursor-pointer font-semibold text-amber-200">Activation paused · {issues.length} {issues.length===1?'issue':'issues'}</summary>
  <ul className="my-2 max-h-52 overflow-auto break-words divide-y divide-white/10">
   {issues.map((reason,i)=><li key={i} className="py-2">{reason}</li>)}
  </ul>
  <p>Fill in missing scores and review again. Unsupported conditions need a compatible preset. A zero score still requires a valid rule.</p>
 </details>
}

function Quality({data,act,busy,reload}:Props){
 const [section,openSection]=useState('My profiles');
 const [scoreQuery,find]=useState(''),[changed,only]=useState(false);
 const [kind,choose]=useState('movie'),[query,filter]=useState(''),[selected,pick]=useState<Row>(),[review,show]=useState<Row>(),[max,limit]=useState(''),[scores,score]=useState<Row>({}),[dirty,mark]=useState(false);
 const profiles:Row[]=data.profiles.filter((x:Row)=>x.mediaTypes.includes(kind));
 const guide:Row[]=data.guides.profiles.filter((x:Row)=>x.application===(kind==='movie'?'radarr':'sonarr')&&x.name.toLowerCase().includes(query.toLowerCase()));
 const [defaultId,setDefault]=useState<number>();
 const active=defaultId??data.defaults[kind];
 const profile=profiles.find(p=>p.id===active);
 const payload=(g:Row)=>({path:g.path,revision:data.guides.revision,maxSizeGB:max?Number(max):null,scores});
 async function preview(g:Row,fresh=false){
   if(fresh){pick(g);limit('');score({});show(undefined);find('');only(false);mark(false)}
   if(data.guides.fictional)return;
   const result=await act('guides/preview',fresh?{path:g.path,revision:data.guides.revision}:payload(g));
   if(result.digest){show(result);mark(false);score(result.scores??{});limit(String(result.maxSizeGB??''))}
 }
 return <>
 <div className="actions quality-sections">{['My profiles','Guide presets','Updates'].map(name=><button key={name} aria-pressed={section===name} onClick={()=>openSection(name)}>{name}</button>)}</div>
 {section==='Updates'&&<GuideUpdates {...{data,act,busy,reload}}/>}
 <div hidden={section==='Updates'}>
  <fieldset disabled={busy}><div className="actions">{video.map((k,i)=>{const Icon=[Clapperboard,Tv,Sparkles][i];return <button key={k} aria-pressed={kind===k} onClick={()=>{choose(k);setDefault(undefined);pick(undefined);show(undefined);filter('')}}><Icon size={16}/>{labels[k]}</button>})}</div>
</fieldset>
 <div hidden={section!=='My profiles'}>
 <h2>Quality profiles</h2>
  <div className="profile-grid">{profiles.map(p=><button key={p.id} aria-pressed={p.id===active} onClick={()=>setDefault(p.id)}><ShieldCheck size={18}/><strong>{p.name}</strong><small>{p.id===data.defaults[kind]?'Default':p.id===active?'Selected':'Select'}</small></button>)}</div>
<fieldset disabled={busy}>
 <div className="actions"><label className="grow">Default profile<select value={active??''} onChange={e=>setDefault(Number(e.target.value))}><option disabled value="">Select a profile</option>{profiles.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>
 <button className="primary" disabled={!active||active===data.defaults[kind]} onClick={async()=>{if((await act('profiles/defaults',{kind,profileId:active})).ok)reload()}}>Set default</button></div></fieldset>
 {profile&&<Policy key={profile.id} {...{profile,act,reload,busy}}/>}
 </div><div hidden={section!=='Guide presets'}>
 {data.guides.fictional&&<article><h3>Practice scoring · fictional rules</h3><SampleScore act={act} profile={{demo:true}}/></article>}
 <div className="split"><aside><small>TRaSH Guides · {data.guides.snapshotDate}</small><h2>{kind==='movie'?'Radarr':'Sonarr'} presets</h2>
 <input aria-label="Search presets" placeholder="Search profiles" value={query} onChange={e=>filter(e.target.value)}/>
 <div className="picker">{guide.map(g=><button key={g.path} aria-disabled={busy} aria-pressed={g.path===selected?.path} onClick={()=>{if(!busy)void preview(g,true)}}><span>{g.name}<small>{g.formatCount} formats · {g.cutoff}</small></span></button>)}{!guide.length&&<p>No matching presets</p>}</div></aside>
 <article>{selected?<><small>Profile review</small><h2>{selected.name}</h2><p>{selected.description}</p>
 <GuideIssues issues={data.guides.fictional?selected.exampleIssues:review?.blockers}/>
 <fieldset disabled={busy||data.guides.fictional}>{review&&<>
 {review.sync?.profileId&&<div className="rounded-xl bg-primary/5 p-3 space-y-2">
 <strong>Update existing profile · {review.sync.changes.length} format changes</strong>
 <p>Default and folder assignments stay in place. {review.sync.keepsPolicy?'Local upgrade and size rules are preserved.':''}</p>
 {review.sync.fields.length>0&&<p>Changed settings · {review.sync.fields.join(', ')}</p>}
 {review.sync.fields.includes('maxSizeGB')&&<p>Size limit · {review.sync.previousSize} → {review.maxSizeGB} GB</p>}
 {review.sync.fields.includes('cutoff')&&<p>Cutoff · {review.sync.previousCutoff} → {review.cutoff}</p>}
 {review.sync.changes.length>0&&<details open><summary>Review differences</summary>
 <ul className="max-h-64 overflow-auto">{review.sync.changes.map((v:Row,i:number)=><li className="border-t border-white/10 py-2" key={i}>{v.action} · {v.name} · {v.previous??'—'} → {v.current??'—'} {v.rulesChanged?'· Matching rules changed':''}</li>)}</ul></details>}
 </div>}
 <div className="chips">{selected.qualities.map((q:string)=><span key={q}>{q}</span>)}</div>
 <p>Upgrade cutoff · {review.cutoff} &nbsp; Minimum score · {review.minFormatScore??0}</p>
 <label>Maximum size (GB)<input type="number" min="0.1" max="500" step=".1" placeholder="Use guide default" value={max} onChange={e=>{limit(e.target.value);mark(true)}}/></label>
 <details open><summary>Custom format scores ({review.customFormats.length})</summary>
 <input aria-label="Find a format" placeholder="Find a format" value={scoreQuery} onChange={e=>find(e.target.value)}/>
 <div className="actions"><button onClick={()=>only(!changed)} aria-pressed={changed}>Modified only</button><button disabled={!Object.keys(scores).length} onClick={()=>{score({});mark(true)}}>Reset scores</button></div>
 {review.customFormats.some((f:Row)=>(scores[f.id]??f.guideScore)==null)&&
   <button type="button" onClick={()=>{
     const next={...scores};
     for(const f of review.customFormats) if((next[f.id]??f.guideScore)==null) next[f.id]=0;
     score(next);mark(true);
   }}>Set missing scores to zero</button>}
 <div className="scores">{review.customFormats.filter((f:Row)=>f.name.toLowerCase().includes(scoreQuery.toLowerCase())&&(!changed||(scores[f.id]??f.guideScore)!==f.guideScore)).map((f:Row)=><label key={f.id}><span>{f.name}<small>Guide {f.guideScore}</small></span><input type="number" value={scores[f.id]??f.guideScore??''} onChange={e=>{score({...scores,[f.id]:Number(e.target.value)});mark(true)}}/></label>)}</div></details>
 {review.ready&&!dirty&&<SampleScore key={review.digest} act={act} profile={{...payload(selected),digest:review.digest}}/>}

 </>}
 <div className="actions"><button onClick={()=>preview(selected)}>Review changes</button>
 <button className="primary" disabled={!review?.ready||dirty} onClick={async()=>{const r=await act('profiles/import',{...payload(selected),digest:review?.digest});if(r.id){setDefault(r.id);reload();mark(true)}}}>{review?.sync?.profileId?'Apply reviewed update':'Activate profile'}</button></div>
 <p>Activation adds or updates the preset. Set it as default above to use it.</p>
 </fieldset></>:<><SlidersHorizontal/><h2>{profiles.find(p=>p.id===active)?.name||'Select a preset'}</h2><p>{profiles.find(p=>p.id===active)?.description}</p><p>Select a guide to inspect its qualities, score rules and size limit.</p></>}</article></div></div></div></>
}
function ServiceHealth({act,busy}:Pick<Props,'act'|'busy'>){
 const [address,edit]=useState(''),[saved,remember]=useState(''),[result,show]=useState(''),[ready,enable]=useState(false);
 useEffect(()=>{
   const c=new AbortController();
   api('admin/flaresolverr',c.signal).then(r=>{
     if(c.signal.aborted)return;
     edit(r.address||'');remember(r.address||'');enable(!r.readOnly);
     if(r.readOnly)show('Read-only demo');
   }).catch(()=>{if(!c.signal.aborted)show('Could not load the saved connection.')});
   return ()=>c.abort();
 },[]);
 async function run(action:string){
  show('Checking…');
  const r=await act('flaresolverr',action==='remove'?{action}:{action,address});
  show(!r.ok?'Check failed. Saved settings were kept.':action==='remove'?'Removed':'Ready · '+r.version);
  if(r.ok&&action!=='test'){remember(r.address||'');edit(r.address||'')}
 }
 return <article><h2>FlareSolverr</h2><p>Service health only. Indexer traffic and credentials are never sent here.</p>
 <fieldset disabled={busy||!ready} className="actions">
 <label className="grow">Service address<input type="url" value={address} placeholder="http://flaresolverr:8191" onChange={e=>{edit(e.target.value);show('')}}/></label>
 <button disabled={!address} onClick={()=>run('test')}>Test service</button>
 <button className="primary" disabled={!address||address===saved} onClick={()=>run('save')}>Test and save</button>
 {saved&&<button onClick={()=>{if(confirm('Remove the saved FlareSolverr connection?'))run('remove')}}>Remove connection</button>}
 </fieldset><p role="status">{result||(saved?'Saved · not tested this session':'No service saved')}</p></article>
}
function Indexers({data,act,reload,busy}:Props){
 const [sources,list]=useState<Row[]>(),[generation,bump]=useState(0);
 async function migrate(provider?:Row){
   const result=await act('provider-migration',provider?{id:provider.id,name:provider.name}:{});
   if(!provider)list(result.items);
   else if(result.ok){
     list(prev=>prev?.map(x=>x.id===provider.id?{...x,reason:'Imported disabled'}:x));
     bump(v=>v+1);
   }
 }
 const test=useIndexerTest(act);
 const [row,updateRow]=useState<Row>({type:'newznab'});
 function set(next:Row){test.clear();updateRow(next)}
 const send=async(action:string,item:Row)=>{
   if(action==='remove'&&!confirm('Remove this direct indexer?'))return;
   if(action==='test')return test.run('video-indexers/test',item);
   test.clear();
   const r=await act('video-indexers/'+action,item);
   if(r.ok){set({type:'newznab'});reload()}
 };
 const start=new URLSearchParams(location.search).get('panel');
 const [section,open]=useState<string>(indexerTasks.find(t=>t[0]===start)?.[0]??(data.items?.length?'direct':'catalog'));
 return <><nav aria-label="Indexer tools" className="actions">{indexerTasks.map(([id,name])=><button disabled={busy} key={id} aria-pressed={section===id} onClick={()=>{open(id);test.clear()}}>{name}</button>)}</nav>
 {section==='migration'&&<article><h2>Search sources</h2>
 {data.legacyConnected&&<p>Saved Prowlarr connection · read only · {data.catalogActive?'on standby while the built-in catalog is active':'used for searches and release monitoring when enabled'}. Its providers are separate from the catalog below.</p>}
 {data.legacyConnected&&<><button disabled={busy} onClick={()=>migrate()}>Preview Prowlarr indexers</button>
 <p>Imports start disabled. Review keys, tags, limits and profiles before enabling. Enabling the built-in catalog puts the saved connector on standby.</p>
 {sources?.length===0&&<p>No providers returned.</p>}
 {sources?.map(x=><div className="actions" key={x.id}><strong>{x.name}</strong>{x.reason?<small>{x.reason}</small>:<button disabled={busy} onClick={()=>migrate(x)}>Import into catalog</button>}</div>)}</>}
 <p>Direct Newznab and Torznab sources support release monitoring. Other direct providers use scheduled searches.</p>
 <details><summary>Moving from Prowlarr</summary><p>The saved connection works without a database mount. For offline direct import, mount a consistent copy of the Prowlarr database at <code>/legacy/prowlarr/prowlarr.db</code> read-only. Without that mount, add providers using the catalog. Test each one before retiring the old service.</p></details></article>}
 {section==='service'&&<ServiceHealth act={act} busy={busy}/>}
 {section==='catalog'&&<ProviderCatalog key={generation} act={act} busy={busy}/>}
 {section==='direct'&&<div className="split">
 <aside><h2>Direct indexers</h2><p>Choose a provider to search directly. No separate search server required.</p>
 <div className="profile-grid">{data.presets?.map((p:Row)=><button key={p.name} disabled={busy} onClick={()=>set({...p})}><strong>{p.name}</strong><small>{p.type==='newznab'?'Usenet':'Torrent'}</small></button>)}</div>
 <button disabled={busy} onClick={()=>set({type:'newznab'})}>Custom endpoint</button>
 {data.available?.length>0&&<><h3>From this server</h3><p>Import settings once. Disabled sources stay off.</p>{data.available.map((p:Row)=><button key={p.source} disabled={busy} onClick={()=>send('import',{source:p.source})}>Import {p.name} · {p.enabled?'On':'Off'}</button>)}</>}
 <div className="picker">{data.items.map((i:Row)=><button key={i.id} disabled={busy} onClick={()=>set(i)} aria-pressed={i.id===row.id}>{i.name}<small>{i.enabled?'On':'Off'}</small></button>)}</div></aside>
 <article><h2>{row.id?'Edit indexer':'Connect an indexer'}</h2>
 {data.readOnly&&<p>Choose Beacon Index and test it to see a simulated access denial. Try Alpine Archive in Catalog for a passing test.</p>}
 <fieldset disabled={busy}><fieldset disabled={!!data.readOnly}>{['newznab','torznab'].includes(row.type)?<label>Protocol<select value={row.type} onChange={e=>set({...row,type:e.target.value})}><option value="newznab">Newznab · Usenet</option><option value="torznab">Torznab · Torrent</option></select></label>:<p>Native tracker · {row.type}</p>}
 {(row.type==='nyaa'?['name']:['name','url','credential']).map((k,i)=><label key={k}>{['Display name','HTTPS API endpoint',row.type==='newznab'||row.type==='torznab'?'API key':'Access token'][i]}<input readOnly={k==='url'&&!['newznab','torznab'].includes(row.type)} autoComplete="off" type={i===2?'password':'text'} value={row[k]||''} onChange={e=>set({...row,[k]:e.target.value})} placeholder={i===1?'https://indexer.example/api':i===2&&row.id?'Leave blank to keep saved key':''}/></label>)}
 </fieldset>
 <div className="actions"><button disabled={!!data.readOnly&&!row.id} onClick={()=>send('test',row)}>{test.pending?'Testing…':'Test'}</button>{!data.readOnly&&<button className="primary" onClick={()=>send('save',row)}>Verify & save</button>}
 {row.id&&!data.readOnly&&<><button onClick={()=>send('toggle',{id:row.id})}>{row.enabled?'Pause':'Enable'}</button><button onClick={()=>send('remove',{id:row.id})}>Remove</button></>}</div>
 {test.feedback}
 <p>Use a provider with HTTPS and same-server download links. Set up SABnzbd or qBittorrent under Connections.</p></fieldset></article></div>}</>
}
function System({data,act,reload,busy,csrf}:Props & {csrf:string}){
 const [minutes,set]=useState(data.seedMinutes??'');
 const [seedDays,setSeedDays]=useState(String(data.seedMinutes ? data.seedMinutes/1440 : 30));
 const [retry,setRetry]=useState(String(data.retryMinutes??360));
 const [hold,delay]=useState(String(data.holdMinutes??0));
 const key=new URLSearchParams(location.search).get('panel');
 const task=allSystemTasks.find(t=>t[0]===(key==='notification-settings'?'notifications-admin':key));
 const id=task?.[0];
 if(!task)return <>
 <div className="system-summary">
 <span>Version <b>{data.version}</b></span><span>Requests <b>{data.requests}</b></span>
 <span>Household <b>{data.members}</b></span><span>Direct indexers <b>{data.direct}</b></span>
 <a href="/settings?tab=logs">{data.problems?.open??0} open reports →</a>
 </div>
 <div className="grid gap-4 xl:grid-cols-3">
 {systemTasks.map(([title,tasks])=><article key={title}>
 <details open>
 <summary className="cursor-pointer py-2 font-semibold">{title} <span className="float-right text-sm text-primary">{tasks.length}</span></summary>
 {tasks.map(([panel,label,hint])=><a className="task-link" key={panel} href={taskUrl('system',panel)}>
 <span><strong>{label}</strong><small>{hint}</small></span><ChevronRight size={16}/></a>)}</details></article>)}
 </div></>;
 return <>
 <div className="actions"><a className="text-primary" href="/settings?tab=system">← System overview</a>
 <select aria-label="System task" value={id} onChange={e=>location.assign(taskUrl('system',e.target.value))}>
 {systemTasks.map(([name,items])=><optgroup key={name} label={name}>{items.map(([panel,label])=><option key={panel} value={panel}>{label}</option>)}</optgroup>)}
 </select></div>
 {id==='history'&&<JobHistory csrf={csrf}/>}
 {id&&!['history','downloads','seeding','migration'].includes(id)&&<ServerControls csrf={csrf} reload={reload} panel={id}/>}
 {id==='migration'&&<><MigrationReview csrf={csrf} active={!!data.downloads}/>
 <TransferReview act={act} busy={busy}/></>}
 {id==='downloads'&&<article><h2>Download processing</h2><p>{!data.worker?'Migration hold · requests are being saved. Automatic transfers are off.':data.downloads?'Active':'Paused'}</p>
 <fieldset disabled={busy}><div className="actions">
 <button onClick={reload}>Refresh status</button>
 <button onClick={()=>act('users/sync',{})}>Sync household</button>
 <button onClick={async()=>{if(!data.downloads&&!confirm(data.worker?'Resume eligible requests?':'Enable automatic searches and downloads for future requests only? Previously saved requests stay on hold.'))return;if((await act('engine',{enabled:!data.downloads,futureOnly:true})).ok)reload()}}>{data.downloads?'Pause downloads':data.worker?'Resume downloads':'Enable future requests'}</button></div>
 </fieldset>
 <fieldset disabled={busy}><legend>Retry cooldown</legend>
 <p>Movies wait for a confirmed digital or physical release. TV and anime wait for each episode to air. Failed attempts wait before trying again, including after a restart.</p>
 <label>Minutes between attempts<input type="number" min="1" max="10080" step="1" value={retry} onChange={e=>setRetry(e.target.value)}/></label>
 <div className="actions">{[30,60,360,720,1440].map((m,i)=><button key={m} aria-pressed={Number(retry)===m} onClick={()=>setRetry(String(m))}>{['30 min','1 hour','6 hours','12 hours','1 day'][i]}</button>)}</div>
 <button className="primary" disabled={!Number.isInteger(Number(retry))||Number(retry)<1||Number(retry)>10080||Number(retry)===data.retryMinutes} onClick={async()=>{if((await act('video-system',{retryMinutes:Number(retry)})).ok)reload()}}>Save cooldown</button>
 </fieldset></article>}
 {id==='seeding'&&<article><small>Storage · qBittorrent</small><h2>After a torrent finishes</h2>
 <fieldset disabled={busy}><label>Seed for at least this many days<input type="number" min="1" max="365" step="1" value={seedDays} onChange={e=>setSeedDays(e.target.value)}/></label>
 <p>New torrents appear immediately via a hard link when supported. Cleanup requires the full seed time, a stopped torrent and a verified library link for every file. Shared or unverified files are kept. Usenet imports immediately.</p>
 <button className="primary" disabled={!Number.isInteger(+seedDays)||+seedDays<1||+seedDays>365} onClick={async()=>{if((await act('video-system',{managedSeeds:true,seedMinutes:Number(seedDays)*1440})).ok)reload()}}>{data.managedSeeds?'Save seeding days':'Enable immediate import and verified cleanup'}</button>
 {data.managedSeeds&&<button onClick={async()=>{if((await act('video-system',{managedSeeds:false,seedMinutes:data.seedMinutes})).ok)reload()}}>Disable cleanup</button>}</fieldset>
 {!data.managedSeeds&&<><fieldset disabled={busy}><label>Wait before library import (minutes)<input type="number" min="0" max="525600" step="1" value={hold} onChange={e=>delay(e.target.value)}/></label>
 <div className="actions">{[0,60,360,1440,4320,10080].map((m,i)=><button key={m} aria-pressed={Number(hold)===m} onClick={()=>delay(String(m))}>{['Immediately','1 hour','6 hours','1 day','3 days','1 week'][i]}</button>)}</div>
 <p>Time starts at completion in qBittorrent. Changes also apply to waiting torrents. The original stays under client control. Usenet is unaffected.</p>
 <button className="primary" disabled={!hold||!Number.isInteger(+hold)||+hold<0||+hold>525600||Number(hold)===data.holdMinutes} onClick={async()=>{if((await act('video-system',{holdMinutes:Number(hold)})).ok)reload()}}>Save import delay</button></fieldset>
 <fieldset disabled={busy}><legend>Torrent seeding</legend><label>Seeding time in minutes<input type="number" min="1" max="525600" placeholder="Use qBittorrent default" value={minutes} onChange={e=>set(e.target.value)}/></label><p>Applies to new torrents. qBittorrent controls what happens when the limit is reached.</p>
 <button className="primary" disabled={minutes!==''&&(!Number.isInteger(+minutes)||+minutes<1||+minutes>525600)} onClick={async()=>{if((await act('video-system',{seedMinutes:minutes===''?null:Number(minutes)})).ok)reload()}}>Save seeding limit</button></fieldset></>}
 </article>}
 {(id==='backups'||id==='diagnostics')&&<article><h2>Database & storage</h2><p>SQLite · {data.journal} · {data.dbMB} MB · {data.freeGB} GB free on the data drive</p>
 <p>Server process up for {data.minutes} min ·  {data.backups.items.length} backups</p>
 {data.queueCounts&&<details><summary>Search queue · {data.queueCounts.queued} queued · {data.queueCounts.searching} searching</summary>
 <p>{data.queueCounts.waiting} waiting for a retry or release. Eligible requests take turns. Within the same priority, older work goes first.</p>
 <small>{data.jobs} total records · {data.queueCounts.detached} detached records excluded from the queue</small></details>}
 <div className="actions"><button disabled={busy} onClick={async()=>{if(confirm('Create one application backup using your existing retention policy?')&&(await act('backups',{})).ok)reload()}}>Back up now</button></div>
 <a className="task-link" href="/settings?tab=logs">Errors &amp; Logs · {data.problems?.open??0} open · Build {data.revision?.slice(0,8)} <ChevronRight size={16}/></a></article>}</>
}
function Libraries({data,act,reload,busy}:Props){
 const [f,set]=useState<Row>({kind:'movie'});
 return <div className="split"><aside><h2>Library folders</h2><button onClick={()=>set({kind:'movie'})}>+ Add folder</button><div className="picker">{(data.folders||[]).filter((i:Row)=>video.includes(i.kind)).map((i:Row)=><button key={i.id} aria-pressed={f.id===i.id} onClick={()=>set({name:i.name,path:i.path,kind:i.kind,id:i.id,profileId:i.profile_id})}><span>{i.name}<small>{i.path}</small></span></button>)}</div></aside>
 <article><h2>{f.id?'Edit folder':'New folder'}</h2><fieldset disabled={busy}>
 <label>Category<select value={f.kind} onChange={e=>set({...f,kind:e.target.value,profileId:null})}>{video.map(k=><option key={k} value={k}>{labels[k]}</option>)}</select></label>
 {['name','path'].map(k=><label key={k}>{k==='name'?'Folder name':'Mounted video path'}<input value={f[k]||''} onChange={e=>set({...f,[k]:e.target.value})}/></label>)}
 <label>Quality<select value={f.profileId||''} onChange={e=>set({...f,profileId:Number(e.target.value)||null})}><option value="">Use default</option>{data.profiles.filter((i:Row)=>i.mediaTypes.includes(f.kind)).map((i:Row)=><option key={i.id} value={i.id}>{i.name}</option>)}</select></label>
 <button className="primary" onClick={async()=>{const {id,...body}=f;if((await act(id?'video-folders/'+id:'folders',body)).message){reload();set({kind:'movie'})}}}>Save folder</button></fieldset></article></div>
}
function Rules({data,act,busy,reload}:Props){
 const [rules,set]=useState(data.rules.settings),[code,reveal]=useState(''),[username,name]=useState(''),[displayName,display]=useState('');
 return <div><article><h2>Invite a member</h2><fieldset disabled={busy}>
 <label>Display name<input value={displayName} onChange={e=>display(e.target.value)}/></label>
 <label>Username<input value={username} onChange={e=>name(e.target.value)}/></label>
 <button onClick={async()=>{reveal('');const r=await act('local-invitations',{username,displayName});if(r.code)reveal(r.code)}}>Create private invitation</button>
 {code&&<><p>Share privately. The member chooses “Use invitation” on the sign-in page within 24 hours.</p><input readOnly aria-label="One-time invitation" value={code} onFocus={e=>e.target.select()}/><button onClick={()=>reveal('')}>Hide code</button></>}
 </fieldset></article><article><h2>Request rules</h2><fieldset disabled={busy}>
 <label><input type="checkbox" checked={rules.approvalRequired} onChange={e=>set({...rules,approvalRequired:e.target.checked})}/>Require approval</label>
 <label><input type="checkbox" checked={rules.approve4k} onChange={e=>set({...rules,approve4k:e.target.checked})}/>Require approval for 4K</label>
 {video.map(k=><label key={k}>{labels[k]} per {rules.periodDays[k]} days<input type="number" min="0" value={rules.weeklyLimits[k]} onChange={e=>set({...rules,weeklyLimits:{...rules.weeklyLimits,[k]:Number(e.target.value)}})}/></label>)}
 <p>Zero means unlimited. Individual limits take precedence.</p>
 <button className="primary" onClick={async()=>{if((await act('request-policy',{settings:rules})).settings)reload()}}>Save request rules</button>
 </fieldset></article></div>
}

function TransferReview({act,busy}:Pick<Props,'act'|'busy'>){
 const [report,update]=useState<Row>();
 async function inspect(apply:boolean,seedGoals=false){
   const r=await act('migration/arr/transfers',{apply,seedGoals});
   update(r.items?r:undefined);
 }
 return <article><small>Migration</small><h2>Sonarr &amp; Radarr transfers</h2>
 <p>Match client jobs to the original history. Keep start dates and count time already seeded toward your current goal. The original client retains control of existing files.</p>
 <div className="actions"><button disabled={busy} onClick={()=>inspect(false)}>Check transfers</button>
 {report?.items.length>0&&<button disabled={busy} onClick={()=>inspect(true)}>Import or refresh matches</button>}
 {report?.items.some((r:Row)=>r.remainingSeconds>0)&&<button disabled={busy} onClick={()=>{if(confirm('Add your minimum seed time to eligible running torrents that have a ratio goal? Their existing ratio must also be reached. No files will be deleted.'))void inspect(true,true)}}>Apply minimum seed time</button>}</div>
 {report&&<><p>{report.items.length} matched · {report.unmatched} unmatched{report.missing.length?' · Unavailable: '+report.missing.join(', '):''}</p>
 <div style={{maxHeight:'24rem',overflow:'auto'}}>{report.items.map((r:Row)=><div key={r.key} className="notice">
 <strong>{r.title}</strong><p>{r.source} · {r.client} · {r.progress}% · {r.tracked?'Saved':'Preview'}</p>
 <small>Started {String(r.started).slice(0,10)}{r.imported?' · Original import '+String(r.imported).slice(0,10):' · No import recorded'}
 {r.remainingSeconds!=null?' · '+(r.remainingSeconds?Math.ceil(r.remainingSeconds/3600)+' hours left':'Seed goal met'):''}</small>
 </div>)}</div></>}
 </article>
}
