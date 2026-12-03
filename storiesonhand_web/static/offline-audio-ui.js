/* The signed-in app prepares downloads and syncs saved offline positions. */
'use strict';
const OfflineAudioUI=(()=>{
  const flag='soh-offline-audio-opt-in',changeKey='soh-offline-audio-owner-changed';
  const supported=OfflineAudio.supported&&'serviceWorker' in navigator;
  let syncing=false;
  const owner=()=>state.user?.id==null?null:String(state.user.id);
  function optedIn(){
    try{return localStorage.getItem(flag)==='1';}catch{return false;}
  }
  async function selectOwner(id){
    if(!await OfflineAudio.account(id))return;
    try{localStorage.setItem(changeKey,String(Date.now()));}catch{}
    if(typeof BroadcastChannel!=='undefined'){
      const message=new BroadcastChannel('soh-offline-audio-account');
      message.postMessage('account changed');message.close();
    }
  }
  function menu(){
    const node=document.querySelector('#account-menu');
    if(!supported||!node||!optedIn()||state.demo||!owner()||node.querySelector('[data-offline-sync]'))return;
    node.insertAdjacentHTML('beforeend','<button type="button" role="menuitem" data-offline-sync>Sync offline progress</button><a role="menuitem" href="/offline-audiobooks/">Offline audiobooks</a>');
  }
  async function install(){
    const registration=await navigator.serviceWorker.register('/offline-audiobooks/worker.js',{scope:'/offline-audiobooks/'});
    if(registration.active)return;
    const worker=registration.installing||registration.waiting;
    if(!worker)throw Error('The offline player could not be prepared.');
    await new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>stop(new Error('Offline setup did not finish. Try again.')),20000);
      function stop(error){
        clearTimeout(timer);worker.removeEventListener('statechange',ready);
        if(error)reject(error);else resolve();
      }
      function ready(){
        if(worker.state==='activated')stop();
        if(worker.state==='redundant')stop(new Error('The browser could not cache the offline player.'));
      }
      worker.addEventListener('statechange',ready);ready();
    });
  }
  async function download(identity,parts,title,onProgress=()=>{}){
    const id=owner(),epoch=state.authEpoch;
    const current=()=>id!==null&&owner()===id&&epoch===state.authEpoch&&!state.demo;
    if(!supported||!current())throw Error('Offline audio requires a signed-in secure browser.');
    if(!parts.length||parts.length>OfflineAudio.COUNT||
        parts.some(part=>!(/^[a-f0-9]{64}$/).test(part.edition)))
      throw Error('Choose up to 24 verified parts.');
    localStorage.setItem(flag,'1');
    await selectOwner(id);
    await install();
    const entries=[];
    let bytes=0;
    for(const part of parts){
      if(!current())throw Error('The signed-in account changed.');
      const path='/api/catalog/'+identity+'/audio/'+part.edition;
      const position=await api(path+'/position?offline=1');
      if(position.owner!==id||!current())throw Error('The signed-in account changed.');
      onProgress(entries.length+1,parts.length);
      const response=await fetch(path+'/stream?offline=1',{credentials:'same-origin',cache:'no-store',redirect:'error'});
      if(response.status!==200||response.headers.get('X-SOH-Audio-Owner')!==id||!current()){
        await response.body?.cancel();
        if(response.status===413)throw Error('A part exceeds the 256 MiB offline limit. You can still download the file normally.');
        throw Error('This audiobook is no longer available to your account.');
      }
      const length=Number(response.headers.get('Content-Length'));
      if(!Number.isSafeInteger(length)||!length||length>OfflineAudio.LIMIT||bytes+length>OfflineAudio.TOTAL){
        await response.body?.cancel();
        throw Error('This recording exceeds the offline size limit. Save fewer parts, or download files directly.');
      }
      const blob=await response.blob();
      if(!current())throw Error('The signed-in account changed.');
      if(blob.size!==length||!/^audio\//.test(blob.type))throw Error('The offline download did not contain a complete audio file.');
      bytes+=length;
      const next=parts[entries.length+1];
      entries.push({key:identity+'/'+part.edition,owner:id,catalogId:identity,edition:part.edition,title,label:part.label,blob,
        nextKey:next?identity+'/'+next.edition:null,position:position.position,duration:position.duration,finished:position.finished,
        revision:position.revision,sequence:0,dirty:false});
    }
    if(!current())throw Error('The signed-in account changed.');
    await OfflineAudio.putMany(entries);
    menu();
  }
  async function clear(){
    if(supported&&optedIn())await selectOwner(null);
  }
  async function sync(){
    const id=owner(),epoch=state.authEpoch;
    if(!id||!supported||!optedIn()||syncing||state.demo)return;
    const current=()=>owner()===id&&state.authEpoch===epoch;
    syncing=true;
    try{
      let applied=0,conflicts=0,errors=0;
      for(const row of await OfflineAudio.list()){
        if(!current())return;
        if(row.owner!==id||!row.dirty)continue;
        try{
          const result=await api('/api/catalog/'+row.catalogId+'/audio/'+row.edition+'/position',{method:'POST',
            body:{position:row.position,duration:row.duration,finished:row.finished,revision:row.revision}});
          if(!current())return;
          await OfflineAudio.update(row.key,id,stored=>{
            if(stored.revision!==row.revision)return false;
            stored.revision=result.revision;
            if(stored.sequence===row.sequence)stored.dirty=false;
            return true;
          });
          applied++;
        }catch(error){if(error.status===409)conflicts++;else errors++;}
      }
      if(current())toast(`${applied} saved · ${conflicts} newer positions kept · ${errors} not synced`);
    }catch(error){if(current())toast(error.message);}
    finally{syncing=false;}
  }
  window.addEventListener('storiesonhand:account-changed',()=>{
    if(supported&&optedIn())void selectOwner(owner()).catch(()=>{});
  });
  document.addEventListener('click',event=>{
    const control=event.target.closest('[data-offline-sync]');
    if(control)void sync();
  });
  return {supported,download,sync,menu,clear};
})();
