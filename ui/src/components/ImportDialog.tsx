import {useEffect, useRef, useState} from 'react';
import {api} from '../api';
import {rows, type Row} from '../hub';
import {FocusDialog} from './FocusDialog';

type Props={title:string; demo:boolean; close:()=>void; save:(path:string)=>Promise<boolean>};

export function ImportDialog({title,demo,close,save}:Props) {
  const [path,go]=useState('');
  const [page,turn]=useState(1);
  const [revision,retry]=useState(0);
  const [folder,show]=useState<Row>();
  const [error,fail]=useState(false);
  const [failed,setFailed]=useState(false);
  const [saving,setSaving]=useState(false);
  const cancel=useRef<HTMLButtonElement>(null);
  useEffect(()=>{
    const controller=new AbortController();
    api('admin/manual-import?mount=downloads&path='+encodeURIComponent(path)+'&page='+page,controller.signal)
      .then(result=>{if(!controller.signal.aborted)show(result)})
      .catch(()=>{if(!controller.signal.aborted)fail(true)});
    return ()=>controller.abort();
  },[path,page,revision]);

  function browse(next:string,target=1) {
    cancel.current?.focus();
    fail(false);setFailed(false);show(undefined);
    turn(target);
    if(next===path)retry(n=>n+1);
    else go(next);
  }

  async function select(entry:Row) {
    if(entry.type==='folder')return browse(entry.path);
    if(entry.type!=='file'||demo||folder?.readOnly||saving||!confirm('Import '+entry.name+' for '+title+'?'))return;
    setSaving(true);
    try{setFailed(!await save(entry.path))}finally{setSaving(false)}
  }

  const button='rounded-xl px-4 py-2 glass-well disabled:opacity-60';
  return <FocusDialog label="Import file" dismiss={()=>{if(!saving)close()}}>
    <div className="fixed inset-0 z-[100] bg-black/60 grid place-items-center p-4">
      <section className="glass-panel rounded-3xl p-6 space-y-3 max-h-[80vh] overflow-y-auto w-full min-w-0 max-w-xl break-words">
        <h2 className="font-display text-lg">Import into {title}</h2>
        {demo&&<p>Practice with sample folders. Files cannot be imported in the demo.</p>}
        <div className="flex flex-wrap gap-2">
          <button ref={cancel} className={button} disabled={saving} onClick={close}>Cancel</button>
          {path&&<button className={button} disabled={saving} onClick={()=>browse(folder?.parent==='.'?'':folder?.parent??'')}>{folder?.parent&&folder.parent!=='.'?'Up a folder':'Downloads'}</button>}
        </div>
        <p role="status">{saving?'Importing…':error?'Could not open this folder.':!folder?'Loading folder…':
          (path||'Downloads')+' · '+(folder.total===1?'1 item':(folder.total??rows(folder.items).length)+' items')}</p>
        {folder&&folder.totalPages>1&&<nav aria-label="Folder pages" className="flex flex-wrap items-center gap-2">
          <button className={button} disabled={saving||folder.page<=1} onClick={()=>browse(path,folder.page-1)}>Previous</button>
          <span>Page {folder.page} of {folder.totalPages}</span>
          <button className={button} disabled={saving||folder.page>=folder.totalPages} onClick={()=>browse(path,folder.page+1)}>Next</button>
        </nav>}
        {failed&&!saving&&<p role="alert">Import was not confirmed. Check the request before trying again.</p>}
        {error&&<button className={button} onClick={()=>browse(path,page)}>Try again</button>}
        {rows(folder?.items).filter(entry=>entry.type==='file'||entry.type==='folder').map(entry=><button key={entry.path} disabled={saving||(entry.type==='file'&&(demo||folder?.readOnly))}
          className="block w-full text-left break-all p-3 rounded-xl glass-well disabled:opacity-60"
          onClick={()=>select(entry)}>{entry.name}{entry.type==='folder'?'/':''}</button>)}
      </section>
    </div>
  </FocusDialog>;
}
