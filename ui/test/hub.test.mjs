import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mediaItems, requestItem, calendarEvents, mergePages } from '../src/hub.ts';
import * as hub from '../src/hub.ts';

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
