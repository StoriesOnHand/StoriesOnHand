import {test} from 'node:test';
import assert from 'node:assert/strict';
import {parseSrt} from '../src/srt.ts';

test('strip formatting before translation and keep overlapping cues in start order',()=>{
 const first='00:00:01,123 --> 00:00:05,678',second='00:00:04,100 --> 00:00:06,005';
 const a='1\n'+first+'\n{\\an8}<font color="red"><i>First</i></font>';
 const b='2\n'+second+'\nSecond';
 assert.deepEqual(parseSrt(a+'\n\n'+b),[{time:first,text:'First'},{time:second,text:'Second'}]);
 assert.equal(parseSrt(b.replace('Second','One<br/>Two'))[0].text,'One\nTwo');
 assert.equal(parseSrt(b.replace('Second','2 < 4 and 5 > 3'))[0].text,'2 < 4 and 5 > 3');
 assert.deepEqual(parseSrt(b+'\n\n'+a),[]);
 assert.deepEqual(parseSrt(a.replace('First','')),[]);
 assert.deepEqual(parseSrt(a.replace('</font>','<font')),[]);
});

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
