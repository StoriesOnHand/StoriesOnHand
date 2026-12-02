'use strict';

window.openNativeAudio=async function(identity,edition,title,label){
  if(!Number.isSafeInteger(identity)||identity<1||!/^[0-9a-f]{64}$/.test(edition)||state.demo)return;
  const host=$('#detail-content'),dialog=$('#detail-dialog'),version=beginDialog({push:true}),epoch=state.authEpoch;
  const path=`/api/catalog/${identity}/audio/${edition}`;
  const sameAccount=()=>state.authEpoch===epoch;
  const current=()=>sameAccount()&&dialogVersion===version&&dialog.open;
  host.innerHTML='<section class="reading-picker"><p role="status">Opening audiobook…</p></section>';
  try{
    const saved=await api(path+'/position');
    if(!current())return;
    host.innerHTML=`<section class="book-reader native-audio"><header><button class="close-dialog" data-close aria-label="Close player">${icon('close')}</button>
      <span class="eyebrow">Audiobook</span><h2>${escape(title)}</h2><p>${escape(label)}</p></header>
      <audio controls preload="metadata" aria-label="Audiobook playback"></audio>
      <div class="dialog-actions"><label>Speed<select data-native-audio-rate><option value="0.75">0.75×</option><option value="1" selected>1×</option><option value="1.25">1.25×</option><option value="1.5">1.5×</option><option value="2">2×</option></select></label>
        <a class="secondary" href="${path}/stream?download=1">Download this file</a></div>
      <details data-audio-chapters><summary>Chapters</summary><div data-audio-chapter-list aria-live="polite"></div></details>
      <p class="subtle" role="status" data-audio-status></p></section>`;
    const panel=host.querySelector('.native-audio'),audio=panel.querySelector('audio'),status=panel.querySelector('[data-audio-status]');
    let revision=saved.revision, last=saved.finished?0:saved.position, finished=false, dirty=false,
      pending=null, writing=false, blocked=false, disposed=false, lastQueued=Date.now(), started=false;
    status.textContent=saved.position&&!saved.finished?'Resuming from your last saved position.':'Progress is saved to your account.';
    async function write(){
      if(writing)return;
      writing=true;
      try{
        while(pending&&!blocked&&sameAccount()){
          const entry=pending;pending=null;
          const result=await api(path+'/position',{method:'POST',body:{...entry,revision}});
          revision=result.revision;
          if(current())status.textContent='Listening position saved.';
        }
      }catch(error){
        pending=null;blocked=true;
        if(current())status.textContent=error.message;
      }finally{writing=false;}
    }
    function record(force=false,ended=false){
      if(blocked||disposed||!sameAccount()||!started||!Number.isFinite(audio.duration)||audio.duration<=0)return;
      const position=Math.min(audio.duration,Math.max(0,audio.currentTime));
      if(!Number.isFinite(position))return;
      if(Math.abs(position-last)>=1||ended!==finished)dirty=true;
      if(!dirty||(!force&&Date.now()-lastQueued<15000))return;
      last=position;finished=ended;dirty=false;lastQueued=Date.now();
      pending={position,duration:audio.duration,finished:ended};
      void write();
    }
    const dispose=()=>{
      if(disposed)return;
      record(true,audio.ended);
      disposed=true;
      observer.disconnect();
      dialog.removeEventListener('close',dispose);
      window.removeEventListener('storiesonhand:account-changed',dispose);
      audio.pause();audio.removeAttribute('src');audio.load();
    };
    const observer=new MutationObserver(()=>{if(!panel.isConnected||!current())dispose();});
    observer.observe(host,{childList:true});
    dialog.addEventListener('close',dispose);
    window.addEventListener('storiesonhand:account-changed',dispose);
    panel.querySelector('[data-native-audio-rate]').onchange=event=>{audio.playbackRate=Number(event.currentTarget.value);};
    const chapterPanel=panel.querySelector('[data-audio-chapters]');
    const chapterList=panel.querySelector('[data-audio-chapter-list]');
    let checked=false;
    chapterPanel.addEventListener('toggle',async()=>{
      if(!chapterPanel.open||checked||!current())return;
      checked=true;chapterList.textContent='Checking for embedded chapters…';
      try{
        const data=await api(path+'/chapters');
        if(!current())return;
        if(!data.items.length){chapterList.textContent='This file has no embedded chapters.';return;}
        chapterList.textContent='';
        const select=document.createElement('select');
        select.setAttribute('aria-label','Choose chapter');
        select.add(new Option('Jump to a chapter',''));
        for(const item of data.items)select.add(new Option(item.title,String(item.start)));
        select.onchange=()=>{
          if(select.value&&Number.isFinite(audio.duration)&&Number(select.value)<audio.duration)audio.currentTime=Number(select.value);
          select.value='';
        };
        chapterList.append(select);
      }catch(error){checked=false;if(current())chapterList.textContent=error.message;}
    });
    audio.addEventListener('loadedmetadata',()=>{
      if(!current()||!Number.isFinite(audio.duration)||!last||last>=audio.duration)return;
      audio.currentTime=last;
    },{once:true});
    audio.addEventListener('playing',()=>{started=true;});
    audio.addEventListener('timeupdate',()=>record(false,audio.ended));
    audio.addEventListener('seeked',()=>record(true,audio.ended));
    audio.addEventListener('pause',()=>record(true,audio.ended));
    audio.addEventListener('ended',()=>record(true,true));
    audio.addEventListener('error',()=>{if(current())status.textContent='This browser could not play the file. Try downloading it or opening it in another player.';});
    audio.src=path+'/stream';
  }catch(error){
    if(current())host.innerHTML=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close">${icon('close')}</button><p role="alert">${escape(error.message)}</p></section>`;
  }
};
document.addEventListener('click',event=>{
  const button=event.target.closest('[data-native-audio-edition]');
  if(button)void window.openNativeAudio(Number(button.dataset.nativeAudioTitle),button.dataset.nativeAudioEdition,
                                       button.dataset.nativeAudioName,button.dataset.nativeAudioLabel);
});
