'use strict';

window.openNativeAudio=async function(identity,edition,title,label,continuation=null){
  if(!Number.isSafeInteger(identity)||identity<1||!/^[0-9a-f]{64}$/.test(edition)||state.demo)return;
  const host=$('#detail-content'),dialog=$('#detail-dialog'),version=continuation?.version??beginDialog({push:true}),epoch=state.authEpoch;
  const path=`/api/catalog/${identity}/audio/${edition}`;
  const sameAccount=()=>state.authEpoch===epoch;
  const current=()=>sameAccount()&&dialogVersion===version&&dialog.open;
  host.innerHTML='<section class="reading-picker"><p role="status">Opening audiobook…</p></section>';
  try{
    const saved=await api(path+'/position');
    if(!current())return;
    const parts=Array.isArray(saved.parts)?saved.parts.filter(part=>/^[0-9a-f]{64}$/.test(part.edition)):[];
    const partIndex=parts.findIndex(part=>part.edition===edition),multipart=partIndex>=0&&parts.length>1;
    host.innerHTML=`<section class="book-reader native-audio"><header><button class="close-dialog" data-close aria-label="Close player">${icon('close')}</button>
      <span class="eyebrow">Audiobook</span><h2>${escape(title)}</h2><p>${escape(label)}</p></header>
      ${multipart?`<label>Part ${partIndex+1} of ${parts.length}<select data-audio-part aria-label="Choose audiobook part">
        ${parts.map(part=>`<option value="${part.edition}" ${part.edition===edition?'selected':''}>${escape(part.label)}</option>`).join('')}</select></label>`:''}
      <audio controls preload="metadata" aria-label="Audiobook playback"></audio>
      <div class="dialog-actions"><label>Speed<select data-native-audio-rate><option value="0.75">0.75×</option><option value="1" selected>1×</option><option value="1.25">1.25×</option><option value="1.5">1.5×</option><option value="2">2×</option></select></label>
        <a class="secondary" href="${path}/stream?download=1">Download this file</a></div>
      <details data-audio-chapters><summary>Chapters</summary><div data-audio-chapter-list aria-live="polite"></div></details>
      <p class="subtle" role="status" data-audio-status></p>
      <button type="button" class="secondary" data-audio-retry hidden>Retry saving progress</button>
      ${typeof OfflineAudioUI!=='undefined'&&OfflineAudioUI.supported?`<details><summary>Listen offline</summary>
        <p>Save this part on a private device only. The browser can play it without signing in again until you sign out or switch accounts. Opening the server again lets you sync your position.</p>
        <button type="button" class="secondary" data-audio-offline>Save this part offline</button>
        ${multipart?`<button type="button" class="secondary" data-audio-offline-all>Save all ${parts.length} parts offline</button>`:''}
        <a href="/offline-audiobooks/">Open offline audiobooks</a><p role="status" data-audio-offline-status></p></details>`:''}</section>`;
    const panel=host.querySelector('.native-audio'),audio=panel.querySelector('audio'),status=panel.querySelector('[data-audio-status]');
    let revision=saved.revision, last=saved.finished?0:saved.position, finished=false, dirty=false,
      pending=null, writing=false, blocked=false, disposed=false, lastQueued=Date.now(), started=false, saving=null, reconnect=false;
    status.textContent=saved.position&&!saved.finished?'Resuming from your last saved position.':'Progress is saved to your account.';
    const retryButton=panel.querySelector('[data-audio-retry]');
    const offlineButtons=[panel.querySelector('[data-audio-offline]'),panel.querySelector('[data-audio-offline-all]')].filter(Boolean);
    for(const control of offlineButtons)control.onclick=async()=>{
      if(!current()||disposed)return;
      const note=panel.querySelector('[data-audio-offline-status]');
      offlineButtons.forEach(button=>button.disabled=true);
      try{
        const selected=control.hasAttribute('data-audio-offline-all')?parts:[{edition,label}];
        await OfflineAudioUI.download(identity,selected,title,(part,count)=>{
          if(current()&&!disposed)note.textContent=`Saving part ${part} of ${count} on this browser…`;
        });
        if(current()&&!disposed)note.textContent='Saved. Open Offline audiobooks to play without a connection.';
      }catch(error){if(current()&&!disposed)note.textContent=error.message;}
      finally{if(current()&&!disposed)offlineButtons.forEach(button=>button.disabled=false);}
    };
    function waiting(){
      reconnect=true;
      if(current()&&!disposed){
        status.textContent='Could not save progress online. Keep this player open. We’ll retry when the connection returns.';
        retryButton.hidden=false;
      }
    }
    async function write(){
      if(writing||reconnect)return;
      writing=true;
      try{
        while(pending&&!blocked&&sameAccount()){
          if(!navigator.onLine){waiting();return;}
          const entry=pending;pending=null;
          try{
            const result=await api(path+'/position',{method:'POST',body:{...entry,revision}});
            revision=result.revision;
            if(current()&&!disposed)status.textContent='Listening position saved.';
          }catch(error){
            if(!sameAccount()||error.name==='AbortError'){
              pending=null;return;
            }
            if(!navigator.onLine||error instanceof TypeError){
              // A newer position can arrive while the request is in flight.
              // Preserve that position, even when the earlier save failed.
              pending??=entry;waiting();return;
            }
            pending=null;blocked=true;
            if(current()&&!disposed)status.textContent=error.message;
          }
        }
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
      if(!writing&&!reconnect)saving=write();
    }
    const dispose=()=>{
      if(disposed)return;
      record(true,audio.ended);
      disposed=true;
      observer.disconnect();
      dialog.removeEventListener('close',dispose);
      window.removeEventListener('storiesonhand:account-changed',dispose);
      window.removeEventListener('online',retry);
      if(reconnect)pending=null;
      audio.pause();audio.removeAttribute('src');audio.load();
    };
    const observer=new MutationObserver(()=>{if(!panel.isConnected||!current())dispose();});
    observer.observe(host,{childList:true});
    dialog.addEventListener('close',dispose);
    window.addEventListener('storiesonhand:account-changed',dispose);
    const speed=panel.querySelector('[data-native-audio-rate]');
    speed.value=String(continuation?.rate??1);
    audio.playbackRate=Number(speed.value);
    speed.onchange=event=>{audio.playbackRate=Number(event.currentTarget.value);};
    function changePart(part,autoplay){
      if(!part||part.edition===edition||!current()||disposed)return;
      const rate=audio.playbackRate;
      dispose();
      void window.openNativeAudio(identity,part.edition,title,part.label,{version,rate,autoplay});
    }
    function advance(){
      if(!blocked&&!reconnect&&multipart&&audio.ended)changePart(parts[partIndex+1],true);
    }
    async function retry(){
      if(!current()||disposed||!reconnect||!navigator.onLine)return;
      reconnect=false;retryButton.hidden=true;
      status.textContent='Saving listening position…';
      saving=write();await saving;
      advance();
    }
    retryButton.onclick=retry;
    window.addEventListener('online',retry);
    if(multipart)panel.querySelector('[data-audio-part]').onchange=event=>{
      changePart(parts.find(part=>part.edition===event.currentTarget.value),started&&!audio.ended&&!audio.paused);
    };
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
    audio.addEventListener('ended',async()=>{
      record(true,true);
      await saving;
      advance();
    });
    audio.addEventListener('error',()=>{if(current())status.textContent='This browser could not play the file. Try downloading it or opening it in another player.';});
    audio.src=path+'/stream';
    if(continuation?.autoplay){
      try{await audio.play();}
      catch{if(current()&&!disposed)status.textContent='The next part is ready. Press Play to continue.';}
    }
  }catch(error){
    if(current())host.innerHTML=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close">${icon('close')}</button><p role="alert">${escape(error.message)}</p></section>`;
  }
};
document.addEventListener('click',event=>{
  const button=event.target.closest('[data-native-audio-edition]');
  if(button)void window.openNativeAudio(Number(button.dataset.nativeAudioTitle),button.dataset.nativeAudioEdition,
                                       button.dataset.nativeAudioName,button.dataset.nativeAudioLabel);
});
