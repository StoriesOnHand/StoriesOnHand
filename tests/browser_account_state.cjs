'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const {test}=require('node:test');
const staticRoot=path.join(__dirname,'../storiesonhand_web/static');
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b;});return {promise,resolve,reject};}
test('a rejected clipboard request cannot fall back with an earlier administrator report',async()=>{
 const source=fs.readFileSync(path.join(staticRoot,'diagnostics-ui.js'),'utf8'),pending=deferred();let active=true,insertions=0,copies=0;
 const context={current:()=>active,navigator:{clipboard:{writeText:()=>pending.promise}},document:{createElement(){insertions++;return {style:{},setAttribute(){},select(){},remove(){}}},body:{append(){}},execCommand(){copies++;return true}}};
 vm.runInNewContext(source.slice(source.indexOf('async function copy(value)'),source.indexOf('\n async function load()'))+';this.copyReport=copy;',context);
 const copying=context.copyReport('Fictional old admin report');active=false;pending.reject(new Error('Permission denied'));await copying;
 assert.equal(insertions,0);assert.equal(copies,0);
});
test('API failures show a safe reference that can be matched in administrator problems',async()=>{
 const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8'),reference='SOH-0123456789abcdef';
 const context={state:{authEpoch:1,user:{id:1}},DOMException,fetch:async()=>({ok:false,status:500,json:async()=>({message:'The action could not finish.',reference})})};
 vm.runInNewContext(source.slice(source.indexOf('async function api('),source.indexOf('\nlet toastTimer'))+';this.call=api;',context);
 await assert.rejects(context.call('/api/fixture'),error=>error.reference===reference&&error.message.includes('Reference: '+reference));
});
test('an invalid error reference is never copied into a user-facing failure',async()=>{
 const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8');
 const context={state:{authEpoch:1,user:{id:1}},DOMException,fetch:async()=>({ok:false,status:500,json:async()=>({message:'Try again.',reference:'invalid-private-fixture'})})};
 vm.runInNewContext(source.slice(source.indexOf('async function api('),source.indexOf('\nlet toastTimer'))+';this.call=api;',context);
 await assert.rejects(context.call('/api/fixture'),error=>error.reference===null&&!error.message.includes('invalid-private-fixture'));
});
function shell(handler,crypto=require('node:crypto').webcrypto){
  const nodes=new Map();
  function node(){return {hidden:false,innerHTML:'',textContent:'',style:{removeProperty(){},setProperty(){}},classList:{toggle(){}},setAttribute(){},querySelector(){return node();},querySelectorAll(){return [];},replaceChildren(){this.innerHTML='';}};}
  for(const name of ['#application','#cine-queue','#cine-queue-list','#cine-queue-pop'])nodes.set(name,node());
  const state={user:{id:1},cards:new Map(),view:'home'};
  const document={readyState:'loading',hidden:false,documentElement:node(),querySelector:s=>nodes.get(s)||null,querySelectorAll:()=>[],addEventListener(){}};
  const window={api:handler,card:()=>'',showDetails(){},addEventListener(){}};
  const motion={matches:false};
  const context={window,document,state,$:s=>document.querySelector(s),escape:s=>String(s),labels:{book:'Books'},matchMedia:()=>motion,AbortController,DOMException,crypto,setTimeout:()=>1,clearTimeout(){},setInterval:()=>1,clearInterval(){},console};
  const source=fs.readFileSync(path.join(staticRoot,'cinema.js'),'utf8').replace(/\}\)\(\);\s*$/,'window.probe={syncAccount,loadWatchlist,queue,matches,saved,queued,revealRailLogo};})();');
  vm.runInNewContext(source,context);
  return {state,nodes,window,document,motion,...window.probe};
}

function logoFixture(s,loaded=true){
  const calls=[],listeners={};
  const part=()=>({getAnimations:()=>[],animate:(frames,options)=>calls.push({frames,options})});
  const symbol=part(),wordmark=part(),image={complete:loaded,naturalWidth:loaded?2172:0,addEventListener:(name,callback)=>listeners[name]=callback};
  const brand={isConnected:true,querySelector:selector=>selector.endsWith('img')?image:selector.includes('symbol')?symbol:wordmark};
  const sidebar={querySelector:()=>brand,matches:()=>true};
  s.document.body={classList:{contains:className=>className==='cine-rail-pinned'}};
  return {calls,listeners,image,brand,sidebar};
}

test('an already-open logo gets a visible reveal rather than a final-state-only render',()=>{
  const s=shell(async()=>({})),logo=logoFixture(s);s.revealRailLogo(logo.sidebar);
  assert.equal(logo.calls.length,2);assert.equal(logo.calls[1].options.duration,1120);assert.equal(logo.calls[1].options.fill,'backwards');
  assert.equal(logo.calls[1].frames[0].opacity,0);assert.equal(logo.calls[1].frames[1].opacity,1);
});

test('the logo reveal waits for cold artwork and drops detached navigation',()=>{
  const s=shell(async()=>({})),logo=logoFixture(s,false);s.revealRailLogo(logo.sidebar);assert.equal(logo.calls.length,0);
  logo.listeners.load();assert.equal(logo.calls.length,2);
  const old=logoFixture(s,false);s.revealRailLogo(old.sidebar);old.brand.isConnected=false;old.listeners.load();assert.equal(old.calls.length,0);
});

test('logo motion honors reduced-motion preferences even if they change while artwork loads',()=>{
  const s=shell(async()=>({})),logo=logoFixture(s,false);s.revealRailLogo(logo.sidebar);s.motion.matches=true;logo.listeners.load();assert.equal(logo.calls.length,0);
  s.revealRailLogo(logo.sidebar);assert.equal(logo.calls.length,0);
});
test('switching accounts clears recommendations, saved titles and the visible request queue',async()=>{
  const s=shell(async url=>url.startsWith('/api/discover')?{matches:{101:{score:91,genres:['Fictional genre']}}}:url==='/api/watchlist'?{items:[{catalogId:101}]}:{items:[{catalogId:101,title:'Private fictional request',state:'downloading',progress:12}]});
  await s.window.api('/api/discover?kind=book');await s.loadWatchlist();await s.queue.refresh();
  assert.equal(s.matches.size,1);assert(s.saved.has(101));assert.equal(s.queue.items.length,1);
  s.state.user=null;s.syncAccount(true);
  assert.equal(s.matches.size,0);assert.equal(s.saved.size,0);assert.equal(s.queued.size,0);assert.equal(s.queue.items.length,0);
  assert(!s.nodes.get('#cine-queue-list').innerHTML.includes('Private fictional request'));
  s.state.user={id:2};s.syncAccount(true);
  assert.equal(s.matches.size,0);assert.equal(s.saved.size,0);
});
test('a delayed old-account queue response cannot repopulate a new account after its fetch fails',async()=>{
  const pending=deferred();let count=0;
  const s=shell(async()=>++count===1?pending.promise:Promise.reject(new Error('Fictional network failure')));
  const old=s.queue.refresh();s.state.user=null;s.syncAccount(true);s.state.user={id:2};s.syncAccount(true);
  await s.queue.refresh();pending.resolve({items:[{catalogId:101,title:'Old private title',state:'queued'}]});await old;
  assert.equal(s.queue.items.length,0);assert.equal(s.queued.size,0);
  assert(!s.nodes.get('#cine-queue-list').innerHTML.includes('Old private title'));
});
test('watchlists reload per account and ignore an old response even if cancellation is too late',async()=>{
  const pending=deferred();let count=0;
  const s=shell(async()=>++count===1?pending.promise:{items:[{catalogId:202}]});
  const old=s.loadWatchlist();s.state.user={id:2};s.syncAccount(true);await s.loadWatchlist();
  pending.resolve({items:[{catalogId:101}]});await old;
  assert.equal(count,2);assert(s.saved.has(202));assert(!s.saved.has(101));
});
test('the base API rejects a response from an earlier authentication epoch',async()=>{
  const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8');
  const api=source.slice(source.indexOf('async function api('),source.indexOf('\nlet toastTimer;'));
  const pending=deferred(),state={authEpoch:1,user:{id:1},csrf:'fictional'};
  const context={state,fetch:async()=>({ok:true,json:()=>pending.promise}),DOMException,showLogin(){}};
  vm.runInNewContext(api+';this.call=api;',context);
  const result=context.call('/api/requests');await Promise.resolve();
  state.user={id:2};state.authEpoch=2;pending.resolve({items:[{title:'Old private title'}]});
  await assert.rejects(result,error=>error.name==='AbortError');
});

function updatesShell(api){
  const nodes=new Map([['#app-release',{dataset:{},setAttribute(){}}],['#updates-panel',{innerHTML:''}],['#check-updates',{addEventListener(){}}]]),version={textContent:''};
  const state={user:{id:1},view:'updates',updateInfo:{status:'current',installed:'1.0.0',latest:'1.0.0',history:[],changes:[]}};
  const code=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8');
  const retryDelays=[];
  const context={state,api,$:s=>nodes.get(s),document:{querySelectorAll:()=>[version]},escape:s=>String(s??''),setTimeout:(callback,delay)=>{retryDelays.push(delay);return 1;},clearTimeout(){},console};
  vm.runInNewContext('let updateTimer,updateRequest=0;'+code.slice(code.indexOf('function appVersionText()'),code.indexOf('\nfunction showApp()'))+';this.probe={loadAppVersion,paintUpdatesPanel,checkUpdates};',context);
  return {state,nodes,version,retryDelays,...context.probe};
}

test('library pagination shows exact totals and can jump directly to a page',()=>{
  const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8'),events={},calls=[];
  const context={state:{view:'library',kind:'book'},escape:String,document:{addEventListener:(name,handler)=>events[name]=handler},navigate:(...args)=>calls.push(args)};
  vm.runInNewContext(source.slice(source.indexOf('function requestPagination('),source.indexOf('\nasync function refreshRequests('))+';this.paint=requestPagination;',context);
  const html=context.paint({page:2,total:82,totalPages:3,perPage:40,hasMore:true});assert.match(html,/Page 2 of 3/);assert.match(html,/Showing 41–80 of 82 entries/);assert.match(html,/Library pages/);
  events.change({target:{matches:()=>true,value:'3'}});assert.equal(calls[0][1].page,3);assert.equal(calls[0][1].kind,'book');
  assert.doesNotMatch(context.paint({page:1,hasMore:true}),/of undefined|NaN/);
});

test('failed book cover recovers automatically with bounded account-safe retries',()=>{
  const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8'),events={},timers=[];
  class Image{constructor(){this.dataset={coverRecovery:'/api/catalog/1/cover'};this.src='https://assets.hardcover.app/stale.jpg';this.isConnected=true;this.parentElement={classList:{contains:()=>true}};}getAttribute(){return this.src;}remove(){this.removed=true;}}
  const state={authEpoch:1},context={HTMLImageElement:Image,state,document:{hidden:false,addEventListener:(name,handler)=>events[name]=handler},setTimeout:(callback,delay)=>timers.push({callback,delay})};
  vm.runInNewContext(source.slice(source.indexOf('// Failed artwork'),source.indexOf('\nfunction libraryContents(')),context);
  const image=new Image();events.error({target:image});assert.equal(image.src,'/api/catalog/1/cover');assert.equal(image.hidden,true);
  events.error({target:image});assert.equal(timers.length,1);assert.equal(timers[0].delay,65000);image.src='unchanged';state.authEpoch=2;timers[0].callback();assert.equal(image.src,'unchanged');
  image.src='/api/catalog/1/cover';events.error({target:image});assert.equal(timers.length,2);events.error({target:image});assert.equal(image.removed,true);
});

test('delayed installed version refreshes the update summary and accessible badge',async()=>{
  const version=deferred(),s=updatesShell(()=>version.promise);s.paintUpdatesPanel();assert.match(s.nodes.get('#updates-panel').innerHTML,/Development/);
  const load=s.loadAppVersion();version.resolve({version:'1.0.0',stage:'stable'});await load;
  assert.match(s.nodes.get('#updates-panel').innerHTML,/Stable · 1.0.0/);assert.doesNotMatch(s.nodes.get('#updates-panel').innerHTML,/Development/);assert.match(s.nodes.get('#app-release').title,/1.0.0.*Up to date/);
});

test('late update-check failure cannot replace a newer security notice',async()=>{
  const old=deferred();let calls=0;const s=updatesShell(()=>++calls===1?old.promise:Promise.resolve({status:'update',severity:'security',installed:'1.0.0',latest:'1.0.1',history:[],changes:[]}));
  const first=s.checkUpdates();await s.checkUpdates(true);old.reject(new Error('Fictional old response'));await first;
  assert.equal(s.state.updateInfo.severity,'security');assert.match(s.nodes.get('#app-release').title,/Security update available/);
});

test('current network failure preserves a known security update and schedules a retry',async()=>{
  const s=updatesShell(()=>Promise.reject(new Error('Fictional offline request')));
  s.state.updateInfo={status:'update',severity:'security',installed:'1.0.0',latest:'1.0.1',history:[],changes:[{version:'1.0.1',date:'2026-11-29',severity:'security',changes:['Fictional security fix']}]};
  await s.checkUpdates();assert.equal(s.state.updateInfo.severity,'security');assert.equal(s.state.updateInfo.status,'update');assert.equal(s.state.updateInfo.checkFailed,true);
  assert.match(s.nodes.get('#updates-panel').innerHTML,/Fictional security fix/);assert.deepEqual(s.retryDelays,[60000]);
});
test('calendar week navigation is stable in positive and negative UTC offsets',()=>{
  const source=fs.readFileSync(path.join(staticRoot,'cinema-views.js'),'utf8');
  const code=source.match(/const shift = .*;/)[0];
  for(const zone of ['Pacific/Auckland','Pacific/Kiritimati','America/Chicago']){
    const previous=process.env.TZ;process.env.TZ=zone;
    try{const context={Date};vm.runInNewContext(code+';this.next=shift;',context);assert.equal(context.next('2026-01-01',7),'2026-01-08');assert.equal(context.next('2026-01-01',-7),'2025-12-25');}
    finally{if(previous===undefined)delete process.env.TZ;else process.env.TZ=previous;}
  }
});

test('palette displays a ready provider before a slow provider completes, using its own progressive flow',async()=>{
  const source=fs.readFileSync(path.join(staticRoot,'cinema.js'),'utf8');
  const code=source.slice(source.indexOf('  async function searchPalette()'),source.indexOf('\n  function paintResults()'));
  const slow=deferred(),polling=deferred(),calls=[],painted=[];
  const nodes=new Map([['#cine-palette-status',{textContent:''}],['#cine-palette-heading',{textContent:''}]]);
  const palette={node:{open:true},input:{value:'fictional'},flow:'palette-fixture',controller:null,results:[]};
  const state={cards:new Map()};
  const context={palette,state,AbortController,URLSearchParams,setTimeout,clearTimeout,$:key=>nodes.get(key),renderSuggestions(){},paintResults(){painted.push(palette.results.map(row=>row.item?.catalogId));},
    accountApi:async url=>{calls.push(new URL(url,'https://fictional.invalid'));if(calls.length===1)return {items:[{catalogId:11,title:'Ready fixture'}],pending:true,revision:1,retryAfterMs:250};polling.resolve();return slow.promise;}};
  vm.runInNewContext(code+';this.search=searchPalette;',context);
  const finished=context.search();await polling.promise;
  assert.equal(state.cards.get(11).title,'Ready fixture');assert.equal(painted.length,1);
  assert.match(nodes.get('#cine-palette-status').textContent,/loading/);
  assert.equal(calls[0].searchParams.get('progressive'),'1');assert.equal(calls[0].searchParams.get('flow'),'palette-fixture');assert.equal(calls[1].searchParams.get('since'),'1');
  slow.resolve({items:[{catalogId:11,title:'Ready fixture'},{catalogId:12,title:'Slow fixture'}],pending:false,revision:2});await finished;
  assert.equal(state.cards.size,2);assert.equal(nodes.get('#cine-palette-status').textContent,'');assert.equal(painted.length,2);
});

test('successful logout hides account data before an offline session refresh',async()=>{
  const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8');
  const code=source.slice(source.indexOf('async function signOut()'),source.indexOf("\n$('#account-menu').addEventListener('click'"));
  const state={demo:false,csrf:'fictional'},errorNode={textContent:'',hidden:true},calls=[];
  let hidden=false;
  const context={state,$:()=>errorNode,disableThisBrowserPush:async()=>{},showLogin(){hidden=true;},
    api:async url=>{calls.push(url);if(url==='/api/logout')return {ok:true};assert(hidden,'Private UI must be hidden before requesting a new CSRF token');throw Error('Fictional offline response');}};
  vm.runInNewContext(code+';this.signOut=signOut;',context);
  await context.signOut();assert(hidden);assert.equal(state.csrf,null);assert.equal(errorNode.hidden,false);assert.deepEqual(calls,['/api/logout','/api/session']);
});

test('cinema initializes and its API works without secure-context randomUUID support',async()=>{
  const webcrypto=require('node:crypto').webcrypto;
  const s=shell(async()=>({items:[]}),{getRandomValues:webcrypto.getRandomValues.bind(webcrypto)});
  const result=await s.window.api('/api/requests');assert.deepEqual(result,{items:[]});
});

test('closed palette starts no search and an old network error cannot replace a newer query status',async()=>{
  const source=fs.readFileSync(path.join(staticRoot,'cinema.js'),'utf8');
  const code=source.slice(source.indexOf('  async function searchPalette()'),source.indexOf('\n  function paintResults()'));
  const old=deferred(),palette={node:{open:false},input:{value:'old'},flow:'palette-fixture',controller:null,results:[]};
  const nodes=new Map([['#cine-palette-status',{textContent:''}],['#cine-palette-heading',{textContent:''}]]);let calls=0;
  const context={palette,state:{cards:new Map()},AbortController,URLSearchParams,setTimeout,clearTimeout,$:key=>nodes.get(key),renderSuggestions(){},paintResults(){},
    accountApi:async()=>++calls===1?old.promise:{items:[{catalogId:12,title:'New fixture'}],pending:false}};
  vm.runInNewContext(code+';this.search=searchPalette;',context);
  await context.search();assert.equal(calls,0);
  palette.node.open=true;const first=context.search();palette.input.value='new';await context.search();
  old.reject(Error('Old fictional network error'));await first;
  assert.equal(nodes.get('#cine-palette-status').textContent,'');assert.equal(palette.results[0].item.title,'New fixture');
});

test('member policy save, reset and imported-rule removal cannot overlap',async()=>{
 const source=fs.readFileSync(path.join(staticRoot,'app.js'),'utf8');
 const start=source.indexOf('async function requestPolicySettings(');
 const submitHandler=source.indexOf("document.addEventListener('submit'",start);
 const chunk=source.slice(start,source.indexOf("document.addEventListener('click'",submitHandler));
 const data={settings:{approvalRequired:false,weeklyLimits:{book:2},periodDays:{book:30}},users:[{id:2,name:'Member'}],hasOverride:true};
 const scope={value:'2',disabled:false,addEventListener(){},dispatchEvent(){}},submit={disabled:false},field={},imported={};
 const listeners={},doc={},form={id:'request-policy-form',isConnected:true,elements:{userId:scope,approval:{checked:false},approve4k:{checked:false},pendingLimit:{value:'0'}},
   matches:s=>s.includes('#request-policy-form'),addEventListener:(type,fn)=>{listeners[type]=fn;},
   querySelector:s=>s==='#policy-fields'?field:s==='#imported-policy-fields'?imported:submit,
   querySelectorAll:s=>s.includes('days-')?[{name:'days-book',value:'30'}]:[{name:'limit-book',value:'2'}]};
 const writes=[];let complete;
 let confirmed=true;
 const context={state:{renderId:8},labels:{book:'Books'},escape:String,settingsPage:()=>'',toast:()=>{},Event:class {},window:{confirm:()=>confirmed},
  $:selector=>selector==='#request-policy-form'?form:{},document:{addEventListener:(type,fn)=>{doc[type]=fn;}},
  api:async(url,options)=>{if(!options)return data;writes.push(JSON.parse(JSON.stringify(options.body)));return new Promise(resolve=>{complete=()=>resolve(data);});}};
 vm.runInNewContext(chunk+';this.mount=requestPolicySettings;',context);
 await context.mount({},8);
 const clickFor=selector=>({target:{closest:s=>s===selector?{disabled:false}:null}});
 const click=clickFor('[data-use-default]'),remove=clickFor('[data-remove-imported-policy]'),submission={target:form,preventDefault(){}};
 const first=doc.submit(submission);await listeners.click(click);await listeners.click(remove);
 assert.equal(writes.length,1);assert.equal(writes[0].settings.periodDays.book,30);complete();await first;
 const second=listeners.click(click);await doc.submit(submission);
 assert.equal(writes.length,2);assert.deepEqual(writes[1],{userId:2,useDefault:true});complete();await second;
 confirmed=false;await listeners.click(remove);assert.equal(writes.length,2);
 confirmed=true;const third=listeners.click(remove);await doc.submit(submission);await listeners.click(click);
 assert.equal(writes.length,3);assert.deepEqual(writes[2],{userId:2,removeImportedVideoPolicy:true});complete();await third;
});
