import {useEffect,useState} from 'react';
import {Newspaper,ChevronDown} from 'lucide-react';
import {api} from '../api';
import {rows,type Row} from '../hub';

function Notes({release}:{release:Row}){
 // Builds 1.0.1 through 1.0.12 shipped without individual GitHub tags.
 const [major,minor,patch]=String(release.version).split('.').map(Number);
 const published=/^\d+\.\d+\.\d+$/.test(release.version) &&
   (major>1 || (major===1 && (minor>0 || patch===0 || patch>=13)));
 return <><ul className="mt-3 space-y-2 list-disc pl-5 marker:text-primary text-sm leading-relaxed">
   {release.changes.map((change:string,i:number)=><li key={i}>{change}</li>)}
 </ul>
 {published&&<a className="inline-block mt-4 text-sm text-primary underline underline-offset-4" target="_blank" rel="noopener noreferrer"
   href={`https://github.com/StoriesOnHand/StoriesOnHand/releases/tag/v${release.version}`}>Full release notes for {release.version} on GitHub ↗</a>}</>
}
function stamp(r:Row){
 return <time dateTime={r.date} className="text-xs text-on-surface-variant">{new Date(r.date+'T12:00:00Z').toLocaleDateString(undefined,{dateStyle:'medium',timeZone:'UTC'})}</time>
}
export function ReleaseHistory(){
 const [data,set]=useState<Row>(),[query,find]=useState(''),[limit,more]=useState(8);
 const [revision,retry]=useState(0),[error,fail]=useState(false);
 useEffect(()=>{
   const c=new AbortController();
   fail(false);
   api('updates',c.signal).then(r=>{if(!c.signal.aborted)set(r)}).catch(()=>{if(!c.signal.aborted)fail(true)});
   return ()=>c.abort();
 },[revision]);
 if(error)return <p role="alert">Couldn’t load release notes. <button className="text-primary" onClick={()=>retry(n=>n+1)}>Try again</button></p>;
 if(!data)return <p role="status">Loading release notes…</p>;
 const history=rows(data.history),current=history.find(r=>r.version===data.installed);
 const needle=query.trim().toLowerCase().replace(/^v(?=\d)/,'');
 const older=history.filter(r=>r!==current&&[r.version,r.date,r.title,...r.changes].join(' ').toLowerCase().includes(needle));
 return <section className="space-y-6 max-w-4xl" aria-label="Release notes">
   <article className="glass-panel rounded-2xl p-5 sm:p-7 border border-primary/25">
    <div className="flex items-center gap-2 text-primary text-sm"><Newspaper size={18}/> What’s New</div>
    <div className="flex flex-wrap items-center gap-3 mt-3">
     <h2 className="font-display text-2xl font-semibold">Version {data.installed}</h2>
     <span className="text-xs text-primary rounded-full px-3 py-1 bg-primary/10">Installed</span>
     {current&&stamp(current)}
    </div>
    {current?.title&&<h3 className="mt-4 text-base font-semibold">{current.title}</h3>}
    {current?<Notes release={current}/>:<p>There are no bundled notes for this build.</p>}
   </article>
   {!!older.length||query||history.length>1?<div>
    <div className="flex flex-wrap gap-3 justify-between items-center mb-3">
     <h3 className="font-display font-semibold text-lg">Earlier updates</h3>
     <input type="search" value={query} onChange={e=>{find(e.target.value);more(8)}} placeholder="Search version or feature" aria-label="Search earlier updates" className="rounded-xl p-3 text-sm glass-well w-full sm:w-64"/>
    </div>
    {!older.length&&<p>No matching earlier updates.</p>}
    {older.slice(0,limit).map(r=><details key={r.version} className="group border-b border-white/10 py-4">
     <summary className="flex gap-3 items-center cursor-pointer flex-wrap">
      <span className="min-w-0 flex-1"><span className="flex items-baseline gap-3 mb-1"><strong>{r.version}</strong>{stamp(r)}</span>
       <span className="block truncate text-sm text-on-surface-variant group-open:hidden">{r.title||r.changes[0]}</span></span>
      {r.severity!=='normal'&&<span className="text-tertiary text-xs">{r.severity}</span>}
      <ChevronDown size={16} className="ml-auto group-open:rotate-180"/>
     </summary>
     <Notes release={r}/>
    </details>)}
    {older.length>limit&&<button className="text-primary py-4" onClick={()=>more(limit+8)}>Show older updates</button>}
   </div>:null}
 </section>
}
