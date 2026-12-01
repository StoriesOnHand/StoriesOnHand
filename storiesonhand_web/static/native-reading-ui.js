'use strict';
async function nativeReadingSettings(target,id){
  try{const data=await api('/api/admin/native-reading');if(id!==state.renderId||!target.isConnected)return;
    const epoch=state.authEpoch;
    target.innerHTML=`<div class="panel-heading"><div><h2>Built-in reading sources</h2><p>Search public series pages and import permitted chapters.</p></div></div>
      <form id="native-reading-settings" class="panel-body">
        <fieldset ${state.demo?'disabled':''}>${data.sources.map(source=>`<label class="inline-check"><input type="checkbox" name="sources" value="${escape(source.id)}" ${source.enabled?'checked':''}>${escape(source.name)}${source.matureGrantRequired?' · individual mature-reading grant required':''}</label>`).join('')}
          <div data-mangadex-options><label class="inline-check"><input type="checkbox" name="dataSaver" ${data.mangadexDataSaver?'checked':''}>Use smaller MangaDex images</label>
          <p class="subtle">Saves bandwidth on new chapter downloads. Original images are the default.</p></div>
          <p class="subtle">Only copy material you are permitted to download. Some sources may require a subscription or sign-in.</p>
          <button class="secondary" type="submit">Save reading sources</button>
        </fieldset><p role="status" id="native-reading-feedback"></p>
      </form>`;
    const form=target.querySelector('form'),feedback=form.querySelector('[role=status]');
    const mangadex=form.querySelector('[value=mangadex]');
    const syncOptions=()=>{form.querySelector('[data-mangadex-options]').hidden=!mangadex?.checked;};
    syncOptions();
    mangadex?.addEventListener('change',syncOptions);
    form.onsubmit=async event=>{
      event.preventDefault();
      const sources=[...form.querySelectorAll('[name=sources]:checked')].map(input=>input.value);
      const fieldset=form.querySelector('fieldset');
      if(fieldset.disabled)return;
      fieldset.disabled=true;
      try{
        const saved=await api('/api/admin/native-reading',{method:'POST',body:{sources,mangadexDataSaver:form.elements.dataSaver.checked}});
        if(epoch!==state.authEpoch||id!==state.renderId||!form.isConnected)return;
        state.nativeReadingSources=sources;
        feedback.textContent=saved.message;
      }catch(error){if(form.isConnected)feedback.textContent=error.message;}
      finally{if(form.isConnected)fieldset.disabled=!!state.demo;}
    };
  }catch(e){if(target.isConnected)target.innerHTML='<div class="panel-body"><p class="subtle">'+escape(e.message)+'</p></div>';}
}

function nativeSeriesLink(){
  beginDialog({push:true});$('#detail-content').innerHTML=`<section class="connection-editor"><button class="close-dialog" data-close aria-label="Close series link">${icon('close')}</button><h2>Add a reading series</h2><p class="subtle">Paste a series or chapter link from an enabled reading source. This checks its metadata; it starts no download.</p><form id="native-series-link"><label>Series or chapter address<input name="url" type="url" required maxlength="1000" autocomplete="off" placeholder="https://www.webtoons.com/en/…"></label><button class="secondary" type="submit">Find series</button><p id="native-series-feedback" role="status"></p></form></section>`;

}
document.addEventListener('click',event=>{if(event.target.closest('[data-native-series-link]'))nativeSeriesLink();});

document.addEventListener('submit',async event=>{if(event.target.id!=='native-series-link')return;event.preventDefault();const form=event.target,button=form.querySelector('button[type=submit]');button.disabled=true;try{const data=await api('/api/reading-source/resolve',{method:'POST',body:{url:form.elements.url.value}});state.cards.set(data.item.catalogId,data.item);form.elements.url.setAttribute('value',form.elements.url.value);button.disabled=false;await showDetails(data.item.catalogId,true);}catch(error){if(form.isConnected){$('#native-series-feedback').textContent=error.message;button.disabled=false;}}});

async function reviewNativeMigration(identity){
  beginDialog({push:true});
  const panel=$('#detail-content'),epoch=state.authEpoch,version=dialogVersion;
  panel.innerHTML=`<section class="connection-editor"><button class="close-dialog" data-close aria-label="Close source review">${icon('close')}</button><h2>Review built-in source</h2>
    <p>Future chapters can use the publisher directly. Existing chapters, files and requests stay with this library record.</p>
    <p role="status">Checking the connector and publisher chapter lists…</p><div data-cutover-review></div></section>`;
  const result=panel.querySelector('[data-cutover-review]'),status=panel.querySelector('[role=status]');
  const current=()=>epoch===state.authEpoch&&version===dialogVersion&&result.isConnected;
  const path='/api/admin/native-reading/'+identity+'/migration/';
  try{
    const data=await api(path+'preview',{method:'POST',body:{}});
    if(!current())return;
    status.textContent=data.source+' lists '+data.nativeChapters+' chapters. The connector lists '+data.connectorChapters+'.';
    result.innerHTML=`<p><strong>${escape(data.publisherTitle)}</strong><br>${escape(data.publisherUrl)}</p>
      <p>Only newly listed chapters after ${escape(String(data.through))} will be eligible. Earlier gaps must be handled separately.</p>
      <form><label>Type “${escape(data.title)}” to switch sources<input name="confirmation" required autocomplete="off"></label>
        <button type="submit" class="primary">Switch future chapters</button></form>`;
    const form=result.querySelector('form'),button=form.querySelector('button');
    form.onsubmit=async event=>{
      event.preventDefault();if(button.disabled)return;
      button.disabled=true;
      try{
        await api(path+'apply',{method:'POST',body:{review:data.review,confirmation:form.elements.confirmation.value}});
        if(current()){toast('Future chapters now use '+data.source+'.');await showDetails(identity,false);}
      }catch(error){if(current())status.textContent=error.message;}
      finally{if(current())button.disabled=false;}
    };
  }catch(error){if(current())status.textContent=error.message;}
}
document.addEventListener('click',event=>{
  const trigger=event.target.closest('[data-native-migration]');
  if(trigger)void reviewNativeMigration(Number(trigger.dataset.nativeMigration));
});
function nativeChapterControls(identity,data){
  const migrated=data.protectedThrough!=null;
  const scopeNote=migrated?'<p class="subtle">Only new chapters after '+escape(String(data.protectedThrough))+' are eligible after the source switch.</p>':'';
  if(data.wholeSeries)return migrated?scopeNote:'<p class="subtle">You are monitoring all chapters.</p>';
  const ranges=data.chapterRanges.map(([first,last])=>first===last?String(first):first+'–'+last);
  return `<div class="chapter-controls">${scopeNote}
    ${ranges.length?`<p>Monitoring chapters ${escape(ranges.join(', '))}</p>`:''}
    <button class="primary" type="button" data-monitor-all-chapters="${identity}">${migrated?'Monitor future chapters':'Monitor all chapters'}</button>
    <details><summary>${ranges.length?'Add another chapter range':'Choose a chapter range'}</summary>
      <form data-native-chapter-range="${identity}">
        <label>First chapter<input name="first" type="number" required min="0" max="999999" step="0.001"></label>
        <label>Last chapter<input name="last" type="number" required min="0" max="999999" step="0.001"></label>
        <small>Use the same number for one chapter. New releases within your ranges are included.</small>
        <button class="secondary" type="submit">Monitor range</button>
      </form>
    </details>
  </div>`;
}

async function submitChapterScope(button,identity,selection){
  if(button.disabled)return;
  const epoch=state.authEpoch,version=dialogVersion;
  button.disabled=true;
  try{
    const result=await api('/api/requests',{method:'POST',body:{catalogId:identity,chapterSelection:selection}});
    if(epoch!==state.authEpoch||version!==dialogVersion||!button.isConnected)return;
    toast(result.message);
    await showChapters(identity,1,false);
  }catch(error){
    if(epoch===state.authEpoch&&version===dialogVersion&&button.isConnected)toast(error.message);
  }finally{if(button.isConnected)button.disabled=false;}
}

document.addEventListener('click',event=>{
  const button=event.target.closest('[data-monitor-all-chapters]');
  if(button)void submitChapterScope(button,Number(button.dataset.monitorAllChapters),'all');
});
document.addEventListener('submit',event=>{
  const form=event.target;
  if(!form.matches('[data-native-chapter-range]'))return;
  event.preventDefault();
  const first=form.elements.first.valueAsNumber,last=form.elements.last.valueAsNumber;
  if(!Number.isFinite(first)||!Number.isFinite(last)||first>last){toast('Choose a last chapter at or after the first.');return;}
  void submitChapterScope(form.querySelector('button[type=submit]'),Number(form.dataset.nativeChapterRange),{from:first,through:last});
});
