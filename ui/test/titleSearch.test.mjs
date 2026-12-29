import test from 'node:test';
import assert from 'node:assert/strict';
import { titleSearchKey, matchesTitle } from '../src/titleSearch.ts';

test('title search accepts mobile quotes and release filenames', () => {
  for (const title of ["Ocean's Eleven", "Ocean’s Eleven", "Oceanʼs Eleven", "Oceans.Eleven", "Ocean＇s Eleven"]) {
    assert.equal(titleSearchKey(title), 'oceans eleven');
  }
  assert.ok(titleSearchKey("Dont.Look.Up.2021").includes(titleSearchKey("Don’t Look Up")));
  assert.equal(matchesTitle("Don't.Look.Up", "Dont look"), true);
  assert.equal(matchesTitle("Up", "'"), false);
  assert.notEqual(titleSearchKey("Ocean's Twelve"), titleSearchKey("Ocean's Eleven"));
});
