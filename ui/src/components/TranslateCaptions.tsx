import {useState} from 'react';
import {api} from '../api';
import {rows,type Row} from '../hub';

import {parseSrt} from '../srt.ts';

export default function TranslateCaptions({csrf,save}:{csrf:string;save:(value:Row)=>void}){
 const [info,setInfo]=useState<Row>(),[source,from]=useState(''),[target,to]=useState('');
 const [raw,edit]=useState(''),[output,show]=useState(''),[allowed,approve]=useState(false);
 const [busy,wait]=useState(false),[notice,say]=useState('');
 const languages=rows(info?.languages),pair=languages.find(l=>l.code===source);
 const targets=languages.filter(l=>l.code!==source&&(!pair?.targets||pair.targets.includes(l.code)));
 const cues=parseSrt(raw);
 const ready=!!info?.connection&&!!pair&&targets.some(l=>l.code===target)&&cues.length>0;
 function reset(){approve(false);show('');say('')}
 async function load(){
   wait(true);reset();from('');to('');
   try{
     const settings=await api('admin/subtitles/translation');
     if(!settings.configured){say('Set up LibreTranslate in Connections first.');return}
     setInfo(settings);
     if(settings.demo)edit('1\n00:00:01,000 --> 00:00:03,000\nThe lighthouse is still on.');
   }catch{say('Could not load languages. Check LibreTranslate in Connections.')}
   finally{wait(false)}
 }
 async function translate(){
   if(!ready||!allowed||busy)return;
   wait(true);reset();
   try{
     const result=await api('admin/subtitles/translation',undefined,{csrf,body:{
       connection:info?.connection,source,target,cues:cues.map(c=>c.text)
     }});
     if(result.cues?.length!==cues.length)throw Error();
     show(cues.map((c,i)=>[i+1,c.time,result.cues[i]].join('\n')).join('\n\n')+'\n');
   }catch{setInfo(undefined);say('Translation failed. Reopen the language list and check your connection.')}
   finally{wait(false)}
 }
 const options=(list:Row[])=>list.map(l=><option key={l.code} value={l.code}>{l.name}</option>);
 return <fieldset disabled={busy} className="space-y-3 min-w-0 text-sm">
 {!info?<button className="text-primary" onClick={load}>Load translation languages</button>:<>
 <p>Paste up to 48 numbered SRT cues with timestamps. Limit 4,500 text characters, 3,000 per cue. Times stay in your browser. Formatting is removed before translation.</p>
 <textarea aria-label="SRT excerpt" className="w-full rounded-lg bg-surface p-2" rows={5} value={raw} maxLength={12000} readOnly={!!info.demo} onChange={e=>{reset();edit(e.target.value)}}/>
 {raw&&!cues.length&&<p>Check the timestamp format (00:00:01,000 --&gt; 00:00:03,000), cue order, formatting, blank lines and size limits.</p>}
 <div className="flex flex-wrap gap-3">
 <label className="min-w-0">From<select className="block max-w-full bg-surface p-2" value={source} onChange={e=>{reset();from(e.target.value);to('')}}><option value="">Original language</option>{options(languages)}</select></label>
 <label className="min-w-0">To<select className="block max-w-full bg-surface p-2" disabled={!pair} value={target} onChange={e=>{reset();to(e.target.value)}}><option value="">Translation language</option>{options(targets)}</select></label>
 </div>
 <label className="block"><input type="checkbox" checked={allowed} disabled={!ready} onChange={e=>approve(e.target.checked)}/> {info.demo?'Simulate translation without sending text':"Send this caption text to your configured LibreTranslate service. It may leave your server."}</label>
 <button className="text-primary disabled:opacity-50" disabled={!ready||!allowed} onClick={translate}>Preview translation</button>
 {output&&<><pre className="whitespace-pre-wrap [overflow-wrap:anywhere]">{output}</pre>
 {!info.demo&&<button className="text-primary" onClick={()=>save({content:output,filename:'translation.'+target+'.srt'})}>Download translated SRT</button>}</>}
 </>}
 <p role="status">{busy?'Working…':notice}</p>
 </fieldset>
}
