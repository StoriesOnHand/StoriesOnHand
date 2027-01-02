import { test } from 'node:test';
import assert from 'node:assert/strict';

// This contract also applies to the hero, the detail sheet and search results.
test('file/request flags have priority over requests and stale activity', async () => {
  const { cardState, cardLabel } = await import('../src/status.ts');
  assert.equal(cardLabel.partial, 'Partially available');
  const row = { catalogId: 71, kind: 'movie', inLibrary: false, requestedGlobally: false };
  assert.equal(cardState(row), 'requestable');
  assert.equal(cardState({ ...row, inLibrary: true }), 'available');
  assert.equal(cardState({ ...row, requestedGlobally: true }), 'requested');
  assert.equal(cardState({ ...row, inLibrary: true, requestedGlobally: true }), 'available');
  assert.equal(cardState({ ...row, kind: 'tv', inLibrary: true, libraryStatus: 'partial' }), 'partial');
  assert.equal(cardState({ ...row, ownershipKnown: false }), 'unknown');
  assert.equal(cardState({ ...row, inLibrary: undefined }), 'unknown');
  assert.equal(cardState({ ...row, catalogId: null }), 'unknown');
});

test('a household request is not my request', async () => {
  const {cardState} = await import('../src/status.ts');
  const row = {catalogId: 71,kind:'movie',inLibrary:false,requestedGlobally:true,requestedByYou:false};
  assert.equal(cardState(row),'requestable');
  assert.equal(cardState({...row,requestedByYou:true}),'requested');
  assert.equal(cardState({...row,inLibrary:true}),'available');
});

test('distinguishes request availability from library playback',async()=>{
  const {cardLabel}=await import('../src/status.ts');
  assert.equal(cardLabel.requestable,'Available on request');
  assert.equal(cardLabel.available,'In Library');
  assert.equal(cardLabel.requested,'Requested');
});

test('library labels reconcile movies and incomplete series', async () => {
  const { libraryLabel, libraryState } = await import('../src/status.ts');
  assert.equal(libraryState({ catalogId: 3, kind: 'movie', inLibrary: true, availability: 'partial' }), 'available');
  assert.equal(libraryLabel({ catalogId: 101, kind: 'tv', inLibrary: true, availability: 'available', unitsHave: 3, unitsTotal: 30 }), 'Partially available');
});
