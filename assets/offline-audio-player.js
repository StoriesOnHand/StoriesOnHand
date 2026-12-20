/* Playback uses a local Blob, so browser seek never requires a network request. */
'use strict';
const statusNode=document.querySelector('#offline-status');
const rowsNode=document.querySelector('#offline-parts');
const section=document.querySelector('#offline-playback');
const player=section.querySelector('audio');
let active=null,url=null,saveQueue=Promise.resolve(),last=0,started=false,generation=0;
const status=text=>{statusNode.textContent=text;};
function save(ended=false,force=false){
  if(!active||!started||!Number.isFinite(player.duration)||player.duration<=0||player.duration>172800)return;
  if(!force&&Date.now()-last<15000)return;
  const row=active,position=Math.min(player.duration,Math.max(0,player.currentTime)),duration=player.duration;
  if(!Number.isFinite(position))return;
  last=Date.now();
  saveQueue=saveQueue.then(async()=>{
    const saved=await OfflineAudio.update(row.key,row.owner,current=>{
      current.position=position;current.duration=duration;current.finished=ended;
      current.dirty=true;current.sequence++;return true;
    });
    if(!saved&&active?.key===row.key){close(false);await load();}
  }).catch(()=>status('This browser could not save the offline position.'));
}
function close(shouldSave=true){
  generation++;
  if(shouldSave)save(player.ended,true);
  active=null;started=false;
  player.pause();player.removeAttribute('src');player.load();
  if(url)URL.revokeObjectURL(url);
  url=null;section.hidden=true;
}
async function play(key){
  close();
  const current=generation;
  await saveQueue;
  const row=(await OfflineAudio.list()).find(item=>item.key===key);
  if(current!==generation)return;
  if(!row){status('This offline part was removed.');return;}
  active=row;last=Date.now();
  document.querySelector('#offline-title').textContent=row.title+' · '+row.label;
  section.hidden=false;
  url=URL.createObjectURL(row.blob);
  player.src=url;
  player.onloadedmetadata=()=>{
    if(active===row&&!row.finished&&row.position>0&&row.position<player.duration)player.currentTime=row.position;
  };
  void player.play().catch(()=>status('Saved audio is ready. Press Play to begin.'));
}
async function load(){
  const rows=await OfflineAudio.list();
  rowsNode.replaceChildren();
  status(rows.length?'Select a saved part. Progress stays on this device until you sync it.':'No audiobooks are saved on this browser.');
  for(const row of rows){
    const card=document.createElement('article'),label=document.createElement('strong'),selection=document.createElement('button'),remove=document.createElement('button');
    label.textContent=row.title+' · '+row.label+(row.conflict?' · Sync conflict':row.dirty?' · Unsynced':'');
    selection.textContent='Play saved part';selection.onclick=()=>play(row.key).catch(()=>status('This offline part could not be opened.'));
    remove.textContent='Remove';remove.onclick=async()=>{
      if(!window.confirm('Remove this saved part? Any progress not synced will be lost.'))return;
      if(active?.key===row.key)close(false);
      await OfflineAudio.remove(row.key,row.owner);await load();
    };
    card.append(label,document.createElement('br'),selection,remove);rowsNode.append(card);
  }
}
player.addEventListener('playing',()=>{started=true;});
player.addEventListener('timeupdate',()=>save(player.ended));
player.addEventListener('pause',()=>save(player.ended,true));
player.addEventListener('ended',async()=>{
  const next=active?.nextKey,turned=generation;
  save(true,true);await saveQueue;
  if(next&&generation===turned&&(await OfflineAudio.list()).some(row=>row.key===next)&&generation===turned)
    await play(next);
});
player.addEventListener('seeked',()=>save(false,true));
window.addEventListener('pagehide',()=>save(player.ended,true));
if(typeof BroadcastChannel!=='undefined'){
  const account=new BroadcastChannel('soh-offline-audio-account');
  account.onmessage=()=>{close(false);void load().catch(()=>status('The offline library could not be opened.'));};
}
window.addEventListener('storage',event=>{if(event.key==='soh-offline-audio-owner-changed'){close(false);void load().catch(()=>status('The offline library could not be opened.'));}});
load().catch(error=>status(error.message));
