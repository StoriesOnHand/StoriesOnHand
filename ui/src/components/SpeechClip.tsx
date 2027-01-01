import {useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

type ClipProps={root:string;csrf:string;video:string;offset:number;save:(result:Row)=>void};
export default function SpeechClip(props:ClipProps){
 return <ClipForm key={JSON.stringify([props.root,props.video,props.offset])} {...props}/>;
}
function ClipForm({root,csrf,video,offset,save}:ClipProps){
 const [info,setInfo]=useState<Row>(),[result,setResult]=useState<Row>();
 const [busy,setBusy]=useState(false),[message,say]=useState('');
 const [track,pick]=useState(''),[start,from]=useState('0'),[seconds,length]=useState('30'),[language,choose]=useState('');
 const [approved,approve]=useState(false);
 function reset(){approve(false);setResult(undefined);say('')}
 const valid=info?.connection && rows(info.tracks).some(t=>String(t.index)===track)
   && /^\d+$/.test(start)&&Number(start)<43200&&/^\d+$/.test(seconds)&&Number(seconds)>=1&&Number(seconds)<=120
   && /^(?:[a-z]{2})?$/.test(language);
 async function review(send:boolean){
   if(busy||(send&&(!valid||!approved)))return;
   reset();setBusy(true);
   try{
     const body={video,offset,...(send?{track:Number(track),start:Number(start),seconds:Number(seconds),language,connection:info?.connection}:{})};
     const reply=await api(root+'speech',undefined,{csrf,body});
     if(reply.configured===false){setInfo(undefined);say('Set up speech transcription in Connections first.')}
     else if(send)setResult(reply);
     else if(!rows(reply.tracks).length)say('No audio tracks found.');
     else setInfo(reply);
   }catch{setInfo(undefined);pick('');say('Could not process the clip. Check the speech connection and inspect audio again.')}
   finally{setBusy(false)}
 }
 const field='block rounded-lg bg-surface p-2 w-full min-w-0';
 return <fieldset disabled={busy} className="my-3 space-y-3 text-sm min-w-0">
   {!info?<button className="text-primary" onClick={()=>review(false)}>Inspect audio for transcription</button>:<>
   <div className="grid gap-3 sm:grid-cols-2">
   <label>Audio track<select value={track} className={field} onChange={e=>{reset();pick(e.target.value)}}>
    <option value="">Choose audio</option>
    {rows(info.tracks).map(t=><option key={t.index} value={t.index}>{t.index} · {t.language||'Unknown'} {t.commentary?'· Commentary':''}</option>)}
   </select></label>
   <label>Spoken language (optional)<input className={field} placeholder="Auto or code like en" maxLength={2} value={language} onChange={e=>{reset();choose(e.target.value.toLowerCase())}}/></label>
   <label>Start in seconds (0–43199)<input className={field} inputMode="numeric" value={start} onChange={e=>{reset();from(e.target.value)}}/></label>
   <label>Clip length (1–120 seconds)<input className={field} inputMode="numeric" value={seconds} onChange={e=>{reset();length(e.target.value)}}/></label>
   </div>
   {valid&&<p className="text-on-surface-variant">Track {track} · {Number(start)}–{Number(start)+Number(seconds)} seconds · {language||'Detect language'}</p>}
   <label className="block"><input type="checkbox" disabled={!valid} checked={approved} onChange={e=>approve(e.target.checked)}/> {info.demo?'Simulate sending fictional audio. No upload.':'Allow this audio clip to be sent to the configured speech provider. Audio may leave your server and charges may apply.'}</label>
   <button className="text-primary disabled:opacity-50" disabled={!valid||!approved} onClick={()=>review(true)}>{info.demo?'Simulate transcription':'Send clip and transcribe'}</button>
   {result&&<><pre className="whitespace-pre-wrap [overflow-wrap:anywhere]">{result.content}</pre>
   {!info.demo&&<button className="text-primary" onClick={()=>save(result)}>Download transcript SRT</button>}</>}
   </>}
   <p role="status">{busy?'Processing audio…':message}</p>
 </fieldset>
}
