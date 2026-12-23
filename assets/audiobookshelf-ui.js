/* Audiobook library controls. Listening accounts remain owned by Audiobookshelf. */
async function mountAudiobooks(main,id){
  main.innerHTML=settingsPage('Audiobooks','Connect your listening library, verify available books and keep its catalog in sync.','<section id="audiobook-page"><p class="subtle">Loading audiobook libraries…</p></section>');
  const root=$('#audiobook-page'),epoch=state.authEpoch,user=state.user?.id,demo=!!state.demo;
  const current=()=>root.isConnected&&id===state.renderId&&epoch===state.authEpoch&&user===state.user?.id;
  let page=1,sequence=0,timer;
  try{
    const raw=demo?{configured:false,settings:{enabled:false,libraries:[],notifyImports:false},libraries:[],operation:{state:'idle',message:'Fictional, read-only demo.'}}:await api('/api/admin/audiobookshelf');
    const info={...raw,settings:{enabled:false,libraries:[],notifyImports:false,...(raw?.settings||{})},libraries:Array.isArray(raw?.libraries)?raw.libraries:[],operation:raw?.operation||{state:'idle',message:''}};
    if(!current())return;
    root.innerHTML=`${!info.configured?'<section class="setup-panel"><div class="panel-body"><h3>Connect Audiobookshelf</h3><p>Add its API key and browser address under Connections, then choose the libraries to sync here.</p><a class="secondary" href="/settings/server" data-nav="server">Open connections</a></div></section>':''}${info.error?`<p class="error" role="alert">${escape(info.error)}</p>`:''}<form id="audiobook-preferences" class="setup-panel"><div class="panel-body"><label class="inline-check"><input type="checkbox" name="enabled" ${info.settings.enabled?'checked':''} ${demo||!info.configured?'disabled':''}>Sync selected audiobook libraries</label><fieldset><legend>Audiobookshelf libraries</legend>${info.libraries.length?info.libraries.map(library=>`<label class="inline-check"><input type="checkbox" name="library" value="${escape(library.id)}" ${info.settings.libraries.includes(library.id)?'checked':''} ${demo?'disabled':''}>${escape(library.name)}</label>`).join(''):'<p class="subtle">Connected, accessible book libraries appear here.</p>'}</fieldset><label class="inline-check"><input type="checkbox" name="notifyImports" ${info.settings.notifyImports?'checked':''} ${demo||!info.configured?'disabled':''}>Ask Audiobookshelf to rescan after a new audiobook is imported</label><p class="subtle">Book availability requires matching metadata and readable audio files in your mounted folders. Existing listening accounts, progress and audio files stay as they are.</p><button class="primary" type="submit" ${demo||!info.configured?'disabled':''}>Save audiobook preferences</button><p role="status" id="audiobook-save-status"></p></div></form><section class="setup-panel"><div class="panel-body"><h3>Library status</h3><p id="audiobook-operation" role="status">${escape(info.operation.message)}</p><p class="subtle" id="audiobook-last-sync">${info.lastSync?'Last sync: '+escape(new Date(info.lastSync.at).toLocaleString())+' · '+info.lastSync.count+' books':'No audiobook metadata has been synced yet.'}</p><div class="subtitle-row-actions"><button class="secondary" type="button" data-audiobook-action="refresh" ${demo||!info.configured?'disabled':''}>Sync books now</button><button class="secondary" type="button" data-audiobook-action="rescan" ${demo||!info.configured?'disabled':''}>Rescan in Audiobookshelf</button><button class="text-button" type="button" id="audiobook-refresh">Refresh status</button></div><p class="subtle">A rescan asks Audiobookshelf to check its existing folders. It does not move or delete files.</p></div></section><details class="setup-panel"><summary>Books are listed but not recognized?</summary><div class="panel-body"><p>Both apps need to see the same audio files. Identical container paths work automatically. If paths differ, add an Audiobookshelf mapping under Library folders → Library matching.</p><a href="/settings/libraries" data-nav="libraries">Review folder mappings</a> · <a href="/help#audiobook-libraries" target="_blank" rel="noopener">Audiobook help ↗</a></div></details><div class="section-heading"><h3>Synced audiobooks</h3></div><div id="audiobook-rows" aria-live="polite"></div><nav class="pagination" id="audiobook-pages" aria-label="Synced audiobook pages"></nav>`;
    root.querySelector('#audiobook-preferences').addEventListener('submit',async event=>{
      event.preventDefault();if(!current()||demo)return;
      const form=event.currentTarget,button=form.querySelector('button'),notice=root.querySelector('#audiobook-save-status');button.disabled=true;
      try{
        const libraries=info.libraries.length?[...form.querySelectorAll('[name="library"]:checked')].map(input=>input.value):info.settings.libraries;
        const result=await api('/api/admin/audiobookshelf/settings',{method:'POST',body:{enabled:form.elements.enabled.checked,libraries,notifyImports:form.elements.notifyImports.checked}});
        if(current()){notice.textContent=result.message;await load();}
      }catch(error){if(current())notice.textContent=error.message;}
      finally{if(current())button.disabled=false;}
    });
    async function load(){
      clearTimeout(timer);const requestId=++sequence;
      try{
        const [status,books]=demo?[info,{items:[],page:1,totalPages:1,total:0}]:await Promise.all([api('/api/admin/audiobookshelf'),api('/api/admin/audiobookshelf/books?page='+page)]);
        if(!current()||requestId!==sequence)return;page=books.page;
        root.querySelector('#audiobook-operation').textContent=status.error||status.operation.message;
        if(status.lastSync)root.querySelector('#audiobook-last-sync').textContent='Last sync: '+new Date(status.lastSync.at).toLocaleString()+' · '+status.lastSync.count+' books';
        root.querySelector('#audiobook-rows').innerHTML=books.items.length?`<div class="subtitle-list">${books.items.map(book=>`<article class="subtitle-row"><header><div><strong>${escape(book.title)}</strong><div class="subtle">${escape((book.authors||[]).join(', '))}</div></div><span class="status ${book.mapped?'ready':''}">${book.mapped?'Files verified':'Check folders'}</span></header><p class="subtle">${book.narrators?.length?'Narrated by '+escape(book.narrators.join(', '))+' · ':''}${book.audioTracks} audio files${book.duration?' · '+Math.round(book.duration/60)+' minutes':''}</p><button class="secondary" type="button" data-audiobook-edit="${escape(book.id)}">Edit metadata…</button></article>`).join('')}</div>`:'<div class="empty"><h3>No synced audiobooks yet</h3><p>Choose libraries above, save your preferences and sync their books.</p></div>';
        root.querySelector('#audiobook-pages').innerHTML=`<button class="secondary" type="button" data-audiobook-page="${page-1}" ${page<=1?'disabled':''}>Previous</button><span>Page ${page} of ${books.totalPages} · ${books.total} books</span><button class="secondary" type="button" data-audiobook-page="${page+1}" ${page>=books.totalPages?'disabled':''}>Next</button>`;
        if(['queued','running'].includes(status.operation.state))timer=setTimeout(()=>{if(current()&&requestId===sequence)load();},5000);
      }catch(error){if(current()&&requestId===sequence)root.querySelector('#audiobook-operation').textContent=error.message;}
    }
    root.querySelector('#audiobook-refresh').addEventListener('click',load);
    root.addEventListener('click',async event=>{
      const paging=event.target.closest('[data-audiobook-page]');if(paging){page=Number(paging.dataset.audiobookPage);load();return;}
      const edit=event.target.closest('[data-audiobook-edit]');if(edit&&!demo&&current()){audiobookMetadataDialog(edit.dataset.audiobookEdit,load);return;}
      const button=event.target.closest('[data-audiobook-action]');if(!button||demo||!current())return;button.disabled=true;
      try{const result=await api('/api/admin/audiobookshelf/'+button.dataset.audiobookAction,{method:'POST',body:{}});if(current()){root.querySelector('#audiobook-operation').textContent=result.message;await load();}}
      catch(error){if(current())root.querySelector('#audiobook-operation').textContent=error.message;}
      finally{if(current())button.disabled=false;}
    });
    await load();
  }catch(error){if(current())root.textContent=error.message;}
}

async function audiobookMetadataDialog(identity,reload){
  const version=beginDialog({push:true}),host=document.querySelector('#detail-content');
  host.innerHTML='<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Edit audiobook metadata</h2><p role="status">Loading Audiobookshelf metadata…</p></section>';
  const panel=host.firstElementChild,status=panel.querySelector('[role=status]'),epoch=state.authEpoch;
  const current=()=>panel.isConnected&&version===dialogVersion&&epoch===state.authEpoch;
  const endpoint='/api/admin/audiobookshelf/books/'+encodeURIComponent(identity)+'/metadata';
  const fields={title:'Title',subtitle:'Subtitle',description:'Description',publisher:'Publisher',publishedYear:'Published year',language:'Language'};
  try{
    const {fields:original}=await api(endpoint);if(!current())return;
    status.textContent='Audio files and listening progress are not changed.';
    panel.insertAdjacentHTML('beforeend',`<form>${Object.entries(fields).map(([field,label])=>`<label>${label}${field==='description'?`<textarea name="${field}" maxlength="8000">${escape(original[field])}</textarea>`:`<input name="${field}" maxlength="${field==='publishedYear'?20:field==='language'?80:500}" value="${escape(original[field])}" ${field==='title'?'required':''}>`}</label>`).join('')}<button class="secondary" type="submit">Preview changes</button></form><div data-metadata-preview aria-live="polite"></div>`);
    const form=panel.querySelector('form'),preview=panel.querySelector('[data-metadata-preview]');
    form.addEventListener('input',()=>preview.replaceChildren());
    form.addEventListener('submit',async event=>{
      event.preventDefault();preview.replaceChildren();const button=form.querySelector('button');button.disabled=true;
      const changes=Object.fromEntries([...new FormData(form)].filter(([field,value])=>value!==original[field]));
      try{
        const review=await api(endpoint,{method:'POST',body:{changes}});if(!current())return;
        if(Object.keys(fields).some(field=>form.elements[field].value!==(changes[field]??original[field])))return;
        status.textContent='Review the fields that will change.';
        preview.innerHTML=`<dl>${Object.entries(review.after).map(([field,value])=>`<dt>${escape(fields[field])}</dt><dd><del>${escape(review.before[field]||'(blank)')}</del><br><ins>${escape(value||'(blank)')}</ins></dd>`).join('')}</dl><button class="primary" type="button">Save in Audiobookshelf</button>`;
        const confirm=preview.querySelector('button');confirm.onclick=async()=>{
          confirm.disabled=true;
          try{const result=await api(endpoint,{method:'POST',body:{changes,preview:review.preview}});if(current()){panel.querySelector('form').remove();preview.replaceChildren();status.textContent=result.message;reload();}}
          catch(error){if(current()){status.textContent=error.message;confirm.disabled=false;}}
        };
      }catch(error){if(current())status.textContent=error.message;}
      finally{if(current())button.disabled=false;}
    });
  }catch(error){if(current())status.textContent=error.message;}
}

// The member key is read once, cleared immediately, and never kept in client storage.
document.addEventListener('click',async event=>{
  const button=event.target.closest('[data-audiobook-progress]');if(!button||state.demo)return;
  const endpoint='/api/catalog/'+Number(button.dataset.audiobookCatalog)+'/audiobookshelf/'+encodeURIComponent(button.dataset.audiobookProgress)+'/progress';
  const version=beginDialog({push:true}),host=document.querySelector('#detail-content'),epoch=state.authEpoch;
  host.innerHTML='<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Listening progress</h2><p role="status">Loading your saved progress…</p><form hidden><p>Copy your position to Stories on Hand. This does not change Audiobookshelf or save the key.</p><p class="subtle" data-progress-server></p><label>Your own Audiobookshelf API key<input type="password" name="key" autocomplete="off" maxlength="4096" required></label><button class="primary" type="submit">Import my position</button></form><div data-native-progress-review></div></section>';
  const panel=host.firstElementChild,status=panel.querySelector('[role=status]'),form=panel.querySelector('form');
  const current=()=>panel.isConnected&&version===dialogVersion&&epoch===state.authEpoch;
  const display=progress=>status.textContent=!progress?'Nothing imported yet.':progress.finished?'Finished · saved in Stories on Hand.':`${Math.floor(progress.position/60)} min ${String(Math.floor(progress.position)%60).padStart(2,'0')} sec · ${Math.round(100*progress.position/Math.max(1,progress.duration))}% listened`;
  try{
    const saved=await api(endpoint);if(!current())return;display(saved.progress);
    if(!saved.context||location.protocol!=='https:'&&!['localhost','127.0.0.1'].includes(location.hostname)){
      status.textContent+=' Import is available only over HTTPS.';return;
    }
    let context=saved.context;
    form.querySelector('[data-progress-server]').textContent='This key is sent once to the connected Audiobookshelf server'+(saved.server?' ('+saved.server+')':'')+'.';
    form.hidden=false;
    form.onsubmit=async submission=>{
      submission.preventDefault();const submit=form.querySelector('button');submit.disabled=true;status.textContent='Checking your Audiobookshelf position…';
      const review=panel.querySelector('[data-native-progress-review]');review.replaceChildren();
      const key=form.elements.key.value;form.reset();
      try{
        const result=await api(endpoint,{method:'POST',body:{key,context}});
        if(!current())return;
        context=result.context;display(result.progress);
        if(result.nativePreview){
          const message=document.createElement('p');
          const local=result.nativePreview;
          const seconds=Math.floor(local.position);
          const time=Math.floor(seconds/60)+':'+String(seconds%60).padStart(2,'0');
          const position=local.parts>1?'Part '+local.part+' of '+local.parts+' at '+time:time;
          message.textContent='Resume '+local.title+' at '+position+'. Existing Stories on Hand playback progress will be kept.';
          const confirm=document.createElement('button');confirm.type='button';confirm.className='secondary';confirm.textContent='Use this position in Stories on Hand';
          review.append(message,confirm);
          confirm.onclick=async()=>{
            if(!current()||!confirm.isConnected)return;
            confirm.disabled=true;
            try{
              const saved=await api(endpoint+'/native-transfer',{method:'POST',body:{preview:result.nativePreview.preview}});
              if(current()){review.replaceChildren();status.textContent=saved.message;}
            }catch(error){if(current()){review.replaceChildren();status.textContent=error.message;}}
          };
        }else if(result.progress){
          const message=document.createElement('p');
          message.textContent='The source position was saved. It can only be applied to the player when the local recording matches and does not already have progress.';
          review.append(message);
        }
      }
      catch(error){if(current())status.textContent=error.message;}
      finally{if(current())submit.disabled=false;}
    };
  }catch(error){if(current())status.textContent=error.message;}
});
