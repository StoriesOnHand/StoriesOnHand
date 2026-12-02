const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');

const source=fs.readFileSync(path.join(__dirname,'..','storiesonhand_web','static','native-audio-ui.js'),'utf8');
function setup(conflict=false){
  function events(node={}){
    const callbacks={};
    return Object.assign(node,{callbacks,addEventListener:(name,fn)=>{callbacks[name]=fn;},removeEventListener:name=>{delete callbacks[name];}});
  }
  const audio=events({duration:90,currentTime:0,ended:false,pause(){this.paused=true;},load(){},removeAttribute(){this.src='';}});
  const status={},rate={},writes=[],chapters=events({open:false}),chapterList={};
  const panel={isConnected:true,querySelector:s=>({
    audio,'[data-audio-status]':status,'[data-native-audio-rate]':rate,
    '[data-audio-chapters]':chapters,'[data-audio-chapter-list]':chapterList
  })[s]};
  const host={querySelector:()=>panel},dialog=events({open:true}),window=events({}),state={demo:false,authEpoch:4};
  const ctx={window,state,dialogVersion:1,document:events({}),$:(s)=>s==='#detail-content'?host:dialog,
    beginDialog:()=>1,escape:String,icon:()=>'',MutationObserver:class{observe(){}disconnect(){}},
    api:async (url,options)=>{
      if(!options)return {revision:'old',position:25,duration:90,finished:false};
      writes.push(JSON.parse(JSON.stringify(options.body)));
      if(conflict)throw Error('This audiobook was updated in another player.');
      return {revision:'next'};
    }};
  vm.runInNewContext(source,ctx);
  return {audio,window,state,status,writes,open:()=>window.openNativeAudio(51,'a'.repeat(64),'Fictional book','Part 2')};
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
