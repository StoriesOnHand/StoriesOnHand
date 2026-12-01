'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const {test}=require('node:test');
const tick=()=>new Promise(resolve=>setImmediate(resolve));
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b;});return {promise,resolve,reject};}
function fixture(kind,api){
 const nodes=new Map(),timers=new Map(),state={authEpoch:1,renderId:1,user:{id:1},demo:false};let nextTimer=0;
 function node(selector){if(!nodes.has(selector))nodes.set(selector,{isConnected:true,innerHTML:'',textContent:'',value:'',listeners:{},focus(){},addEventListener(type,fn){this.listeners[type]=fn;},querySelector:node});return nodes.get(selector);}
 const root=node('#'+(kind==='subtitles'?'subtitle':'audiobook')+'-page');
 const context={state,api,$:node,settingsPage:()=>'',escape:String,URLSearchParams,document:{addEventListener(){}},toast:()=>{},setTimeout(fn){const id=++nextTimer;timers.set(id,fn);return id;},clearTimeout(id){timers.delete(id);}};
 vm.createContext(context);vm.runInContext(fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/'+kind+'-ui.js'),'utf8')+';this.mount=mount'+(kind==='subtitles'?'Subtitles':'Audiobooks')+';',context);
 return {context,state,nodes,node,root,timers,start:()=>context.mount({innerHTML:''},1)};
}
const preferences={enabled:false,languages:['en'],hearing:'any',forced:false,languagesAvailable:{en:'English'},providers:[]};
const subPage=(title,state='searching')=>({items:[{id:'abc',title,file:'Fictional.mkv',state,message:'Working',language:'en',candidates:[]}],page:1,totalPages:1,total:1});
const info={configured:true,settings:{enabled:true,libraries:['fictional'],notifyImports:false},libraries:[{id:'fictional',name:'Fictional books'}],operation:{state:'running',message:'Syncing'}};
const books=title=>({items:[{title,authors:['Fictional author'],mapped:true,audioTracks:1}],page:1,totalPages:1,total:1});

test('subtitle filters ignore older responses and retain one polling timer',async()=>{
 const old=deferred(),fresh=deferred();let calls=0;
 const f=fixture('subtitles',url=>url.endsWith('/settings')?Promise.resolve(preferences):(++calls===1?old.promise:fresh.promise));
 const mounted=f.start();await tick();
 f.node('#subtitle-status').listeners.change({target:{value:'available'}});
 fresh.resolve(subPage('Newest release'));await tick();old.resolve(subPage('Old release'));await mounted;
 assert.match(f.node('#subtitle-jobs').innerHTML,/Newest release/);assert.doesNotMatch(f.node('#subtitle-jobs').innerHTML,/Old release/);assert.equal(f.timers.size,1);
});
test('subtitle account changes suppress late rows, errors and polling',async()=>{
 for(const fail of [false,true]){
  const pending=deferred();const f=fixture('subtitles',url=>url.endsWith('/settings')?Promise.resolve(preferences):pending.promise);
  const mounted=f.start();await tick();f.state.authEpoch++;f.state.user={id:2};
  if(fail)pending.reject(new Error('Old account error'));else pending.resolve(subPage('Private old account title'));
  await mounted;assert.equal(f.node('#subtitle-jobs').innerHTML,'');assert.equal(f.node('#subtitle-jobs').textContent,'');assert.equal(f.timers.size,0);
 }
});

test('subtitle polling preserves unfinished release, timing and expanded choices',async()=>{
 const result={items:[{id:'review-job',title:'Fictional review',file:'Fictional.mkv',state:'review',message:'Choose',language:'en',candidates:[{id:'choice-a',provider:'gestdown',release:'Fictional A'},{id:'choice-b',provider:'gestdown',release:'Fictional B'}]},...subPage('Working job').items],page:1,totalPages:1,total:2};
 const f=fixture('subtitles',url=>Promise.resolve(url.endsWith('/settings')?preferences:result));
 const fields=[{dataset:{timing:'offset'},value:'0'},{dataset:{timing:'from'},value:'same'},{dataset:{timing:'to'},value:'same'}],choice={value:'choice-a'},details=[{open:false},{open:false}];
 const row={dataset:{subtitleRow:'review-job'},querySelector(selector){return selector==='[data-subtitle-choice]'?choice:fields.find(field=>selector==='[data-timing="'+field.dataset.timing+'"]')||null;},querySelectorAll(selector){return selector==='details'?details:selector==='[data-timing]'?fields:[];}};
 const jobs=f.node('#subtitle-jobs');let html='';Object.defineProperty(jobs,'innerHTML',{get(){return html;},set(value){html=value;choice.value='choice-a';fields.forEach((field,n)=>field.value=n?'same':'0');details.forEach(detail=>detail.open=false);}});
 jobs.querySelectorAll=()=>html.includes('data-subtitle-row')?[row]:[];
 await f.start();choice.value='choice-b';fields[0].value='2.75';fields[1].value='25';fields[2].value='24';details.forEach(detail=>detail.open=true);
 await f.node('#subtitle-refresh').listeners.click();
 assert.equal(choice.value,'choice-b');assert.deepEqual(fields.map(field=>field.value),['2.75','25','24']);assert.ok(details.every(detail=>detail.open));assert.equal(f.timers.size,1);
});

test('subtitle refresh keeps the new default when a saved candidate was replaced',async()=>{
 let fresh=false;const choice={value:'old',options:[{value:'old'}]};
 const page=()=>({items:[{id:'review-job',title:'Fictional',file:'Fictional.mkv',state:'review',message:'Choose',language:'en',candidates:[{id:fresh?'new':'old',provider:'gestdown',release:'Fictional'}]}],page:1,totalPages:1,total:1});
 const f=fixture('subtitles',url=>Promise.resolve(url.endsWith('/settings')?preferences:page()));
 const row={dataset:{subtitleRow:'review-job'},querySelector(selector){return selector==='[data-subtitle-choice]'?choice:null;},querySelectorAll(){return [];}};
 const jobs=f.node('#subtitle-jobs');let html='';Object.defineProperty(jobs,'innerHTML',{get(){return html;},set(value){html=value;choice.options=[{value:fresh?'new':'old'}];choice.value=choice.options[0].value;}});
 jobs.querySelectorAll=()=>html?[row]:[];await f.start();fresh=true;
 await f.node('#subtitle-refresh').listeners.click();assert.equal(choice.value,'new');
});
test('audiobook refresh ignores older rows and keeps one active poll',async()=>{
 const old=deferred(),fresh=deferred();let n=0;
 const f=fixture('audiobookshelf',url=>url.includes('/books?')?(++n===1?old.promise:fresh.promise):Promise.resolve(info));
 const mounted=f.start();await tick();const refresh=f.node('#audiobook-refresh').listeners.click();
 fresh.resolve(books('Newest audiobook'));await refresh;old.resolve(books('Old audiobook'));await mounted;
 assert.match(f.node('#audiobook-rows').innerHTML,/Newest audiobook/);assert.doesNotMatch(f.node('#audiobook-rows').innerHTML,/Old audiobook/);assert.equal(f.timers.size,1);
});
test('leaving audiobook settings prevents a late response from rendering or polling',async()=>{
 const pending=deferred();const f=fixture('audiobookshelf',url=>url.includes('/books?')?pending.promise:Promise.resolve(info));
 const mounted=f.start();await tick();f.root.isConnected=false;f.state.renderId++;
 pending.resolve(books('Old audiobook'));await mounted;assert.equal(f.node('#audiobook-rows').innerHTML,'');assert.equal(f.timers.size,0);
});


test('searching subtitle languages preserves other selections and saves exact region codes',async()=>{
 const calls=[],settings={...preferences,languagesAvailable:{en:'English',ko:'Korean','pt-br':'Portuguese (BR)','zh-tw':'Chinese (traditional)',fr:'French',ja:'Japanese'}};
 const f=fixture('subtitles',(url,options)=>{calls.push({url,options});return Promise.resolve(options?{message:'Saved'}:url.endsWith('/settings')?settings:{items:[],page:1,totalPages:1,total:0});});
 await f.start();const list=f.node('#subtitle-language-options'),search=f.node('#subtitle-language-search');
 search.value='korean';search.listeners.input();assert.match(list.innerHTML,/Korean/);assert.doesNotMatch(list.innerHTML,/Portuguese/);
 list.listeners.change({target:{dataset:{subtitleLanguage:'ko'},checked:true}});
 search.value='pt-br';search.listeners.input();list.listeners.change({target:{dataset:{subtitleLanguage:'pt-br'},checked:true}});
 assert.match(f.node('#subtitle-selected-languages').innerHTML,/English/);assert.match(f.node('#subtitle-selected-languages').innerHTML,/Korean/);
 const form=f.node('#subtitle-preferences');form.elements={enabled:{checked:false},hearing:{value:'prefer'},forced:{checked:false}};
 await form.listeners.submit({preventDefault(){},currentTarget:form});
 const saved=calls.find(call=>call.options?.method==='POST');assert.deepEqual(Array.from(saved.options.body.languages),['en','ko','pt-br']);assert.equal(saved.options.body.hearing,'prefer');
});

test('subtitle language selection cap and empty validation survive search changes',async()=>{
 let writes=0;const languagesAvailable={en:'English',ko:'Korean',fr:'French',ja:'Japanese','zh-tw':'Chinese (traditional)','pt-br':'Portuguese (BR)'};
 const f=fixture('subtitles',(url,options)=>{if(options)writes++;return Promise.resolve(url.endsWith('/settings')?{...preferences,languagesAvailable}:{items:[],page:1,totalPages:1,total:0});});await f.start();
 const list=f.node('#subtitle-language-options');for(const code of ['ko','fr','ja','zh-tw'])list.listeners.change({target:{dataset:{subtitleLanguage:code},checked:true}});
 assert.match(f.node('#subtitle-language-count').textContent,/5 of 5/);assert.match(list.innerHTML,/data-subtitle-language="pt-br"[^>]*disabled/);
 f.state.authEpoch++;const before=f.node('#subtitle-selected-languages').innerHTML;list.listeners.change({target:{dataset:{subtitleLanguage:'en'},checked:false}});assert.equal(f.node('#subtitle-selected-languages').innerHTML,before);
 const empty=fixture('subtitles',url=>Promise.resolve(url.endsWith('/settings')?{...preferences,languagesAvailable}:{items:[],page:1,totalPages:1,total:0}));await empty.start();
 empty.node('#subtitle-selected-languages').listeners.click({target:{closest:()=>({dataset:{removeLanguage:'en'}})}});
 const form=empty.node('#subtitle-preferences');await form.listeners.submit({preventDefault(){},currentTarget:form});assert.match(empty.node('#subtitle-save-status').textContent,/one to five/);assert.equal(writes,0);
});

test('Settings overview and navigation omit administration for members and include it for administrators',()=>{
 const source=fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/app.js'),'utf8'),section=source.slice(source.indexOf('function settingsSections(){'),source.indexOf('async function personalSettings'));
 const context={state:{view:'settings',user:{admin:false}},escape:String,icon:()=>'',appVersionText:()=>'',matchMedia:()=>({matches:false})};vm.createContext(context);vm.runInContext(section+';this.sections=settingsSections;this.overview=settingsOverview;this.tabs=settingsTabs;',context);
 const main={innerHTML:''};context.overview(main);assert.match(main.innerHTML,/Account &amp; preferences|Account & preferences/);assert.doesNotMatch(main.innerHTML,/Users & access|Connections|Subtitles/);
 context.state.user.admin=true;context.overview(main);assert.match(main.innerHTML,/Connections/);assert.match(main.innerHTML,/name="settings-overview"/);assert.match(context.tabs(),/settings-nav-group/);
});

test('Connections renders subtitle and future provider groups instead of silently dropping them',async()=>{
 const source=fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/app.js'),'utf8');const holder={innerHTML:''},context={state:{renderId:1},$:selector=>selector==='#connection-health'?holder:null,escape:String,api:async url=>url.endsWith('/configuration')?{items:[{id:'opensubtitles',name:'OpenSubtitles',group:'Subtitles',configured:false},{id:'fixture',name:'Fictional provider',group:'Future group',configured:false}]}:{items:[]}};
 vm.createContext(context);vm.runInContext(source.slice(source.indexOf('async function loadConnections('),source.indexOf('function editConnection('))+';this.load=loadConnections;',context);await context.load(1);assert.match(holder.innerHTML,/OpenSubtitles/);assert.match(holder.innerHTML,/Future group/);assert.match(holder.innerHTML,/data-edit-connection="opensubtitles"/);
});
