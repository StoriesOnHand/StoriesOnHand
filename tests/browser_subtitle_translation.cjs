const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const test=require('node:test');
const vm=require('node:vm');
const environment={document:{addEventListener(){}}};
vm.runInNewContext(fs.readFileSync(path.join(__dirname,'..','storiesonhand_web','static','subtitles-ui.js'),'utf8'),environment);

test('subtitle timing stays exact and only cue text is batched',()=>{
  const rows=environment.subtitleTranslationInput('1\r\n00:00:03,045 --> 00:00:05,000\r\n<i>Fictional text</i>\r\n\r\n2\r\n00:00:06,100 --> 00:00:07,320\r\nSecond cue');
  const json=rows=>JSON.parse(JSON.stringify(rows));
  assert.equal(rows[0].timing,'00:00:03,045 --> 00:00:05,000');
  assert.equal(rows[1].timing,'00:00:06,100 --> 00:00:07,320');
  assert.deepEqual(json(environment.subtitleTranslationBatches(rows)),[['Fictional text','Second cue']]);
  assert.equal(environment.subtitleTranslationBatches(Array(49).fill({text:'Safe test'})).length,2);
  assert.throws(()=>environment.subtitleTranslationInput('1\n00:00:05,000 --> 00:00:03,000\nInvalid timing'));
});
