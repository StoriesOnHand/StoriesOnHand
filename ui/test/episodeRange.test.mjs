import {test} from 'node:test';
import assert from 'node:assert/strict';
import {mapRange} from '../src/episodeRange.ts';
const rows=[49,50,51,52].map(episode=>({episode,sceneSeason:null,sceneEpisode:null,absolute:episode,date:true}));
test('release numbering preserves canonical fields, date and absolute order',()=>{
 const next=mapRange(rows,50,52,2,1);
 assert.deepEqual(next.map(r=>r.sceneEpisode),[null,1,2,3]);
 assert.deepEqual(next[1],{...rows[1],sceneSeason:2,sceneEpisode:1});
 assert.equal(rows[1].sceneSeason,null);
 assert.deepEqual(mapRange(next,50,51,null,100)[2],{...next[2],absolute:101});
});
test('ranges reject gaps, page boundaries, overlap and invalid input',()=>{
 for(const args of [[48,49,1,1],[52,53,1,1],[49,52,null,9999],[50,51,null,49],[51,49,1,1],[49,50,1.2,1],[49,50,0,0]])
  assert.throws(()=>mapRange(rows,...args));
 assert.throws(()=>mapRange([rows[0],rows[2]],49,51,2,1));
 assert.throws(()=>mapRange(mapRange(rows,49,50,0,1),51,52,0,2));
});
