import {useEffect,useState} from 'react';
import {DelegatedAccess} from './DelegatedAccess';
import {api} from '../api';
import {rows,type Row} from '../hub';

type Props={data:Row;csrf:string};
const templates={movieFolder:'Movie folder',movieFile:'Movie filename',seriesFolder:'Series folder',seasonFolder:'Season folder',specialsFolder:'Specials folder',episodeFile:'Episode filename',dailyFile:'Daily episode filename',animeFile:'Anime episode filename'};

export function NamingEditor({data,csrf,save}:Props&{save:(path:string,body:Row)=>Promise<void>}){
 const [settings,set]=useState<Row>(data.settings),[preview,show]=useState<Row|undefined>(data.preview);
 const [waiting,lock]=useState(false),[error,fail]=useState('');
 const changed=JSON.stringify(settings)!==JSON.stringify(data.settings);
 function edit(k:string,v:string|boolean){set(previous=>({...previous,[k]:v}));show(undefined);fail('')}
 async function check(){
   lock(true);fail('');
   try{show(await api('admin/naming/preview',undefined,{csrf,body:settings}))}
   catch(e){fail((e as Error).message)}finally{lock(false)}
 }
 return <fieldset className="space-y-3" disabled={waiting}>
 <h3>File naming</h3>
 <p>Applies to future imports. Existing library files and seeding sources stay in place.</p>
 {data.presets&&<div className="space-y-2">
 <h4>Start from a naming preset</h4>
 <p>Portable keeps the usual title and year folders. Server presets add provider IDs and available quality tags. Preview the paths before saving. A different folder name can split an existing series.</p>
 <div className="actions">{Object.keys(data.presets).map(label=><button type="button" key={label} onClick={()=>{set({...settings,...data.presets[label]});show(undefined);fail('')}}>{label}</button>)}</div>
 </div>}
 <div className="actions">{Object.entries({renameMovies:'Rename movies',renameEpisodes:'Rename episodes',replaceIllegalCharacters:'Replace illegal characters',createMissingFolders:'Create missing folders'}).map(([k,label])=>
 <label key={k}><input type="checkbox" checked={!!settings[k]} onChange={e=>edit(k,e.target.checked)}/> {label}</label>)}</div>
 <div className="actions">
 <label>Colons<select value={settings.colonReplacement} onChange={e=>edit('colonReplacement',e.target.value)}><option value="smart">Smart replacement</option><option value="dash">Dash</option><option value="delete">Remove</option></select></label>
 <label>Multiple episodes<select value={settings.multiEpisodeStyle} onChange={e=>edit('multiEpisodeStyle',e.target.value)}><option value="prefixed-range">E01-E03</option><option value="range">E01-03</option></select></label>
 <label>TV format<select value={settings.tvFormat} onChange={e=>edit('tvFormat',e.target.value)}><option value="standard">Standard</option><option value="daily">Daily</option></select></label>
 </div>
 <details><summary>Available naming tokens</summary>
 {Object.entries(data.tokens||{}).map(([k,v])=><p key={k}><code>{'{'+k+'}'}</code> · {String(v)}</p>)}</details>
 {Object.entries(templates).map(([k,label])=><label key={k}>{label}<input className="w-full" value={settings[k]||''} maxLength={500} onChange={e=>edit(k,e.target.value)}/></label>)}
 <div className="actions"><button onClick={check}>Preview file paths</button>
 <button disabled={!changed} onClick={()=>{set(data.settings);show(data.preview);fail('')}}>Reset changes</button></div>
 {error&&<p role="alert">{error}</p>}
 {preview&&<div className="review-item"><h4>Sample paths</h4>
 {Object.entries(preview.paths||{}).map(([k,v])=><div key={k}><small>{k}</small><p>{String(v)}</p></div>)}
 {!!preview.missingMetadata?.length&&<p>Missing in sample · {preview.missingMetadata.join(', ')}</p>}
 <button className="primary" disabled={!changed||!preview.sampleOnly} onClick={()=>save('naming',settings)}>Save naming rules</button></div>}
 </fieldset>
}

export function HistoryImport({data,csrf}:Props){
 const root='admin/migration/seerr';
 const [plan,show]=useState<Row|undefined>(data.readOnly?data.examplePreview:undefined),[ids,select]=useState<number[]>([]);
 const [choices,set]=useState({watchlist:false,blocklist:false,permissions:false,notifications:false});
 const [records,list]=useState<Row[]>(rows(data.items)),[error,fail]=useState(''),[busy,lock]=useState(false);
 const [revision,refresh]=useState(0);
 const running=records.some(row=>row.status==='running');
 useEffect(()=>{
   if(!running&&!revision)return;
   const ctrl=new AbortController();
   const timer=window.setTimeout(()=>{
     api(root,ctrl.signal).then(res=>{if(!ctrl.signal.aborted)list(rows(res.items))})
       .catch(e=>{if(!ctrl.signal.aborted)fail(e.message)})
   },running?3500:0);
   return ()=>{ctrl.abort();window.clearTimeout(timer)}
 },[running,revision,running?records:null]);
 async function run(work:()=>Promise<void>){
   if(busy)return;
   lock(true);fail('');
   try{await work()}catch(e){fail((e as Error).message)}finally{lock(false)}
 }
 function clear(){show(undefined);select([]);set({watchlist:false,blocklist:false,permissions:false,notifications:false})}
 function begin(planId:string,resume=false){
   if(data.readOnly)return;
   if(!confirm(resume?'Resume the interrupted import with its reviewed choices?':'Import the selected history and options? No downloads will start.'))return;
   return run(async()=>{
     const r=await api(root+'/'+encodeURIComponent(planId)+'/start',undefined,{csrf,body:resume?{}:{sourceAccounts:ids,...choices}});
     list(prev=>[{...r,planId},...prev.filter(x=>x.planId!==planId)]);clear();
   })
 }
 return <fieldset disabled={busy} className="space-y-3">
 <h3>Seerr history</h3>
 <p>Match accounts by verified media server identities. Import requests as history without starting downloads. Title matching uses your TMDB connection or the shared Stories on Hand catalog.</p>
 {data.readOnly?<p>Try the permission draft below. Demo changes stay in this tab.</p>:<form autoComplete="off" className="actions" onSubmit={e=>{
   e.preventDefault();const form=e.currentTarget,values=new FormData(form);
   (form.elements.namedItem('apiKey') as HTMLInputElement).value='';
   clear();void run(async()=>show(await api(root+'/preview',undefined,{csrf,body:{url:String(values.get('address')).trim(),apiKey:String(values.get('apiKey')).trim(),notifications:values.has('notifications')}})));
 }}>
 <label>Seerr address<input required name="address" type="url" onChange={clear}/></label>
 <label>Seerr administrator key<input required name="apiKey" type="password" autoComplete="off" onChange={clear}/></label>
 <label><input type="checkbox" name="notifications" onChange={clear}/> Read notification choices for linked Seerr users. Only supported event categories are retained.</label>
 <button type="submit" disabled={running}>Preview history</button></form>}
 {plan&&<section>
 <p>Helper changes require a unique account match. Save them before starting the import.</p>
 <p>{plan.matchedRequests} matched requests · {plan.unmatchedRequests} unmatched</p>
 <details className="review-item">
  <summary>Blocklist review · {plan.blocklist||0} manual · {plan.tagReview?.matches?.total??'Unknown'} tag matches</summary>
  <p>Only manual titles can be imported. Tag rules and their matches stay in Seerr.</p>
  <p>{!plan.tagReview?'Tag settings unavailable.':plan.tagReview.configured?'Seerr has tag rules configured.':'No tag rules currently configured.'}</p>
  {!plan.tagReview?.matches?<p>Match count unavailable. Check Seerr before switching.</p>:plan.tagReview.matches.total>0&&<>
   <p>Recent matches · showing {plan.tagReview.matches.sample.length} of {plan.tagReview.matches.total}</p>
   <ul>{rows(plan.tagReview.matches.sample).map((entry,i)=><li key={i}>{entry.kind==='movie'?'Movie':'TV'} · TMDB {entry.tmdbId}</li>)}</ul>
  </>}
 </details>
 {plan.warnings?.map((message:string,i:number)=><p key={i}>{message}</p>)}
 {rows(plan.accounts).map(row=><div key={row.sourceId} className="review-item">
 <label><input type="checkbox" disabled={!!data.readOnly||!row.matched} checked={ids.includes(row.sourceId)}
 onChange={e=>select(e.target.checked?[...ids,row.sourceId]:ids.filter(k=>k!==row.sourceId))}/>
 {row.sourceName} → {row.matched?row.targetName:'No verified account'}</label>
 <small>{row.requests} requests · {row.watchlist} watchlist titles</small>
 {row.helperReview&&<DelegatedAccess key={plan.planId+':'+row.helperReview.targetId} id={row.helperReview.targetId} name={row.targetName} busy={busy}
 suggestions={row.helperReview.suggestions} act={async(_path,body)=>{
   lock(true);fail('');
   try{if(data.readOnly)return {};return await api(root+'/'+encodeURIComponent(plan.planId)+'/helper',undefined,{csrf,body:{sourceId:row.sourceId,targetId:row.helperReview.targetId,changes:body.changes}})}
   catch(e){fail((e as Error).message);return {}}
   finally{lock(false)}
 }}/>}
 {row.breakdown&&row.requests>0&&<details>
 <summary>Request breakdown</summary>
 <p>Movies {row.breakdown.movies} · TV {row.breakdown.series}
 {row.breakdown.other>0&&<> · Other {row.breakdown.other}</>}</p>
 <p>4K requests included in these totals · {row.breakdown.uhd}</p>
 </details>}
 {row.videoPolicy&&<details><summary>Review request limits</summary> {['movie','series'].map(kind=>{
 const modes=row.videoPolicy.modes?.[kind],quota=row.videoPolicy.quotas?.[kind];
 const explain=(mode:string)=>({auto:'Auto-approved',review:'Needs approval',blocked:'Blocked'}[mode]||'Unknown');
 return <div key={kind}><strong>{kind==='movie'?'Movies':'TV shows'}</strong>
 <p>Standard · {explain(modes?.standard)}　4K · {explain(modes?.['4k'])}</p>
 <small>{!quota?'Limit unknown':!quota.limit?'No quota':quota.days?quota.limit+' per '+quota.days+' days'+(quota.sourceUsed?' ('+quota.sourceUsed+' carried over)':''):quota.limit+' lifetime ('+(quota.sourceUsed||0)+' used)'}</small>
 {kind==='series'&&quota?.limit>0&&<p>TV limits count seasons. Selecting one episode in a new season counts as one season.</p>}
 {quota?.nextExpiry>0&&<p>Next expiration · {new Date(quota.nextExpiry*1000).toLocaleString()}
 {' · '}{quota.expiringUnits} {kind==='movie'?'movie':'season'}{quota.expiringUnits===1?'':'s'}</p>}
 {quota?.laterExpirations?.length>0&&<details>
 <summary>Later expirations</summary>
 <p>When carried-over usage leaves the rolling window, in your local time.</p>
 <ul>{quota.laterExpirations.map((entry:{at:number;units:number})=>
 <li key={entry.at}>{new Date(entry.at*1000).toLocaleString()} · {entry.units} {kind==='movie'?'movie':'season'}{entry.units===1?'':'s'}</li>)}</ul>
 {quota.moreExpirations>0&&<small>{quota.moreExpirations} more dates beyond this preview</small>}
 </details>}
 </div>
 })}</details>}
 </div>)}
 {!data.readOnly&&<>
 {rows(plan.accounts).some(r=>r.hasEvents)&&<label><input type="checkbox" checked={choices.notifications} onChange={e=>set({...choices,notifications:e.target.checked})}/> Offer selected members their notification preferences as private drafts. Delivery stays unchanged.</label>}
 <div className="actions">{Object.entries({watchlist:'Include watchlists',blocklist:'Import '+plan.blocklist+' manually blocked titles for the household',permissions:'Apply reviewed request restrictions'}).map(([key,label])=>{
 const k=key as keyof typeof choices;
 if(k==='permissions'?!rows(plan.accounts).some(r=>r.videoPolicy):!plan[k])return null;
 return <label key={k}><input type="checkbox" checked={choices[k]} onChange={e=>set({...choices,[k]:e.target.checked})}/> {label}</label>
 })}</div>
 <p>{plan.message}</p>
 <button className="primary" disabled={running||(!ids.length&&!choices.blocklist)} onClick={()=>begin(plan.planId)}>Import reviewed history</button>
 <button onClick={clear}>Discard selection</button></>}</section>}
 {error&&<p role="alert">{error}</p>}
 <button onClick={()=>refresh(v=>v+1)}>Refresh import status</button>
 {records.filter(row=>row.status!=='ready').map(row=><div key={row.planId} className="review-item">
 <strong>{row.status} · {row.progress}%</strong>
 <progress max={100} value={row.progress}/>
 {row.result?.message&&<p>{row.result.message}</p>}
 {Object.entries(row.result||{}).filter(([,v])=>typeof v==='number'&&v>0).map(([k,n])=><p key={k}>{k.replace(/[A-Z]/g,s=>' '+s.toLowerCase())} · {String(n)}</p>)}
 {!data.readOnly&&row.status==='interrupted'&&<button disabled={running} onClick={()=>begin(row.planId,true)}>Resume reviewed import</button>}
 </div>)}
 </fieldset>
}
