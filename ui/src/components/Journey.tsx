import type {HouseholdRequest} from '../types/glassarr';
import {Check, AlertTriangle, Copy} from 'lucide-react';
import {useState} from 'react';

const stages=['Requested','Approved','Downloading','Importing','Available'];
export function Journey({item:r}:{item:HouseholdRequest}){
 const [feedback,set]=useState('');
 const phase=r.phase||r.status;
 const blocked=r.canRetryImport||['failed','attention','blocked','declined','uncertain'].includes(phase);
 const position=r.transfers.length?2:r.status==='ready'?4:r.canRetryImport||phase==='importing'?3:
  ['pending','saved','declined'].includes(phase)?0:r.status==='downloading'?2:1;
 return <div className="journey">
  <ol aria-label="Request progress">{stages.map((stage,i)=><li key={stage}
   aria-current={i===position?'step':undefined}
   className={i===position&&blocked?'problem':i===4&&position===4?'complete':i<position?'done':''}>
   <i>{i===position&&blocked?<AlertTriangle size={13}/>:i<position||i===4&&position===4?<Check size={12}/>:null}</i><span>{stage}</span>
  </li>)}</ol>
  {r.issueCode&&<button type="button" onClick={async()=>{try{await navigator.clipboard.writeText(r.issueCode!);set('Copied')}catch{set('Select the code to copy')}}}>
   <code>{r.issueCode}</code> <Copy size={14}/> <span role="status">{feedback||'Copy code'}</span></button>}
 </div>
}
