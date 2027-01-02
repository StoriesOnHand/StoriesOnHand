import {useEffect,useRef,useState} from 'react';
import { X } from 'lucide-react';
import {api} from '../api';
import {rows,type Row} from '../hub';

export function RequestDialog({id,title,close,submit,admin,series}:{admin:boolean;series:boolean;id:string;title:string;close:()=>void;submit:(body:Row)=>Promise<boolean>}) {
  const dialog=useRef<HTMLDialogElement>(null);
  const [choices,setChoices]=useState<Row>();
  const [seasons,setSeasons]=useState<number[]>();
  const [scopeMode,mode]=useState<'all'|'season'|'episode'>('all');
  const limited=scopeMode==='season', individual=scopeMode==='episode';
  const [season,setSeason]=useState(1),[page,setPage]=useState(1);
  const [selection,choose]=useState<number[]>([]);
  const [listing,list]=useState<Row>();
  function browse(n:number,p=1){setSeason(n);setPage(p);choose([]);list(undefined)}
  useEffect(()=>{
    if(!individual)return;
    const controller=new AbortController();
    api(`catalog/${id}/episodes?season=${season}&page=${page}`,controller.signal).then(data=>{
      if(controller.signal.aborted)return;
      list(data.season===season&&data.page===page?data:{failed:true});
    }).catch(()=>{if(!controller.signal.aborted)list({failed:true})});
    return ()=>controller.abort();
  },[individual,season,page,id]);
  const [picked,pick]=useState<number[]>([]);
  const [future,follow]=useState(false);
  const [folder,setFolder]=useState('');
  const [profile,setProfile]=useState('');
  const [quality,setQuality]=useState('auto');
  const [manual,setManual]=useState(false);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState('');
  useEffect(()=>{
    const controller=new AbortController();
    dialog.current?.showModal();
    if(series){
      api('catalog/'+id,controller.signal).then(data=>{
        if(controller.signal.aborted)return;
        const listed=rows(data.item?.seasonList).filter(s=>Number.isInteger(s.number)&&s.number>=0&&s.number<=1000&&s.episodeCount>0);
        setSeasons([...new Set<number>(listed.map(s=>s.number))].sort((a,b)=>a-b));
      }).catch(()=>{if(!controller.signal.aborted)setSeasons([])});
    }
    if(!admin)setChoices({});
    else api('request-options?catalogId='+id,controller.signal).then(result=>{
      if(result.canConfigure)setChoices(result);
      else setError('Administrator access is required. Refresh your account.');
    }).catch(e=>{if(!controller.signal.aborted)setError(e.message)});
    return ()=>controller.abort();
  },[id,admin,series]);
  const folders=rows(choices?.folders),profiles=rows(choices?.profiles);
  const automatic=folders.find(f=>f.id===choices?.automaticFolderId);
  const selectedFolder=folder?folders.find(f=>f.id===Number(folder)):automatic;
  const suggested=profiles.find(p=>p.id===(selectedFolder?.profileId??choices?.defaultProfileId));
  const active=profile?profiles.find(p=>p.id===Number(profile)):suggested;
  const select='w-full bg-surface border border-outline-variant/40 rounded-xl p-3 text-base mt-1';
  return <dialog ref={dialog} aria-labelledby="request-dialog-title" onCancel={e=>{e.preventDefault();if(!busy)close()}}
    className="m-auto w-[min(94vw,30rem)] max-h-[90dvh] rounded-3xl bg-surface-container border border-outline-variant/40 text-on-surface p-5 backdrop:bg-black/70">
    <form className="space-y-4 text-sm" onSubmit={async e=>{
      e.preventDefault();
      if(!choices||busy||(series&&!seasons)||(limited&&!picked.length)||(individual&&(!listing||!selection.length)))return;
      setBusy(true);
      const options={...(folder?{folderId:Number(folder)}:{}),...(profile?{profileId:Number(profile)}:{})};
      const scope=individual?{seasonSelection:{seasons:[],episodeSelection:{season,page,numbers:selection}}}:limited?{seasonSelection:{seasons:picked,futureSeasons:future}}:{};
      const ok=await submit(!admin?scope:{...scope,manual,...(quality==='auto'?
        (folder||profile?{options:{...options,useProfileQuality:true}}:{}):{variant:quality,options})});
      if(!ok){setError('Request could not be saved. Check your choices and existing requests.');setBusy(false)}
    }}>
      <div className="flex justify-between items-start gap-2">
        <h2 id="request-dialog-title" className="font-display text-xl font-semibold break-words min-w-0">{title}</h2>
        <button type="button" disabled={busy} aria-label="Cancel request" className="p-1" onClick={close}><X size={20}/></button>
      </div>
      {!choices&&!error&&<p role="status">Checking your library settings…</p>}
      {series&&seasons===undefined&&<p role="status">Checking listed seasons…</p>}
      {series&&seasons&&<fieldset disabled={busy} className="space-y-3">
        <legend className="mb-2 font-semibold">Seasons to request</legend>
        <label className="flex items-center gap-2"><input type="radio" name="scope" checked={scopeMode==='all'} onChange={()=>mode('all')}/>All regular seasons, including future seasons</label>
        {seasons.length>0?<label className="flex items-center gap-2"><input type="radio" name="scope" checked={limited} onChange={()=>mode('season')}/>Choose seasons</label>:
          <p>Season details unavailable. You can request the whole series or cancel and try again later.</p>}
        {seasons.length>0&&<label className="flex items-center gap-2"><input type="radio" name="scope" checked={individual} onChange={()=>{browse(seasons.find(n=>n>0)??seasons[0]);mode('episode')}}/>Choose episodes</label>}
        {individual&&<>
          <select className={select} aria-label="Episode season" value={season} onChange={e=>browse(Number(e.target.value))}>
            {seasons.map(n=><option key={n} value={n}>{n?'Season '+n:'Specials'}</option>)}
          </select>
          <p role="status">{!listing?'Loading episodes…':listing.failed?'Episodes unavailable. Try another season.':'Select up to 50 episodes on this page. Changing page or season clears your selection.'}</p>
          <div className="max-h-60 overflow-auto">{rows(listing?.items).filter(ep=>ep.season===season&&Number.isInteger(ep.number)&&ep.number>0).map(ep=>{
            const label=ep.inLibrary?'In library':ep.requestedByYou?'Requested':'';
            const selected=selection.includes(ep.number);
            return <label key={ep.number} className="flex gap-3 items-center py-3 border-b border-white/10">
              <input type="checkbox" disabled={!!label||(!selected&&selection.length>=50)} checked={selected}
                onChange={e=>choose(e.target.checked?[...selection,ep.number]:selection.filter(n=>n!==ep.number))}/>
              <span className="grow">E{ep.number} · {ep.name||'Episode'}</span><small>{label}</small>
            </label>
          })}</div>
          {page>1&&<button type="button" onClick={()=>browse(season,page-1)}>Previous episodes</button>}
          {listing?.hasMore&&page<200&&<button type="button" onClick={()=>browse(season,page+1)}>Next episodes</button>}
        </>}
        {limited&&<>
          <div className="grid grid-cols-2 max-h-44 overflow-auto gap-2">
           {seasons.map(n=><label key={n} className="flex items-center gap-2 rounded-xl bg-surface p-3">
            <input type="checkbox" checked={picked.includes(n)} onChange={e=>pick(e.target.checked?[...picked,n].sort((a,b)=>a-b):picked.filter(v=>v!==n))}/>
            {n===0?'Specials':'Season '+n}
           </label>)}
          </div>
          <label className="flex items-center gap-2"><input type="checkbox" checked={future} onChange={e=>follow(e.target.checked)}/>Also follow new seasons after season {seasons[seasons.length-1]}</label>
          {!picked.length&&<p>Select at least one season.</p>}
        </>}
      </fieldset>}
      {choices&&admin&&<>
        <label className="block">Destination
          <select className={select} value={folder} onChange={e=>setFolder(e.target.value)}>
            <option value="">Automatic · {automatic?.name||'Resolve at import'}</option>
            {folders.map(f=><option key={f.id} value={f.id}>{f.name}</option>)}
          </select>
        </label>
        <label className="block">Quality profile
          <select className={select} value={profile} onChange={e=>setProfile(e.target.value)}>
            <option value="">Automatic · {suggested?.name||'Library default'}</option>
            {profiles.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
        <fieldset>
          <legend className="mb-2">Resolution</legend>
          <div className="flex gap-2">{[['auto','Auto'],['standard','HD'],['4k','4K']].map(([value,label])=>
            <button key={value} type="button" aria-pressed={quality===value}
              onClick={()=>setQuality(value)} className={'flex-1 px-3 py-2.5 rounded-xl disabled:opacity-40 '+(quality===value?'bg-primary text-on-primary':'bg-surface')}>{label}</button>)}</div>
          <p className="mt-2 text-xs text-on-surface-variant">{quality==='auto'?
            active?.preferred?`Prefers ${active.preferred}p. Allowed: ${(active.resolutions||[]).map((r:number)=>r+'p').join(', ')}`:'Use your default profile.':
            (quality==='4k'?'2160p only.':'Up to 1080p.')}</p>
        </fieldset>
        <label className="flex items-center gap-3 py-1"><input type="checkbox" checked={manual} onChange={e=>setManual(e.target.checked)}/>Choose the release myself</label>
      </>}
      {error&&<p role="alert" className="text-error">{error}</p>}
      <button disabled={!choices||busy||(series&&!seasons)||(limited&&!picked.length)||(individual&&(!listing||!selection.length))} className="w-full rounded-xl p-3 bg-primary text-on-primary font-semibold disabled:opacity-50">{busy?'Saving…':manual?'Save for manual selection':individual?'Request '+selection.length+' episode'+(selection.length===1?'':'s'):'Request title'}</button>
    </form>
  </dialog>
}
