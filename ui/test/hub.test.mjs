import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mediaItems, requestItem, calendarEvents, mergePages } from '../src/hub.ts';
import * as hub from '../src/hub.ts';

test('Wanted reads current quality and preserves zero or negative format scores',()=>{
  for (const score of [0,-20,50]) {
    const [item]=hub.wantedItems([{kind:'movie',catalogId:4,jobId:8,currentQuality:'WEB-720p',cutoff:'BluRay-1080p',customFormatScore:score,cutoffFormatScore:100}],'cutoff');
    assert.deepEqual([item.currentQuality,item.cutoffQuality,item.formatScore,item.cutoffScore],['WEB-720p','BluRay-1080p',score,100]);
  }
});
import { allowed, viewSessionFor, loadView } from '../src/api.ts';

test('show request scopes distinguish specials, future seasons and episode exclusions',()=>{
 assert.equal(hub.seasonScope(null),undefined);
 assert.equal(hub.seasonScope({mode:'all',includeSpecials:true}),'All regular seasons · Specials');
 assert.equal(hub.seasonScope({mode:'selected',seasons:[0,2],futureSeasons:true}),'Specials · Season 2 · Future seasons');
 assert.equal(hub.seasonScope({mode:'selected',seasons:[1,3],excludedEpisodes:{1:[3]}}),'Seasons 1, 3 · Some episodes excluded');
 assert.equal(hub.seasonScope({mode:'selected',seasons:[],episodes:{2:[1]}}),'Individual episodes');
});

test('manual picker requires an actionable request', () => {
  const row={kind:'movie',state:'waiting'};
  assert.equal(requestItem(row,true).canPick,true);
  for (const patch of [{state:'downloading'},{state:'saved'},{state:'available'},{approval:'pending'},{importedHistory:true}])
    assert.equal(requestItem({...row,...patch},true).canPick,false);
  assert.equal(requestItem({...row,state:'saved',canStart:true},true).canPick,true);
});

test('a live queue avoids loading a second page of requests', async t => {
  const calls=[];
  t.mock.method(globalThis,'fetch',async path=>{calls.push(path);return Response.json({items:[]})});
  await loadView({user:{admin:true},visibleMediaKinds:['movie']},{view:'requests',kind:'all'},1,new AbortController().signal,0,undefined,true);
  assert.equal(calls.length,1);
  assert.match(calls[0],/requests\?per_page=100&scope=all/);
});

test('request filters leave the personal live queue intact', async t => {
  t.mock.method(globalThis,'fetch',async path=>{
    assert.ok(!path.includes('scope=all'));
    if (path.includes('status=downloading')) {
      assert.ok(!path.includes('q=') && !path.includes('kind='));
      return Response.json({items:[{id:2,kind:'movie',catalogId:3,title:'Active',state:'downloading',transfers:[{jobId:4,percent:51}]}]});
    }
    return Response.json({items:[]});
  });
  const result=await loadView({user:{capabilities:{}},visibleMediaKinds:['movie','tv']},
    {view:'requests',kind:'tv',requestTitle:'Other',requestStatus:'saved'},1,new AbortController().signal);
  assert.equal(result.requests.length,0);
  assert.equal(result.transfers[0].progress,51);
});

test('Discover starts enabled feeds and search while the watchlist is pending', async t => {
  const calls=[];
  let release;
  let waiting;
  t.mock.method(globalThis,'fetch', async (path,options)=>{
    calls.push([path,options.signal]);
    if(path.includes('watchlist')) await waiting;
    return Response.json({items:[]});
  });
  const session={user:{capabilities:{}},visibleMediaKinds:['movie','tv']};
  const signal=new AbortController().signal;
  for(const term of ['', 'fixture']){
    calls.length=0;
    waiting=new Promise(resolve=>{release=resolve});
    const work=loadView(session,{view:'discover',term,kind:'all'},1,signal);
    try {
      assert.ok(calls.some(([p])=>p.includes('watchlist')));
      assert.equal(calls.filter(([p])=>p.includes('discover?')).length,term?0:2);
      assert.equal(calls.filter(([p])=>p.includes('search?')).length,term?1:0);
      assert.ok(calls.every(([p,s])=>s===signal&&!p.includes('kind=anime')&&!p.includes('scope=all')));
    } finally {release();await work;}
  }
});

test('personal requests do not prefetch restricted household queues', async t => {
  const calls = [];
  t.mock.method(globalThis, 'fetch', async path => {
    calls.push(path);
    return Response.json({items:[]});
  });
  for (const viewQueue of [false,true]) {
    calls.length = 0;
    await loadView({user:{capabilities:{'requests.view':viewQueue}}}, {view:'requests'}, 1, new AbortController().signal);
    assert.equal(calls.filter(path => path.startsWith('/api/wanted/')).length, 0);
    calls.length = 0;
    await loadView({user:{capabilities:{'requests.view':viewQueue}}}, {view:'wanted'}, 1, new AbortController().signal);
    assert.equal(calls.filter(path => path.startsWith('/api/wanted/')).length, viewQueue ? 2 : 0);
  }
});

test('request removal and import retry are personal, not approval powers', () => {
  const row = {id:4, kind:'tv', created_at:'2026-01-01T01:00:00Z', state:'partial', canDelete:true, canManage:true, retryImport:true};
  for (const mine of [true,false]) {
    const req = requestItem({...row, mine}, !mine);
    assert.equal(req.canRemove, mine);
    assert.equal(req.canRetryImport, mine);
  }
});

test('single-setting saves preserve both required booleans without resending unrelated fields', () => {
  const current = { recommendationsEnabled: false, hideRequested: true, discoveryRegion: 'CA', preferredLanguage: 'es' };
  assert.deepEqual(hub.preferenceUpdate(current, {interfaceMode:'simple'}), {
    recommendationsEnabled:false, hideRequested:true, interfaceMode:'simple',
  });
  assert.deepEqual(hub.preferenceUpdate(current, {hideRequested:false}), { recommendationsEnabled:false, hideRequested:false });
  assert.deepEqual(hub.preferenceUpdate(current, {recommendationsEnabled:true}), { recommendationsEnabled:true, hideRequested:true });
  assert.deepEqual(hub.preferenceUpdate(current, {discoveryRegion:'JP'}), { recommendationsEnabled:false, hideRequested:true, discoveryRegion:'JP' });
  assert.throws(() => hub.preferenceUpdate({}, {interfaceMode:'pro'}));
});

test('shared partial requests retain individual downloads without double-counting the queue', () => {
  const row = {id:1, catalogId:8, kind:'tv', title:'Example', state:'partial', progress:57, variant:'any',
    transfers:[{jobId:17,label:'S01E02',percent:15,secondsLeft:70},{jobId:18,label:'S01E03',percent:56,secondsLeft:null}]};
  const request = requestItem(row,false);
  assert.equal(request.status,'downloading');
  assert.deepEqual(request.transfers.map(t=>[t.subtitle,t.progress,t.eta]),
    [['S01E02',15,'~2 min'],['S01E03',56,'ETA unknown']]);
  const other = requestItem({...row,id:2,transfers:[row.transfers[0],{...row.transfers[1],jobId:19}]},false);
  assert.deepEqual(hub.transferQueue([request,other]).map(t=>t.id),['17','18','19']);
  for (const state of ['available','pending','declined']) {
    assert.deepEqual(requestItem({...row,state},false).transfers,[]);
  }
  assert.equal(requestItem({...row,transfers:[]},false).status,'active');
});

const item = { catalogId: 14, providerId: 42, title: 'Example', kind: 'movie', requestedGlobally: false, inLibrary: false };

test('cards use the local key, reject retired kinds and never turn missing IDs into actions', () => {
  const cards = mediaItems([item, { ...item, catalogId: null }, { ...item, kind: 'book' }], true);
  assert.deepEqual(cards.map(c => c.id), ['14']);
  assert.equal(cards[0].cardState, 'requestable');
  assert.equal(mediaItems([item], false)[0].canRequest, false);
  assert.equal(mediaItems([{ ...item, ownershipKnown: false }], true)[0].cardState, 'unknown');
  assert.equal(mediaItems([{ ...item, inLibrary: true, availability: 'partial', kind: 'tv' }], true)[0].cardState, 'partial');
});

test('subsequent pages replace stale flags without moving cards or confusing provider IDs', () => {
  const page = mergePages([[item], [{ ...item, requestedGlobally: true }, { ...item, catalogId: 15, kind: 'tv' }]]);
  assert.deepEqual(mediaItems(page, true).map(c => [c.id, c.cardState]), [['14', 'requested'], ['15', 'requestable']]);
});

test('home wait needs an actual hold, not a generic retry or an unresolved approval', () => {
  const row = { ...item, id: 4, approval: 'approved', state: 'unreleased', message: 'Retrying',
    release: { state: 'unknown', released: false, reason: 'No home date', nextCheck: 1861545600, message: 'Waiting for home release — No home date.' } };
  const wait = requestItem(row, false);
  assert.equal(wait.status, 'waiting');
  assert.match(wait.statusText, /^Waiting for home release.*No home date/);
  assert.ok(wait.nextCheck);
  for (const state of ['failed', 'retrying']) {
    const failed = requestItem({ ...row, state, message: 'Client offline' }, false);
    assert.match(failed.statusText, /Client offline/);
    assert.equal(failed.nextCheck, undefined);
  }
  assert.equal(requestItem({ ...row, approval: 'pending' }, false).status, 'pending');
  assert.equal(requestItem({ ...row, approval: 'pending', canManage: true }, false).canManage, false);
});

test('episode names and date-only values are local calendar days, never UTC-shifted', () => {
  const [ev] = calendarEvents([{ ...item, kind: 'tv', date: '2026-12-01', season: 1, episode: 2, episodeTitle: 'An arrival' }]);
  assert.equal(ev.dayNumber, 1);
  assert.ok(ev.metaText.includes('An arrival'));
});

test('Python Einstein evidence preserves numeric seasons, premiere and file status over a request', () => {
  const [tv] = mediaItems([{catalogId:42,kind:'tv',title:'Einstein',seasons:1,inLibrary:true,
    availability:'available',requestedGlobally:true,release:{message:'Premieres 2027-02-12'}}],true);
  assert.equal(tv.seasonsCount,1);
  assert.equal(tv.cardState,'available');
  assert.equal(tv.canRequest,false);
  assert.equal(tv.releaseNote,'Premieres 2027-02-12');
  assert.equal(requestItem({kind:'movie',state:'waiting',message:'Waiting for the digital release.'},false).status,'waiting');
});
test('release choices require a matching job, configured client and idle selection', () => {
  const job = {id:7, state:'manual'};
  const page = {jobs:[job], selectedJob:7, searchConfigured:true, acquisitionEnabled:true, protocols:['usenet'],
    items:[{id:8,protocol:'usenet',assessment:{identityMatches:true,eligible:true,selectable:true}}]};
  const choice = () => hub.releaseItems(page, {mediaId:'11',status:'active'}, true)[0];
  assert.equal(choice().selectable,true);
  page.items[0].assessment.identityMatches=false;
  assert.equal(choice().selectable,false);
  page.items[0].assessment.identityMatches=true;
  page.protocols=[];
  assert.equal(choice().selectable,false);
  page.protocols=['usenet'];page.acquisitionEnabled=false;
  assert.equal(choice().selectable,false);
  page.acquisitionEnabled=true;job.pendingRelease=8;
  assert.equal(choice().healthLabel,'Selection pending');
  assert.equal(choice().selectable,false);
  delete job.pendingRelease;job.state='uncertain';job.selected_release=8;
  assert.equal(choice().grabbed,false);
  assert.equal(choice().selectable,false);
});

test('partial episode availability preserves request actions and approval state', () => {
  for (const kind of ['tv','anime']) {
    const r={kind,ready:2,total:8,state:'saved',canStart:true,created_at:'2026-01-01'};
    const saved=requestItem(r,true);
    assert.match(saved.statusText,/^Partially available.*Saved/);
    assert.equal(saved.canStart,true);
    assert.equal(requestItem({...r,state:'partial'},true).statusText,'Partially available');
    for (const patch of [{ready:0},{ready:103,total:103},{kind:'movie'},{approval:'pending'},{total:null}])
      assert.doesNotMatch(requestItem({...r,...patch},true).statusText,/Partially available/);
  }
});

test('Simple view hides elevated capabilities without changing account or promoting members', () => {
  const session={user:{admin:true,id:4,capabilities:{'requests.view':true},canRequest:true}};
  const simple=viewSessionFor(session,true);
  assert.equal(simple.user.id,4);
  assert.equal(simple.user.canRequest,true);
  assert.equal(allowed(simple.user,'requests.view'),false);
  assert.equal(allowed(viewSessionFor(session,false).user,'requests.view'),true);
  assert.equal(session.user.admin,true);
  assert.equal(viewSessionFor(simple,false).user.admin,false);
});

test('shelf choices cover both drama regions and respect an empty account selection',()=>{
  assert.deepEqual(hub.chosenShelves({videoShelves:''}),[]);
  for(const k of ['j-drama','c-drama','k-drama','tw-drama','thai-drama','in-drama']){
    assert.equal(hub.shelfKind(k),'tv');
    assert.ok(hub.shelves[k]);
  }
  const all=Object.keys(hub.shelves);
  assert.deepEqual(hub.chosenShelves({videoShelves:all.join(',')}),all);
  assert.deepEqual(hub.chosenShelves({videoShelves:'family'}),['family']);
});

test('partial series keep active searches and separate download measurements', () => {
  const row={kind:'tv',id:1,title:'Example',state:'partial',searchingCount:1,queuedCount:2,
    transfers:[{jobId:3,label:'S01E03',percent:34},{jobId:4,label:'S01E04',percent:80},{jobId:5,label:'S01E05',percent:null}]};
  const result=requestItem(row,true);
  assert.equal(result.searchingCount,1);
  assert.equal(result.queuedCount,2);
  assert.deepEqual(result.transfers.map(t=>t.progress),[34,80,undefined]);
  for(const state of ['waiting','queued','monitoring','saved','retrying'])
    assert.equal(requestItem({kind:'movie',state},true).searchingCount,0);
});

test('admin navigation uses only pending approvals outside request-driven screens', async t => {
  const calls = [];
  t.mock.method(globalThis, 'fetch', async path => {
    calls.push(path);
    return Response.json({items:[]});
  });
  for (const view of ['library','watchlist','wanted','settings','calendar','issues','dashboard','requests']) {
    calls.length = 0;
    await loadView({user:{admin:true}}, {view}, 1, new AbortController().signal);
    const path = calls.find(p => p.startsWith('/api/requests?'));
    assert.equal(path.includes('status=pending'), !['dashboard','requests'].includes(view));
  }
});
