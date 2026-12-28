const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');

const source=fs.readFileSync(path.join(__dirname,'..','storiesonhand_web','static','native-audio-ui.js'),'utf8');
function setup(conflict=false,multipart=false){
  function events(node={}){
    const callbacks={};
    return Object.assign(node,{callbacks,addEventListener:(name,fn)=>{callbacks[name]=fn;},removeEventListener:name=>{delete callbacks[name];}});
  }
  const audio=events({duration:90,currentTime:0,ended:false,async play(){this.played=true;this.paused=false;},pause(){this.paused=true;},load(){},removeAttribute(){this.src='';}});
  const status={},rate={},partPicker={},retry={},writes=[],reads=[],chapters=events({open:false}),chapterList={};
  const panel={isConnected:true,querySelector:s=>({
    audio,'[data-audio-retry]':retry,'[data-audio-part]':partPicker,'[data-audio-status]':status,'[data-native-audio-rate]':rate,
    '[data-audio-chapters]':chapters,'[data-audio-chapter-list]':chapterList
  })[s]};
  const host={querySelector:()=>panel},dialog=events({open:true}),window=events({}),state={demo:false,authEpoch:4};
  const navigator={onLine:true};
  const ctx={window,state,navigator,dialogVersion:1,document:events({}),$:(s)=>s==='#detail-content'?host:dialog,
    beginDialog:()=>1,escape:String,icon:()=>'',MutationObserver:class{observe(){}disconnect(){}},
    api:async (url,options)=>{
      if(!options){
        reads.push(url);
        return {revision:'old',position:25,duration:90,finished:false,parts:multipart?[
          {edition:'a'.repeat(64),label:'Part 1'},{edition:'b'.repeat(64),label:'Part 2'}
        ]:[]};
      }
      writes.push(JSON.parse(JSON.stringify(options.body)));
      if(conflict)throw Error('This audiobook was updated in another player.');
      return {revision:'next'};
    }};
  vm.runInNewContext(source,ctx);
  return {audio,window,state,navigator,status,rate,writes,reads,partPicker,retry,open:()=>window.openNativeAudio(51,'a'.repeat(64),'Fictional book','Part 2')};
}

test('playback resumes without writing and saves a pause with the current revision',async()=>{
  const f=setup();
  await f.open();
  f.audio.callbacks.loadedmetadata();
  assert.equal(f.audio.currentTime,25);
  f.audio.callbacks.seeked();
  assert.equal(f.writes.length,0);
  f.audio.callbacks.playing();
  f.audio.currentTime=40;
  f.audio.callbacks.pause();
  assert.deepEqual(f.writes,[{position:40,duration:90,finished:false,revision:'old'}]);
  await Promise.resolve();
  f.state.authEpoch++;
  f.window.callbacks['storiesonhand:account-changed']();
  assert.ok(f.audio.paused);
  assert.equal(f.audio.src,'');
  assert.equal(f.writes.length,1);
});

test('a second player changing progress stops stale writes',async()=>{
  const f=setup(true);
  await f.open();
  f.audio.callbacks.playing();
  f.audio.currentTime=50;
  f.audio.callbacks.pause();
  await new Promise(resolve=>setImmediate(resolve));
  assert.match(f.status.textContent,/updated in another player/);
  f.audio.currentTime=55;
  f.audio.callbacks.seeked();
  assert.equal(f.writes.length,1);
});

test('ending a verified part saves completion and queues the next without reopening the dialog',async()=>{
  const f=setup(false,true);
  await f.open();
  f.audio.callbacks.loadedmetadata();
  f.audio.callbacks.playing();
  f.rate.onchange({currentTarget:{value:'1.5'}});
  f.audio.currentTime=90;
  f.audio.ended=true;
  await f.audio.callbacks.ended();
  assert.deepEqual(f.writes,[{position:90,duration:90,finished:true,revision:'old'}]);
  assert.equal(f.reads.length,2);
  await new Promise(resolve=>setImmediate(resolve));
  assert.ok(f.audio.src.endsWith('/'+('b'.repeat(64))+'/stream'));
  assert.equal(f.audio.playbackRate,1.5);
  assert.ok(f.audio.played);
});

test('a save conflict cannot auto-advance into a different part',async()=>{
  const f=setup(true,true);
  await f.open();
  f.audio.callbacks.playing();
  f.audio.currentTime=90;
  f.audio.ended=true;
  await f.audio.callbacks.ended();
  assert.match(f.status.textContent,/updated in another player/);
  assert.equal(f.reads.length,1);
});

test('a temporary disconnect keeps the newest local position and syncs on reconnect',async()=>{
  const f=setup();
  await f.open();
  f.audio.callbacks.playing();
  f.navigator.onLine=false;
  f.audio.currentTime=30;
  f.audio.callbacks.pause();
  assert.deepEqual(f.writes,[]);
  assert.match(f.status.textContent,/Keep this player open/);
  f.audio.currentTime=45;
  f.audio.callbacks.seeked();
  f.navigator.onLine=true;
  await f.window.callbacks.online();
  assert.deepEqual(f.writes,[{position:45,duration:90,finished:false,revision:'old'}]);
  assert.equal(f.retry.hidden,true);
});

test('no deferred playback position is posted after changing accounts',async()=>{
  const f=setup();
  await f.open();
  f.audio.callbacks.playing();
  f.navigator.onLine=false;
  f.audio.currentTime=30;
  f.audio.callbacks.pause();
  const retryFromOldPlayer=f.window.callbacks.online;
  f.state.authEpoch++;
  f.window.callbacks['storiesonhand:account-changed']();
  f.navigator.onLine=true;
  await retryFromOldPlayer();
  assert.deepEqual(f.writes,[]);
});

test('an offline completion cannot overwrite a newer device position on reconnect',async()=>{
  const f=setup(true,true);
  await f.open();
  f.audio.callbacks.playing();
  f.navigator.onLine=false;
  f.audio.currentTime=90;
  f.audio.ended=true;
  await f.audio.callbacks.ended();
  assert.equal(f.writes.length,0);
  f.navigator.onLine=true;
  await f.window.callbacks.online();
  assert.match(f.status.textContent,/updated in another player/);
  assert.equal(f.writes.length,1);
  assert.equal(f.reads.length,1);
});
