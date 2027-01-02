import {LoaderCircle} from 'lucide-react';
import type {HouseholdRequest} from '../types/glassarr';

export function RequestActivity({req,stale}:{req:HouseholdRequest;stale?:boolean}) {
  if(!req.searchingCount && !req.queuedCount && !req.transfers.length)return null;
  return <>
    {stale ? <span className="text-xs text-amber-300">Last known activity · refresh failed</span> : <>
      {!!req.searchingCount && <div className="flex items-center gap-2 text-sm text-primary">
        <LoaderCircle className="size-4 motion-safe:animate-spin" aria-hidden="true"/>
        Searching indexers now{req.searchingCount>1?' · '+req.searchingCount+' jobs':''}
      </div>}
      {!!req.queuedCount && <div className="text-xs text-on-surface-variant">{req.queuedCount} queued · requests take turns</div>}
    </>}
    {req.transfers.map(tr => (
      <div key={tr.id} className="max-w-lg pt-1">
        <div className="flex flex-wrap gap-x-2 justify-between text-[11px] font-mono text-primary mb-1">
          <span>{tr.subtitle} · {tr.client}</span>
          <span>{tr.progress == null ? 'Downloading' : `${tr.progress}%`} · {tr.eta==='ETA unknown' ? 'ETA unknown' : 'ETA '+tr.eta}</span>
        </div>
        <div role="progressbar" aria-label={req.title+' · '+tr.subtitle} aria-valuenow={tr.progress}
          className="h-2 rounded-full bg-surface-container-highest overflow-hidden">
          {tr.progress!=null && <div className="h-full rounded-full bg-primary" style={{width:tr.progress+'%'}}/>}
        </div>
      </div>
    ))}
  </>;
}
