import {lazy,Suspense,useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

const TranslateCaptions=lazy(()=>import('./TranslateCaptions'));
const SpeechClip=lazy(()=>import('./SpeechClip'));

export function TrackMode({value,update}:{value:Row;update:(next:Row)=>void}){
 return <label>Subtitle tracks <select className="bg-surface p-2" value={value.bothTracks?'both':value.forced?'forced':'full'}
   onChange={e=>update({...value,bothTracks:e.target.value==='both',forced:e.target.value==='forced'})}>
   <option value="full">Full dialogue</option><option value="forced">Forced only</option>
   <option value="both">Full and forced</option>
 </select></label>
}

function saveSrt(result:Row){
 const link=document.createElement('a');
 link.href=URL.createObjectURL(new Blob([result.content],{type:'application/x-subrip'}));
 link.download=result.filename;link.click();setTimeout(()=>URL.revokeObjectURL(link.href),60000);
}

function ImageCaptions({track,convert,clear}:{track:Row;convert:(options:Row)=>void;clear:()=>void}){
 const [start,from]=useState('0'),[seconds,duration]=useState('60');
 const languages:string[]=track.ocrLanguages||[];
 const [language,choose]=useState(track.language==='en'&&languages.includes('eng')?'eng':'');
 if(track.codec!=='hdmv_pgs_subtitle')return <span>Image format unsupported for local OCR</span>;
 if(!languages.length)return <span>No local OCR languages found. Check Tesseract on the server.</span>;
 const valid=/^\d+$/.test(start)&&Number(start)<43200&&/^\d+$/.test(seconds)&&Number(seconds)>=1&&Number(seconds)<=300&&languages.includes(language);
 const field='block w-full min-w-0 rounded-lg bg-surface p-2 mt-1';
 return <details className="w-full min-w-0">
  <summary className="cursor-pointer text-primary">Read image captions (OCR)</summary>
  <p className="my-2">Choose up to five minutes of Blu-ray subtitles. Check the text for recognition errors. Times follow the original video.</p>
  <div className="grid gap-3 sm:grid-cols-3" onChange={clear}>
   <label>Start in seconds<input className={field} type="number" min={0} max={43199} value={start} onChange={e=>from(e.target.value)}/></label>
   <label>Duration in seconds<input className={field} type="number" min={1} max={300} value={seconds} onChange={e=>duration(e.target.value)}/></label>
   <label>OCR language<select className={field} value={language} onChange={e=>choose(e.target.value)}>
    <option value="">Select language</option>
    {languages.map(code=><option key={code} value={code}>{code==='eng'?'English (eng)':code}</option>)}
   </select></label>
  </div>
  <button type="button" className="mt-3 text-primary disabled:opacity-50" disabled={!valid}
   onClick={()=>convert({start:Number(start),seconds:Number(seconds),language})}>{track.readOnly?'Preview sample OCR':'Convert section to SRT'}</button>
 </details>
}

export function LocalSubtitles({id,csrf}:{id:string;csrf:string}){
 const [translate,toggleTranslation]=useState(false);
 const [videos,list]=useState<Row[]>([]),[files,sidecars]=useState<Row[]>([]),[tracks,show]=useState<Row[]>([]);
 const [current,pick]=useState(''),[status,say]=useState(''),[busy,wait]=useState(false);
 const [sample,preview]=useState<{index:number;text:string;export?:Row}>();
 const [offset,page]=useState(0),[more,next]=useState(false);
 const [nextScan,advance]=useState<{offset:number;upgrade:boolean}>();
 function queue(upgrade:boolean,offset=0){return run(async()=>{
   const report=await api(root+'scan',undefined,{csrf,body:{offset,upgrade}});
   advance(report.hasMore?{offset:report.nextOffset,upgrade}:undefined);
   say(report.queued+' queued · '+report.existing+' already present');
 })}
 const [policy,configure]=useState<Row>(),[languages,codes]=useState<Record<string,string>>({});
 function loadPolicy(){return run(async()=>{
   const [settings,rule]=await Promise.all([api('admin/subtitles/settings'),api(root+'preferences')]);
   codes(settings.languagesAvailable);configure(rule);
 })}
 function savePolicy(inherit=false){return run(async()=>{
   if(!policy)return;
   const {enabled,forced,hearing,languages,skipMatchingAudio}=policy;
   const result=await api(root+'preferences',undefined,{csrf,body:inherit?{inherit:true}:{enabled,forced,bothTracks:!!policy.bothTracks,hearing,languages,skipMatchingAudio:!!skipMatchingAudio}});
   configure(undefined);say(result.message);
 })}
 const root='admin/catalog/'+id+'/subtitles/';
 async function run(work:()=>Promise<void>){
   wait(true);say('');
   try{await work()}catch(e){say(e instanceof Error?e.message:'Could not inspect subtitles.')}finally{wait(false)}
 }
 function scan(n:number){return run(async()=>{
   const [local,embedded]=await Promise.all([api(root+'local?offset='+n),api(root+'embedded?offset='+n)]);
   preview(undefined);pick('');show([]);page(n);next(!!(embedded.hasMore||local.hasMore));
   list(rows(embedded.items));sidecars(rows(local.items));
   say(rows(embedded.items).length+' video files · '+rows(local.items).length+' local subtitle files on this page');
 })}
 function inspect(video:string,track?:number,peek=false,ocr?:Row){return run(async()=>{
   preview(undefined);
   const result=await api(root+'embedded',undefined,{csrf,body:{video,offset,track,ocr,...(peek?{preview:true}:{})}});
   if((peek||ocr)&&track!==undefined){preview({index:track,text:result.sample??result.content.slice(0,480),export:ocr&&result.content?result:undefined});return}
   if(track===undefined){pick(video);show(rows(result.tracks));say(rows(result.tracks).length+' embedded tracks');return}
   saveSrt(result);
 })}
 return <section className="glass-panel rounded-2xl p-5 mt-5 space-y-3">
  <h2 className="text-lg font-semibold">Subtitles</h2>
  <p className="text-sm text-on-surface-variant">Find local subtitles and export embedded text tracks without an API key. Your video stays unchanged.</p>
  <fieldset disabled={busy} className="space-y-3 break-words">
  <button className="text-primary" onClick={()=>scan(0)}>Find subtitles</button>
  <div className="flex flex-wrap gap-4 text-primary">
   <button onClick={()=>queue(false)}>Search for missing subtitles</button>
   <button onClick={()=>queue(true)}>Find alternate subtitles</button>
   {nextScan&&<button onClick={()=>queue(nextScan.upgrade,nextScan.offset)}>Check next files</button>}
   <a className="underline" href="/settings?tab=system&panel=subtitles">Review subtitle queue</a>
  </div>
  <button className="text-primary" onClick={loadPolicy}>Subtitle preferences for this title</button>
  <div><button className="text-primary" aria-expanded={translate} onClick={()=>toggleTranslation(!translate)}>{translate?'Close translation':'Translate an SRT excerpt'}</button>
  {translate&&<Suspense fallback={null}><TranslateCaptions key={id} csrf={csrf} save={saveSrt}/></Suspense>}</div>
  {policy&&<div className="space-y-3">
   <p>{policy.overridden?'Custom settings for this title':'Using library and server settings'}</p>
   <TrackMode value={policy} update={configure}/>
   {Object.entries({enabled:'Find subtitles',skipMatchingAudio:'Skip matching audio'}).map(([key,label])=><label key={key} className="block">
     <input type="checkbox" checked={!!policy[key]} onChange={e=>configure({...policy,[key]:e.target.checked})}/> {label}
   </label>)}
   <label className="block">Hearing impaired <select className="bg-surface p-2" value={policy.hearing} onChange={e=>configure({...policy,hearing:e.target.value})}>{['prefer','any','exclude'].map(k=><option key={k}>{k}</option>)}</select></label>
   <label>Languages for this title<select className="bg-surface block w-full p-2" multiple size={6} value={policy.languages}
    onChange={e=>configure({...policy,languages:Array.from(e.target.selectedOptions,o=>o.value)})}>
    {Object.entries(languages).map(([code,n])=><option value={code} key={code}>{n} ({code})</option>)}
   </select></label>
   <div className="flex flex-wrap gap-4 text-primary">
    <button disabled={!policy.languages.length||policy.languages.length>5} onClick={()=>savePolicy()}>Save for this title</button>
    {policy.overridden&&<button onClick={()=>savePolicy(true)}>Use library defaults</button>}
    <button onClick={()=>configure(undefined)}>Cancel</button>
   </div>
  </div>}
  <p role="status">{busy?'Checking files…':status}</p>
  {files.map(f=><div key={f.id}>{f.name}</div>)}
  {videos.map(v=><div key={v.id}><button className="text-primary text-left" onClick={()=>inspect(v.id)}>{v.name} · Inspect tracks</button>
  {current===v.id&&<Suspense fallback={null}><SpeechClip root={root} video={v.id} csrf={csrf} offset={offset} save={saveSrt}/></Suspense>}
  {current===v.id&&tracks.some(t=>t.forced||t.commentary)&&<p className="mt-2 text-sm text-on-surface-variant">Forced and commentary tracks do not count as full dialogue. Preview captions to check coverage.</p>}
  {current===v.id&&tracks.map(t=><div key={t.index} className="mt-2 rounded-xl border border-outline-variant/40 p-3 text-sm">
   <div className="flex flex-wrap items-center gap-3">
    <strong>Track {t.index} · {t.language||'Unknown language'}</strong>
    <span>{[t.codec,t.commentary?'Commentary':'',t.forced?'Forced':'',t.hearingImpaired?'SDH':''].filter(Boolean).join(' · ')}</span>
    {t.exportable?<div className="flex flex-wrap gap-3 text-primary">
     <button onClick={()=>sample?.index===t.index?preview(undefined):inspect(v.id,t.index,true)}>{sample?.index===t.index?'Hide preview':'Preview captions'}</button>
     {!t.readOnly&&<button onClick={()=>inspect(v.id,t.index)}>Download SRT</button>}
    </div>:<ImageCaptions track={t} clear={()=>preview(undefined)} convert={options=>inspect(v.id,t.index,false,options)}/>}
   </div>
   {sample&&sample.index===t.index&&sample.export&&<button className="mt-3 text-primary" onClick={()=>saveSrt(sample.export!)}>Download converted SRT · {sample.export.filename}</button>}
   {sample&&sample.index===t.index&&<pre className="mt-2 whitespace-pre-wrap [overflow-wrap:anywhere]" role="status">{sample.text}</pre>}
  </div>)}</div>)}
  {offset>0&&<button onClick={()=>scan(offset-20)}>Previous files</button>} {more&&<button onClick={()=>scan(offset+20)}>Next files</button>}
  </fieldset></section>
}
