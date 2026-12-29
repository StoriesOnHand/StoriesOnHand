import {useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

export function LocalSubtitles({id,csrf}:{id:string;csrf:string}){
 const [videos,list]=useState<Row[]>([]),[files,sidecars]=useState<Row[]>([]),[tracks,show]=useState<Row[]>([]);
 const [current,pick]=useState(''),[status,say]=useState(''),[busy,wait]=useState(false);
 const [offset,page]=useState(0),[more,next]=useState(false);
 const root='admin/catalog/'+id+'/subtitles/';
 async function run(work:()=>Promise<void>){
   wait(true);say('');
   try{await work()}catch(e){say(e instanceof Error?e.message:'Could not inspect subtitles.')}finally{wait(false)}
 }
 function scan(n:number){return run(async()=>{
   const [local,embedded]=await Promise.all([api(root+'local?offset='+n),api(root+'embedded?offset='+n)]);
   pick('');show([]);page(n);next(!!(embedded.hasMore||local.hasMore));
   list(rows(embedded.items));sidecars(rows(local.items));
   say(rows(embedded.items).length+' video files · '+rows(local.items).length+' local subtitle files on this page');
 })}
 function inspect(video:string,track?:number){return run(async()=>{
   const result=await api(root+'embedded',undefined,{csrf,body:{video,offset,track}});
   if(track===undefined){pick(video);show(rows(result.tracks));say(rows(result.tracks).length+' embedded tracks');return}
   const link=document.createElement('a');
   link.href=URL.createObjectURL(new Blob([result.content],{type:'application/x-subrip'}));
   link.download=result.filename;link.click();setTimeout(()=>URL.revokeObjectURL(link.href),60000);
 })}
 return <section className="glass-panel rounded-2xl p-5 mt-5 space-y-3">
  <h2 className="text-lg font-semibold">Subtitles</h2>
  <p className="text-sm text-on-surface-variant">Find local subtitles and export embedded text tracks without an API key. Your video stays unchanged.</p>
  <fieldset disabled={busy} className="space-y-3 break-words">
  <button className="text-primary" onClick={()=>scan(0)}>Find subtitles</button>
  <p role="status">{busy?'Checking files…':status}</p>
  {files.map(f=><div key={f.id}>{f.name}</div>)}
  {videos.map(v=><div key={v.id}><button className="text-primary text-left" onClick={()=>inspect(v.id)}>{v.name} · Inspect tracks</button>
  {current===v.id&&tracks.map(t=><p key={t.index}>{t.language} · {t.codec} {t.forced?'· Forced':''} {t.hearingImpaired?'· SDH':''} {t.exportable?<button className="text-primary" onClick={()=>inspect(v.id,t.index)}>Download SRT</button>:'Image track'}</p>)}</div>)}
  {offset>0&&<button onClick={()=>scan(offset-20)}>Previous files</button>} {more&&<button onClick={()=>scan(offset+20)}>Next files</button>}
  </fieldset></section>
}
