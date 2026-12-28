'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const {test}=require('node:test');
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b;});return {promise,resolve,reject};}
const source=fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/app.js'),'utf8');
const section=source.slice(source.indexOf('let recycleGeneration=0;'),source.indexOf('async function personalSettings'));
function fixture(api){
 const nodes=new Map(),listeners={},state={view:'recycle-bin',authEpoch:1,renderId:1,user:{id:1}},toasts=[];let timers=0;
 const node=key=>{if(!nodes.has(key))nodes.set(key,{innerHTML:'',textContent:'',isConnected:true,disabled:false,open:true});return nodes.get(key);};
 const context={state,$:node,api,settingsPage:(a,b,body)=>body,escape:String,icon:()=>'',Map,Date,Number,Array,Promise,setTimeout:()=>{timers++;},document:{addEventListener:(type,fn)=>(listeners[type]??=[]).push(fn)},toast:value=>toasts.push(value),sectionError:(target,error)=>target.textContent=error.message,dialogVersion:1,beginDialog(){}};
 vm.createContext(context);vm.runInContext(section+';this.mount=recycleSettings;',context);
 return {state,node,context,listeners,toasts,timers:()=>timers,start:()=>context.mount(node('#main'),1)};
}
const data=title=>({retentionDays:7,hasMore:false,items:title?[{id:'a'.repeat(32),title,catalogId:1,state:'recycled',deletedAt:0,expiresAt:86400,fileCount:1,bytes:1024}]:[]});
test('recycle retention offers immediate deletion and every whole day through thirty',async()=>{
 const f=fixture(async()=>data());await f.start();const html=f.node('#recycle-content').innerHTML;
 assert.equal((html.match(/<option value=/g)||[]).length,31);assert.match(html,/Delete immediately \(no restore\)/);assert.match(html,/value="30"/);assert.match(html,/Shortening retention/);
});
test('recycle list rejects late private rows and errors after account switch',async()=>{
 for(const fail of [false,true]){
  const pending=deferred(),f=fixture(()=>pending.promise),loading=f.start();f.state.authEpoch++;f.state.user={id:2};
  if(fail)pending.reject(new Error('Old private issue'));else pending.resolve(data('Old private title'));
  await loading;assert.equal(f.node('#recycle-content').innerHTML,'');assert.equal(f.node('#recycle-content').textContent,'');
 }
});
test('overlapping recycle refresh ignores the older result',async()=>{
 const old=deferred(),fresh=deferred();let count=0;const f=fixture(()=>++count===1?old.promise:fresh.promise);
 const first=f.start(),second=f.start();fresh.resolve(data('Newest title'));await second;old.resolve(data('Old title'));await first;
 assert.match(f.node('#recycle-content').innerHTML,/Newest title/);assert.doesNotMatch(f.node('#recycle-content').innerHTML,/Old title/);
});
function form(id){
 const status={textContent:''},button={disabled:false};
 return {id,isConnected:true,dataset:{identity:'a'.repeat(32),operation:'restore',title:'Fictional title'},elements:{retentionDays:{value:'30'},confirmation:{value:'Fictional title'}},matches:value=>value.includes('#'+id),querySelector:value=>value.includes('submit')?button:status,status,button};
}
test('late recycle policy save cannot replace the next account page',async()=>{
 const pending=deferred(),f=fixture(()=>pending.promise),target=form('recycle-policy-form');
 const saving=f.listeners.submit[0]({target,preventDefault(){}});f.state.authEpoch++;f.state.user={id:2};pending.resolve({message:'Saved'});await saving;
 assert.deepEqual(f.toasts,[]);assert.equal(f.node('#main').innerHTML,'');assert.equal(target.status.textContent,'');
});
test('late restore submission cannot start polling for a different account',async()=>{
 const pending=deferred(),f=fixture(()=>pending.promise),target=form('recycle-action-form');
 const saving=f.listeners.submit[0]({target,preventDefault(){}});f.state.authEpoch++;f.state.user={id:2};pending.resolve({taskId:'b'.repeat(32)});await saving;
 assert.equal(f.timers(),0);assert.equal(target.status.textContent,'');assert.deepEqual(f.toasts,[]);
});
