import {useState} from 'react';
import {CheckCircle2, LoaderCircle, XCircle} from 'lucide-react';
import type {Row} from '../hub';

export type IndexerAction=(path:string,body:Row,inline?:AbortSignal)=>Promise<Row>;

export function useIndexerTest(act:IndexerAction){
 const [result,set]=useState<{name:string;state:'testing'|'passed'|'failed';message:string}>();
 async function run(path:string,body:Row){
  const name=body.name?.trim()||'Indexer';
  set({name,state:'testing',message:''});
  const controller=new AbortController();
  const timer=window.setTimeout(()=>controller.abort(),75000);
  try{
   const r=await act(path,body,controller.signal);
   if(r.ok===true)set({name,state:'passed',message:r.simulated?'Demo simulation. No provider was contacted.':'Test only. Settings were not saved.'});
   else set({name,state:'failed',message:r.message||'No confirmation received. Try again.'});
  }catch(e){
   const message=controller.signal.aborted?'Timed out. Check the endpoint and try again.':
    e instanceof TypeError||e instanceof SyntaxError?'Could not reach the server or read its response. Try again.':
    e instanceof Error?e.message:'Could not complete the test.';
   set({name,state:'failed',message});
  }finally{clearTimeout(timer)}
 }
 const pending=result?.state==='testing';
 const failed=result?.state==='failed';
 const Icon=pending?LoaderCircle:failed?XCircle:CheckCircle2;
 const feedback=<div role="status" aria-live="polite" aria-atomic="true">
  {result&&<div className={'indexer-result '+result.state}>
   <Icon size={18} aria-hidden="true" className={pending?'motion-safe:animate-spin':''}/>
   <div><strong>{pending?'Testing…':failed?'Test failed':'Test passed'} · {result.name}</strong>
    {result.message&&<div>{result.message}</div>}</div>
  </div>}
 </div>;
 return {run,feedback,pending,clear:()=>set(undefined)};
}
