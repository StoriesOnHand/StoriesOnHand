import { test } from 'node:test';
import assert from 'node:assert/strict';
import { errorCode, pipelineFor, plainRequestStatus } from '../src/requestCopy.ts';
import { libraryLabel, libraryState } from '../src/status.ts';

test('request status lines use household language', () => {
  assert.equal(plainRequestStatus({
    status: 'waiting',
    statusText: 'Waiting · Search interrupted during shutdown. Stories on Hand will retry automatically.',
    transfers: [],
  }), 'Search paused after a restart. Stories on Hand will try again automatically.');
  assert.match(plainRequestStatus({
    status: 'active',
    statusText: 'Partially available · 3 of 30 episodes in your library.',
    transfers: [],
    retryDetails: [{ unit: 'S01E04', reason: 'Full subtitles missing or unverified', retryAt: 1 }],
  }), /subtitles are still missing/i);
  assert.equal(plainRequestStatus({ status: 'pending', statusText: 'Pending', transfers: [] }), 'Waiting for approval.');
  assert.equal(plainRequestStatus({ status: 'ready', statusText: 'Available', transfers: [] }), 'Available in your library.');
});

test('pipeline stages follow request progress and failures', () => {
  assert.equal(pipelineFor({ status: 'pending', statusText: 'Pending' }).current, 0);
  assert.equal(pipelineFor({ status: 'waiting', statusText: 'Waiting' }).label, 'Approved');
  assert.equal(pipelineFor({ status: 'downloading', statusText: 'Downloading' }).current, 2);
  assert.equal(pipelineFor({ status: 'ready', statusText: 'Available' }).current, 4);
  const failed = pipelineFor({ status: 'active', statusText: 'Import stopped. SOH-STORAGE-PERMISSION', canRetryImport: true });
  assert.equal(failed.failed, true);
  assert.equal(failed.current, 3);
  assert.equal(errorCode('Import stopped. SOH-STORAGE-PERMISSION'), 'SOH-STORAGE-PERMISSION');
});

test('library badges stay consistent with episode counts', () => {
  const movie = { catalogId: 3, kind: 'movie', inLibrary: true, availability: 'available' };
  const show = { catalogId: 101, kind: 'tv', inLibrary: true, availability: 'partial', unitsHave: 3, unitsTotal: 30 };
  const incomplete = { catalogId: 102, kind: 'tv', inLibrary: true, availability: 'available', unitsHave: 3, unitsTotal: 30 };
  assert.equal(libraryState(movie), 'available');
  assert.equal(libraryLabel(movie), 'In Library');
  assert.equal(libraryState(show), 'partial');
  assert.equal(libraryLabel(show), 'Partially available');
  assert.equal(libraryState(incomplete), 'partial');
  assert.equal(libraryState({ ...movie, availability: 'partial' }), 'available');
});
