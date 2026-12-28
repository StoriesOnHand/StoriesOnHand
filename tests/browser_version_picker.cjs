'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const {test}=require('node:test');
const source=fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/app.js'),'utf8');
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b;});return {promise,resolve,reject};}
function fixture(api){
 const nodes=new Map(),rendered=[],state={authEpoch:1,user:{id:1,admin:false}};
 const dialog={open:true,className:'title-view',scrollTop:0,showModal(){this.open=true;},close(){this.open=false;},classList:{toggle(name,on){dialog.className=on?name:'';}}};
 nodes.set('#detail-dialog',dialog);nodes.set('#dialog-back',{hidden:true});
 const content={_html:'<section>Fictional title details</section>',get innerHTML(){return this._html;},set innerHTML(html){
  this._html=html;
  for(const key of ['#detail-content .release-picker','#release-job','#search-releases','#release-results','#release-filter']){if(nodes.get(key))nodes.get(key).isConnected=false;nodes.delete(key);}
  if(html.includes('release-picker'))nodes.set('#detail-content .release-picker',{isConnected:true});
  if(html.includes('id="release-results"'))for(const key of ['#release-job','#search-releases','#release-results','#release-filter'])nodes.set(key,{isConnected:true,innerHTML:'',textContent:'',insertAdjacentHTML(){}});
 }};nodes.set('#detail-content',content);
 const context={state,dialogVersion:0,dialogStack:[],lastTitle:null,$:s=>nodes.get(s)||null,api,icon:()=>'',escape:String,requestStates:{waiting:'Waiting'},sectionError:(node,error)=>{node.innerHTML=error.message;},renderReleases:items=>{state.releaseItems=items;rendered.push(items);}};
 vm.createContext(context);
 vm.runInContext(source.slice(source.indexOf('function beginDialog('),source.indexOf('\nfunction updateCarousel('))+source.slice(source.indexOf('let releaseLoad='),source.indexOf('\nfunction renderReleases('))+';this.show=showReleases;this.search=searchVersions;this.back=backInDialog;',context);
 return {context,state,dialog,content,nodes,rendered,show:context.show,search:context.search};
}
function data(id,items=[{title:'Fictional copy',assessment:{eligible:true,identityMatches:true,selectable:true}}]){return {selectedJob:id,jobs:[{id:10,unit_key:'title',state:'waiting'},{id:20,unit_key:'s01e01',state:'waiting'}],items};}
test('picker removes title layout, preserves Back, and does not stack episode switches',async()=>{
 const f=fixture(async url=>data(url.endsWith('20')?20:10));await f.show(1,10);
 assert.equal(f.dialog.className,'');assert.equal(f.context.dialogStack.length,1);
 await f.show(1,20);assert.equal(f.context.dialogStack.length,1);assert.equal(f.state.releaseJob,20);
 f.context.back();assert.match(f.content.innerHTML,/Fictional title details/);assert.equal(f.dialog.className,'title-view');
});
test('rapid episode changes cannot display an older response',async()=>{
 const first=deferred(),second=deferred();let n=0;const f=fixture(()=>++n===1?first.promise:second.promise);
 const a=f.show(1,10),b=f.show(1,20);second.resolve(data(20));await b;first.resolve(data(10));await a;
 assert.equal(f.state.releaseJob,20);assert.equal(f.rendered.length,1);
});
test('late errors and old-account responses cannot overwrite another dialog',async()=>{
 for(const reject of [false,true]){
  const pending=deferred(),f=fixture(()=>pending.promise),opening=f.show(1,10);
  f.context.beginDialog();f.content.innerHTML='<section>Different dialog</section>';f.state.authEpoch++;
  if(reject)pending.reject(new Error('Old failure'));else pending.resolve(data(10));await opening;
  assert.match(f.content.innerHTML,/Different dialog/);assert.equal(f.rendered.length,0);
 }
});
test('failed-only cached results trigger a fresh search once; usable results do not',async()=>{
 for(const failed of [false,true]){
  let searches=0;const f=fixture(async url=>url.includes('/search')?(searches++,{items:[]}):data(10,[{assessment:{eligible:false,identityMatches:true,selectable:!failed}}]));
  await f.show(1,10);assert.equal(searches,failed?1:0);
 }
});
test('an old refresh cannot replace a reopened picker for the same job',async()=>{
 const pending=deferred();let count=0;
 const f=fixture(async url=>url.includes('/search')?pending.promise:data(10,[{title:'Fresh '+(++count),assessment:{eligible:true,identityMatches:true}}]));
 await f.show(1,10);const old=f.search();f.dialog.close();f.context.dialogVersion++;await f.show(1,10);
 pending.resolve({items:[{title:'Old search'}]});await old;assert.equal(f.state.releaseItems[0].title,'Fresh 2');
});
test('newest refresh wins when searches finish out of order',async()=>{
 const first=deferred(),second=deferred();let n=0;
 const f=fixture(async url=>url.includes('/search')?(++n===1?first.promise:second.promise):data(10));
 await f.show(1,10);const a=f.search(),b=f.search();second.resolve({items:[{title:'Newest'}]});await b;
 first.resolve({items:[{title:'Older'}]});await a;assert.equal(f.state.releaseItems[0].title,'Newest');
 assert.equal(f.nodes.get('#search-releases').disabled,false);
});
