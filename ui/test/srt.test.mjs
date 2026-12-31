import {test} from 'node:test';
import assert from 'node:assert/strict';
import {parseSrt} from '../src/srt.ts';

test('timing stays separate from the caption text',()=>{
 const time='00:00:00,050 --> 00:01:00,020';
 const block='3\r\n'+time+'\r\nOne\r\nTwo';
 assert.deepEqual(parseSrt(block),[{time,text:'One\nTwo'}]);
 assert.deepEqual(parseSrt(block+'\n'+block),[]);
 assert.deepEqual(parseSrt(block.replace('00:01','00:00')),[]);
 assert.deepEqual(parseSrt(Array(49).fill(block).join('\n\n')),[]);
 assert.deepEqual(parseSrt(block+'a'.repeat(3001)),[]);
 assert.deepEqual(parseSrt(Array(2).fill(block+'a'.repeat(2250)).join('\n\n')),[]);
});
