/* Native subtitle settings and paged work history. No playback credentials here. */
async function mountSubtitles(main,id){
  main.innerHTML=settingsPage('Subtitles','Find subtitles for your movies and shows, directly from supported providers.',`<section id="subtitle-page"><p class="subtle">Loading subtitle preferences…</p></section>`);
  const root=$('#subtitle-page'),epoch=state.authEpoch,user=state.user?.id;
  const current=()=>root.isConnected&&id===state.renderId&&epoch===state.authEpoch&&user===state.user?.id;
  const selectedTitle=new URLSearchParams(window.location.search).get('title');
  const titleEndpoint=/^[1-9][0-9]{0,14}$/.test(selectedTitle||'')?'/api/admin/catalog/'+selectedTitle+'/subtitles/preferences':null;
  if(selectedTitle!==null&&!titleEndpoint){root.textContent='Choose a valid title to edit its subtitle preferences.';return;}
  const drafts=new Map();
  function rememberDrafts(jobs){for(const row of jobs.querySelectorAll?.('[data-subtitle-row]')||[]){drafts.set(row.dataset.subtitleRow,{choice:row.querySelector('[data-subtitle-choice]')?.value,fields:[...(row.querySelectorAll?.('[data-timing]')||[])].map(field=>[field.dataset.timing,field.value]),open:[...(row.querySelectorAll?.('details')||[])].map(detail=>detail.open)});}}
  function restoreDrafts(jobs){for(const row of jobs.querySelectorAll?.('[data-subtitle-row]')||[]){const saved=drafts.get(row.dataset.subtitleRow);if(!saved)continue;const choice=row.querySelector('[data-subtitle-choice]');if(choice&&saved.choice!==undefined&&(!choice.options||[...choice.options].some(option=>option.value===saved.choice)))choice.value=saved.choice;for(const [key,value] of saved.fields){const field=row.querySelector('[data-timing="'+key+'"]');if(field)field.value=value;}[...(row.querySelectorAll?.('details')||[])].forEach((detail,n)=>{if(saved.open[n]!==undefined)detail.open=saved.open[n];});}}
  const demo=!!state.demo;let page=1,filter='all',generation=0,rows=[],timer;
  const names={queued:'Queued',searching:'Searching',downloading:'Downloading',missing:'No match yet',review:'Choose a release',preview:'Review timing',available:'Available',skipped:'Skipped by preference',failed:'Needs attention',blocked:'Access changed',cancelled:'Cancelled'};
  const disabled=demo?'disabled':'';
  try{
    const settings=demo?{enabled:false,languages:['en'],hearing:'any',forced:false,languagesAvailable:{en:'English',es:'Spanish',fr:'French'},providers:[{name:'Gestdown',configured:true,scope:'TV with verified TVDB identities'},{name:'OpenSubtitles',configured:false,scope:'Movies and television'},{name:'SubDL',configured:false,scope:'Movies and television · free API key'}]}:await api('/api/admin/subtitles/settings');
    if(!current())return;
    if(titleEndpoint&&!demo){
      Object.assign(settings,await api(titleEndpoint));
    }
    if(!current())return;
    root.innerHTML=`${demo?'<p class="settings-note">Fictional, read-only demo. Provider access and file changes are disabled.</p>':''}${titleEndpoint?`<h3>${escape(settings.title||'Title preferences')}</h3><p class="subtle">Applies to this title only. Automatic searches also require the server setting.</p>`: ''}<form id="subtitle-preferences" class="setup-panel subtitle-preferences"><div class="panel-body subtitle-preference-body"><label class="subtitle-option"><input type="checkbox" name="enabled" ${settings.enabled?'checked':''} ${disabled}><span><strong>Find missing subtitles automatically</strong><small>Only exact file or release matches download automatically. Other results wait for your review.</small></span></label><fieldset class="subtitle-language-picker"><legend>Subtitle languages</legend><div class="subtitle-language-heading"><p id="subtitle-language-count" role="status"></p><button type="button" class="text-button" id="subtitle-language-refresh" ${disabled}>Refresh list</button></div><div id="subtitle-selected-languages" class="subtitle-language-chips" aria-label="Selected subtitle languages"></div><label class="subtitle-language-search"><span class="sr-only">Search subtitle languages</span><input type="search" id="subtitle-language-search" placeholder="Search languages…" autocomplete="off" aria-controls="subtitle-language-options"></label><div id="subtitle-language-options" class="subtitle-language-options" role="group" aria-label="Available subtitle languages"></div><p id="subtitle-language-note" class="subtle">Choose up to five. The full OpenSubtitles list is included; other providers may support fewer languages.</p></fieldset><div class="subtitle-preference-fields"><label>Caption preference<select name="hearing" ${disabled}><option value="any">Either</option><option value="prefer">Prefer hearing-impaired captions</option><option value="exclude">Exclude hearing-impaired captions</option></select></label><label class="subtitle-option"><input type="checkbox" name="forced" ${settings.forced?'checked':''} ${disabled}><span><strong>Forced subtitles only</strong><small>Translate foreign-language dialogue only.</small></span></label></div><label class="subtitle-option"><input type="checkbox" name="skipMatchingAudio" ${settings.skipMatchingAudio?'checked':''} ${disabled}><span>Skip ordinary subtitles when matching audio is available</span></label><label class="subtitle-option"><input type="checkbox" name="autoWhisper" ${settings.autoWhisper?'checked':''} ${disabled}><span><strong>Generate subtitles with Whisper when providers miss the minimum score</strong><small>Transcribes the video's audio track with the speech server or command configured under Connections.</small></span></label>${titleEndpoint?'':`<label>Look back for verified subtitle upgrades (days)<input type="number" name="upgradeDays" min="0" max="30" step="1" required value="${Number(settings.upgradeDays||0)}" ${disabled}><small>0 turns this off. A stronger video-file hash match saves a separate subtitle. Original files are kept.</small></label>`}<details class="subtitle-provider-info"><summary>Providers & download limits</summary><div>${settings.providers.map(provider=>`<p><strong>${escape(provider.name)}</strong> · ${provider.configured?'Connected':'Not connected'}<br><span class="subtle">${escape(provider.scope)}</span></p>`).join('')}<a href="/settings/server" data-nav="server">Manage subtitle connections ↗</a><p class="subtle">Searches send title identifiers, release names and video hashes to providers. Provider download allowances apply. Pausing acquisition also pauses subtitle downloads. Existing video and subtitle files are kept.</p></div></details><div class="subtitle-save-row"><button type="submit" class="primary" ${disabled}>Save preferences</button>${titleEndpoint?'<button id="subtitle-inherit" type="button" class="secondary">Use folder or server defaults</button>':''}<p id="subtitle-save-status" role="status"></p></div></div></form><div class="section-heading"><h3>Subtitle activity</h3><button type="button" class="text-button" id="subtitle-refresh">Refresh</button></div><div class="subtitle-toolbar"><label>Status<select id="subtitle-status"><option value="all">All statuses</option>${Object.entries(names).map(([value,title])=>`<option value="${value}">${title}</option>`).join('')}</select></label><a href="/help#subtitles" target="_blank" rel="noopener">Subtitle help ↗</a></div><div id="subtitle-jobs" aria-live="polite"></div><nav class="pagination" aria-label="Subtitle activity pages" id="subtitle-pages"></nav>`;
    if(!demo&&!titleEndpoint){mountSubtitleProviders(root,current,settings.providers||[],settings.providerAccounts||[]);mountSubtitleTranslation(root,current);}
    if(!demo&&titleEndpoint){
      const box=document.createElement('section');box.className='setup-panel';box.innerHTML='<div class="panel-body"><h4>Find missing subtitles</h4><p class="subtle">Queue automatic searches for imported videos that have no subtitle yet. Only exact matches save automatically. Leave the season empty for the whole title.</p><form data-subtitle-queue-form class="folder-form"><label>Season<input type="number" name="season" min="0" max="99" step="1" placeholder="All seasons"></label><button class="secondary" type="submit">Queue searches</button></form><p role="status" data-subtitle-queue-status></p></div>';
      root.querySelector('#subtitle-preferences').insertAdjacentElement('afterend',box);
      const form=box.querySelector('[data-subtitle-queue-form]'),status=box.querySelector('[data-subtitle-queue-status]');
      form.addEventListener('submit',async event=>{
        event.preventDefault();if(state.demo||!current())return;const raw=form.elements.season.value.trim(),season=raw===''?null:Number(raw);
        if(season!==null&&(!Number.isInteger(season)||season<0||season>99)){status.textContent='Enter a season number between 0 and 99, or leave it empty.';return;}
        form.querySelectorAll('button,input').forEach(control=>control.disabled=true);
        try{const result=await api('/api/admin/catalog/'+selectedTitle+'/subtitles/queue',{method:'POST',body:season===null?{}:{season}});if(current())status.textContent=result.message||'Subtitle searches queued.';}
        catch(error){if(current())status.textContent=error.message;}
        finally{if(current())form.querySelectorAll('button,input').forEach(control=>control.disabled=false);}
      });
    }
    const selectedLanguages=new Set(settings.languages),languageSearch=root.querySelector('#subtitle-language-search'),languageOptions=root.querySelector('#subtitle-language-options'),selectedChips=root.querySelector('#subtitle-selected-languages');
    const form=root.querySelector('#subtitle-preferences'),folderProfiles=settings.folderProfiles||[];
    let serverLanguages=[...selectedLanguages];
    if(!titleEndpoint&&folderProfiles.length){
      const field=form.querySelector('.subtitle-language-picker');
      field.insertAdjacentHTML('beforebegin',`<label>Language profile<select id="subtitle-folder-profile"><option value="">Server defaults</option>${folderProfiles.map(folder=>`<option value="${folder.id}">${escape(folder.name)}</option>`).join('')}</select></label><p class="subtle" id="subtitle-profile-note"></p>`);
      root.querySelector('#subtitle-folder-profile').addEventListener('change',event=>{
        const folder=folderProfiles.find(row=>String(row.id)===event.target.value);
        selectedLanguages.clear();(folder?folder.languages:serverLanguages).forEach(code=>selectedLanguages.add(code));
        for(const code of selectedLanguages)if(!settings.languagesAvailable[code])settings.languagesAvailable[code]=code;
        for(const input of [form.elements.enabled,form.elements.hearing,form.elements.forced,form.elements.skipMatchingAudio,form.elements.autoWhisper,form.elements.upgradeDays].filter(Boolean)){
          input.disabled=!!folder;input.closest('label').hidden=!!folder;
        }
        root.querySelector('#subtitle-profile-note').textContent=folder?'Only languages change for this folder. Clear all selections to use server defaults. Title-specific preferences take precedence.':'';
        root.querySelector('#subtitle-save-status').textContent='';renderLanguages();
      });
    }
    const searchable=value=>String(value).normalize('NFD').replace(/[\u0300-\u036f]/g,'').toLowerCase();
    function renderLanguages(){
      const query=searchable(languageSearch.value||'').trim(),entries=Object.entries(settings.languagesAvailable).sort((a,b)=>a[1].localeCompare(b[1])),visible=entries.filter(([code,name])=>searchable(name+' '+code).includes(query));
      root.querySelector('#subtitle-language-count').textContent=selectedLanguages.size+' of 5 selected · '+entries.length+' available';
      selectedChips.innerHTML=[...selectedLanguages].map(code=>`<button type="button" class="subtitle-language-chip" data-remove-language="${escape(code)}" aria-label="Remove ${escape(settings.languagesAvailable[code]||code)}" ${disabled}>${escape(settings.languagesAvailable[code]||code)}<span aria-hidden="true">×</span></button>`).join('')||'<span class="subtle">No languages selected</span>';
      languageOptions.innerHTML=visible.length?visible.map(([code,name])=>`<label class="subtitle-language-choice"><input type="checkbox" data-subtitle-language="${escape(code)}" ${selectedLanguages.has(code)?'checked':''} ${demo||selectedLanguages.size>=5&&!selectedLanguages.has(code)?'disabled':''}><span>${escape(name)}</span><small>${escape(code)}</small></label>`).join(''):'<p class="subtitle-language-empty">No languages match your search.</p>';
    }
    renderLanguages();languageSearch.addEventListener('input',renderLanguages);
    languageOptions.addEventListener('change',event=>{
      const input=event.target,code=input.dataset.subtitleLanguage;if(demo||!current()||!Object.hasOwn(settings.languagesAvailable,code))return;
      if(input.checked&&selectedLanguages.size<5)selectedLanguages.add(code);else selectedLanguages.delete(code);renderLanguages();
      // Restore keyboard focus after replacing the filtered list.
      languageOptions.querySelector('[data-subtitle-language="'+code+'"]')?.focus();
    });
    selectedChips.addEventListener('click',event=>{const button=event.target.closest('[data-remove-language]');if(demo||!current()||!button)return;selectedLanguages.delete(button.dataset.removeLanguage);renderLanguages();languageSearch.focus();});
    root.querySelector('#subtitle-language-refresh').addEventListener('click',async event=>{
      if(demo||!current())return;const button=event.currentTarget;button.disabled=true;
      try{const data=await api('/api/admin/subtitles/settings?refreshLanguages=1');if(!current())return;settings.languagesAvailable={...Object.fromEntries([...selectedLanguages].map(code=>[code,settings.languagesAvailable[code]||code])),...data.languagesAvailable};renderLanguages();root.querySelector('#subtitle-language-note').textContent=data.languageCatalogRefreshed?'Language list updated from OpenSubtitles. Choose up to five.':'OpenSubtitles could not refresh the list. The complete saved catalog is still available.';}
      catch(error){if(current())root.querySelector('#subtitle-language-note').textContent=error.message;}
      finally{if(current())button.disabled=false;}
    });
    root.querySelector('[name="hearing"]').value=settings.hearing;
    root.querySelector('#subtitle-preferences').addEventListener('submit',async event=>{
      event.preventDefault();if(demo||!current())return;
      const form=event.currentTarget,button=form.querySelector('[type="submit"]'),notice=root.querySelector('#subtitle-save-status');button.disabled=true;
      try{
        const languages=[...selectedLanguages];
        const folder=folderProfiles.find(row=>String(row.id)===root.querySelector('#subtitle-folder-profile')?.value);
        if(folder){
          const result=await api('/api/admin/subtitles/folders/'+folder.id,{method:'POST',body:{languages}});
          folder.languages=languages;if(current())notice.textContent=result.message;return;
        }
        if(!languages.length||languages.length>5)throw new Error('Choose one to five subtitle languages.');
        const result=await api(titleEndpoint||'/api/admin/subtitles/settings',{method:'POST',body:{enabled:form.elements.enabled.checked,languages,hearing:form.elements.hearing.value,forced:form.elements.forced.checked,...(form.elements.skipMatchingAudio?.checked?{skipMatchingAudio:true}:{}),...(form.elements.autoWhisper?.checked?{autoWhisper:true}:{}),...(form.elements.upgradeDays?{upgradeDays:Number(form.elements.upgradeDays.value)}:{})}});
        if(!titleEndpoint)serverLanguages=languages;
        if(current())notice.textContent=result.message;
      }catch(error){if(current())notice.textContent=error.message;}
      finally{if(current())button.disabled=false;}
    });
    if(titleEndpoint){
      const form=root.querySelector('#subtitle-preferences');
      while(form.nextElementSibling)form.nextElementSibling.remove();
      const inheritButton=root.querySelector('#subtitle-inherit');
      inheritButton.disabled=demo;
      inheritButton.onclick=async event=>{
        if(demo||!current())return;
        event.currentTarget.disabled=true;
        try{
          const result=await api(titleEndpoint,{method:'POST',body:{inherit:true}});
          if(current()){toast(result.message);await mountSubtitles(main,id);}
        }catch(error){if(current()){toast(error.message);root.querySelector('#subtitle-inherit').disabled=false;}}
      };
      return;
    }
    async function load(){
      clearTimeout(timer);const sequence=++generation;
      try{
        const result=demo?{items:[],page:1,totalPages:1,total:0}:await api('/api/admin/subtitles?'+new URLSearchParams({page:String(page),status:filter}));
        if(!current()||sequence!==generation)return;rows=result.items;page=result.page;
        const jobs=root.querySelector('#subtitle-jobs');rememberDrafts(jobs);for(const key of drafts.keys())if(!rows.some(row=>row.id===key))drafts.delete(key);
        jobs.innerHTML=rows.length?`<div class="subtitle-list">${rows.map(row=>`<article class="subtitle-row" data-subtitle-row="${row.id}"><header><div><strong>${escape(row.title)}</strong><div class="subtle subtitle-filename">${escape(row.file)}</div></div><span class="status ${row.state==='available'?'ready':''}">${escape(names[row.state]||row.state)}</span></header><p>${escape(row.message)}</p>${row.timingPreview?`<details open><summary>${row.upgrade?'Alternate subtitle preview':'Adjusted subtitle preview'}${row.timingPreview.expired?' · Expired':''}</summary><p class="subtle">Review these cues before saving a new subtitle file.</p>${row.timingPreview.after.map((cue,n)=>`<div class="subtitle-timing-cue"><small>Cue ${escape(String(cue.number||n+1))} · Before ${escape(row.timingPreview.before[n]?.timing||'')}</small><p class="subtitle-cue-text">${escape(row.timingPreview.before[n]?.text||'')}</p><small>After ${escape(cue.timing)}</small><p class="subtitle-cue-text">${escape(cue.text)}</p></div>`).join('')}<button class="primary" type="button" data-subtitle-action="confirm" data-subtitle-id="${row.id}" ${row.timingPreview.expired?'disabled':''}>Save reviewed subtitle</button></details>`:''}<div class="subtitle-row-actions"><span class="subtle">${escape(settings.languagesAvailable[row.language]||row.language)}${row.forced?' · Forced':''}</span>${row.excludedCount&&['review','failed','missing','blocked','cancelled'].includes(row.state)?`<button class="text-button" type="button" data-subtitle-action="restore-exclusions" data-subtitle-id="${row.id}">Restore ${row.excludedCount} skipped and search again</button>`:''}${['review','failed','missing','blocked','cancelled'].includes(row.state)?`<button class="text-button" type="button" data-subtitle-action="retry" data-subtitle-id="${row.id}">Search again</button>`:''}${['queued','searching','downloading','preview'].includes(row.state)?`<button class="text-button" type="button" data-subtitle-action="cancel" data-subtitle-id="${row.id}">Cancel</button>`:''}</div>${['review','failed'].includes(row.state)&&row.candidates.length?`<details><summary>Compare subtitle releases</summary><p class="subtle">Choose the same release as your video. Timing has not been verified.</p><label>Subtitle release<select data-subtitle-choice="${row.id}">${row.candidates.map(c=>`<option value="${c.id}">${escape(c.release||'Unnamed release')} · ${escape(c.provider)}${c.hearingImpaired?' · Hearing impaired':''}</option>`).join('')}</select></label>${row.upgrade?`<button class="secondary" type="button" data-subtitle-action="preview-alternate" data-subtitle-id="${row.id}">Preview alternate</button>`:`<button class="secondary" type="button" data-subtitle-action="choose" data-subtitle-id="${row.id}">Get selected subtitle</button>`}<button class="text-button" type="button" data-subtitle-action="exclude" data-subtitle-id="${row.id}">Skip this release for this search</button><button class="text-button" type="button" data-subtitle-action="blacklist" data-subtitle-id="${row.id}">Blacklist this release forever</button><details data-subtitle-timing="${row.id}"><summary>Adjust text and timing</summary><div class="subtitle-timing-fields"><label>Caption layout<select data-timing="caption-layout"><option value="source">Keep original text layout</option><option value="spacing">Clean up repeated spaces and tabs</option><option value="wrap32">Wrap long lines at 32 characters</option><option value="wrap42">Wrap long lines at 42 characters</option></select></label><label>Delay in seconds<input data-timing="offset" type="number" min="-600" max="600" step="0.001" value="0"></label><small>Positive delays captions; negative displays them earlier.</small>${['from','to'].map(key=>`<label>${key==='from'?'Subtitle frame rate':'Video frame rate'}<select data-timing="${key}"><option value="same">Unchanged</option>${['23.976','24','25','29.97','30'].map(fps=>`<option value="${fps}">${fps}</option>`).join('')}</select></label>`).join('')}<details><summary>Match two spoken lines to the video</summary><p>Enter when each line starts in the subtitle and when you hear it in the video, in seconds. Use two lines far apart to correct drift.</p><div class="subtitle-timing-fields">${['First','Second'].map((label,i)=>['Subtitle','Video'].map((track,j)=>`<label>${label} line · ${track}<input type="number" data-timing="anchor-${i}-${j}" min="0" max="172799.999" step="0.001"></label>`).join('')).join('')}</div></details><button class="secondary" type="button" data-subtitle-action="preview" data-subtitle-id="${row.id}">Preview adjusted subtitle</button></div></details></details>`:''}</article>`).join('')}</div>`:'<div class="empty"><h3>No subtitle work here</h3><p>Enable automatic checks, or open a movie or show and choose More → Find subtitles. Only approved writable video folders are used.</p></div>';
        restoreDrafts(jobs);
        root.querySelector('#subtitle-pages').innerHTML=`<button class="secondary" type="button" data-subtitle-page="${page-1}" ${page<=1?'disabled':''}>Previous</button><span>Page ${page} of ${result.totalPages} · ${result.total} jobs</span><button class="secondary" type="button" data-subtitle-page="${page+1}" ${page>=result.totalPages?'disabled':''}>Next</button>`;
      }catch(error){if(current()&&sequence===generation)root.querySelector('#subtitle-jobs').textContent=error.message;}
      finally{if(current()&&sequence===generation&&rows.some(row=>['queued','searching','downloading'].includes(row.state)))timer=setTimeout(()=>{if(current())load();},15000);}
    }
    root.querySelector('#subtitle-status').addEventListener('change',event=>{filter=event.target.value;page=1;load();});
    root.querySelector('#subtitle-refresh').addEventListener('click',load);
    root.addEventListener('click',async event=>{
      const paging=event.target.closest('[data-subtitle-page]');if(paging){page=Number(paging.dataset.subtitlePage);load();return;}
      const button=event.target.closest('[data-subtitle-action]');if(!button||demo||!current())return;
      let action=button.dataset.subtitleAction;const job=button.dataset.subtitleId;button.disabled=true;
      const choice=root.querySelector('[data-subtitle-choice="'+job+'"]');
      try{const fields=root.querySelector('[data-subtitle-timing="'+job+'"]');const body=action==='preview'?{candidateId:choice.value,timing:{offsetMs:Math.round(Number(fields.querySelector('[data-timing="offset"]').value)*1000),fromFps:fields.querySelector('[data-timing="from"]').value,toFps:fields.querySelector('[data-timing="to"]').value}}:['choose','exclude','blacklist'].includes(action)?{candidateId:choice.value}:{};
        if(action==='preview-alternate'){action='preview';body.candidateId=choice.value;body.timing={offsetMs:0,fromFps:'same',toFps:'same'};}
        else if(action==='preview'){
          const anchors=[...fields.querySelectorAll('[data-timing^="anchor-"]')];
          if(anchors.some(input=>input.value!=='')){
            if(anchors.some(input=>input.value===''||!input.validity.valid))throw new Error('Enter all four times in seconds.');
            if(body.timing.offsetMs||body.timing.fromFps!=='same'||body.timing.toFps!=='same')throw new Error('Clear the delay and frame-rate adjustment to use two spoken lines.');
            const ms=anchors.map(input=>Math.round(Number(input.value)*1000));
            body.timing={anchors:[[ms[0],ms[1]],[ms[2],ms[3]]]};
          }
          const layout=fields.querySelector('[data-timing="caption-layout"]').value;
          if(layout!=='source')body.timing.captionLayout=layout;
        }
        await api('/api/admin/subtitles/'+job+'/'+action,{method:'POST',body});if(current())await load();}
      catch(error){if(current())toast(error.message);}
      finally{if(current()&&button.isConnected)button.disabled=false;}
    });
    await load();
  }catch(error){if(current())root.textContent=error.message;}
}

document.addEventListener('click',async event=>{
  const queueButton=event.target.closest('[data-subtitles-queue]');
  if(queueButton&&!state.demo){
    const epoch=state.authEpoch,user=state.user?.id,catalogId=Number(queueButton.dataset.subtitlesQueue);queueButton.disabled=true;
    try{const result=await api('/api/admin/catalog/'+catalogId+'/subtitles/queue',{method:'POST',body:{}});if(epoch===state.authEpoch&&user===state.user?.id)toast(result.message||'Subtitle searches queued.');}
    catch(error){if(epoch===state.authEpoch&&user===state.user?.id)toast(error.message);}
    finally{if(queueButton.isConnected&&epoch===state.authEpoch&&user===state.user?.id)queueButton.disabled=false;}
    return;
  }
  const button=event.target.closest('[data-subtitles-title]');if(!button||state.demo)return;
  const epoch=state.authEpoch,user=state.user?.id,catalogId=Number(button.dataset.subtitlesTitle);
  if(button.hasAttribute('data-subtitles-upgrade')){alternateSubtitleDialog(catalogId);return;}
  button.disabled=true;
  try{
    let offset=0,result;
    // A click queues one bounded file batch; further episodes use automatic checks.
    result=await api('/api/admin/catalog/'+catalogId+'/subtitles/scan',{method:'POST',body:{offset}});
    if(epoch===state.authEpoch&&user===state.user?.id)toast(result.message+(result.hasMore?' More files remain to scan.':''));
  }catch(error){if(epoch===state.authEpoch&&user===state.user?.id)toast(error.message);}
  finally{if(button.isConnected&&epoch===state.authEpoch&&user===state.user?.id)button.disabled=false;}
});

function alternateSubtitleDialog(identity){
  const version=beginDialog({push:true}),epoch=state.authEpoch,host=document.querySelector('#detail-content');
  host.innerHTML='<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Find alternate subtitles</h2><p>Search for a different match where an external subtitle already exists. Review results under Subtitle activity. Existing subtitle files stay in place.</p><button class="primary" type="button" data-scan-alternate>Search for alternates</button><p role="status"></p><a href="/settings/subtitles">Open subtitle activity ↗</a></section>';
  const panel=host.firstElementChild,button=panel.querySelector('[data-scan-alternate]'),notice=panel.querySelector('[role=status]');
  const current=()=>panel.isConnected&&version===dialogVersion&&epoch===state.authEpoch;
  let offset=0;
  button.onclick=async()=>{
    button.disabled=true;
    try{
      const result=await api('/api/admin/catalog/'+identity+'/subtitles/scan',{method:'POST',body:{offset,upgrade:true}});
      if(current()){
        notice.textContent=result.message;offset=result.nextOffset;
        button.hidden=!result.hasMore;button.textContent='Search the next files';
      }
    }catch(error){if(current())notice.textContent=error.message;}
    finally{if(current())button.disabled=false;}
  };
}

function mountSpeechClip(payload,video,identity,offset,current){
  const endpoint='/api/admin/catalog/'+identity+'/subtitles/speech';
  payload.insertAdjacentHTML('beforeend',`<details data-speech-clip><summary>Transcribe speech to subtitles</summary>
    <p>Send only a selected audio clip to the speech server configured in Connections. The video itself is not sent or changed.</p>
    <button type="button" class="secondary" data-speech-probe>Find audio tracks</button><div data-speech-form></div><p role="status"></p></details>`);
  const section=payload.querySelector('[data-speech-clip]'),status=section.querySelector('[role=status]');
  const content=section.querySelector('[data-speech-form]'),probe=section.querySelector('[data-speech-probe]');
  let revision=0;
  video.addEventListener('change',()=>{revision++;content.replaceChildren();status.textContent='';});
  probe.onclick=async()=>{
    const turn=++revision,valid=()=>current()&&section.isConnected&&turn===revision;
    const selection={video:video.value,offset};
    probe.disabled=true;content.replaceChildren();status.textContent='Checking audio tracks…';
    try{
      const info=await api(endpoint,{method:'POST',body:selection});
      if(!valid())return;
      if(!info.configured){status.textContent='Connect an SRT-capable speech server in Connections first.';return;}
      if(!info.tracks.length){status.textContent='No audio tracks were found.';return;}
      status.textContent='';
      content.innerHTML=`<form>
        <label>Audio track<select name="track">${info.tracks.map(track=>`<option value="${track.index}">Track ${track.index} · ${escape(track.language||'Unknown')}${track.commentary?' · Commentary':''}</option>`).join('')}</select></label>
        <label>Start in seconds<input name="start" type="number" min="0" max="43199" value="0" required></label>
        <label>Clip length (seconds)<input name="seconds" type="number" min="1" max="120" value="30" required></label>
        <label>Language code (optional)<input name="language" placeholder="Auto-detect" pattern="[a-z]{2}" maxlength="2"></label>
        <button class="secondary" type="submit">Transcribe clip</button></form><div data-speech-result></div>`;
      const form=content.querySelector('form'),output=content.querySelector('[data-speech-result]');
      let formVersion=0;
      form.addEventListener('input',()=>{formVersion++;output.replaceChildren();status.textContent='';});
      form.onsubmit=async event=>{
        event.preventDefault();
        const version=++formVersion,requestCurrent=()=>valid()&&version===formVersion&&form.isConnected;
        const button=form.querySelector('button');
        if(button.disabled)return;
        button.disabled=true;output.replaceChildren();status.textContent='Transcribing the selected audio…';
        try{
          const clip={connection:info.connection,track:Number(form.elements.track.value),start:Number(form.elements.start.value),
                      seconds:Number(form.elements.seconds.value),language:form.elements.language.value};
          const file=await api(endpoint,{method:'POST',body:{...selection,...clip}});
          if(!requestCurrent())return;
          output.innerHTML=`<pre class="subtitle-cue-text">${escape(file.content.split('\n\n').slice(0,3).join('\n\n'))}</pre><button type="button" class="primary">Download SRT</button>`;
          output.querySelector('button').onclick=()=>{
            if(!requestCurrent())return;
            const url=URL.createObjectURL(new Blob([file.content],{type:'application/x-subrip;charset=utf-8'}));
            const link=document.createElement('a');link.href=url;link.download=file.filename;link.click();
            setTimeout(()=>URL.revokeObjectURL(url),1000);
          };
          status.textContent='Transcription ready. Review the captions before downloading.';
        }catch(error){if(requestCurrent())status.textContent=error.message;}
        finally{if(valid())button.disabled=false;}
      };
    }catch(error){if(valid())status.textContent=error.message;}
    finally{if(current())probe.disabled=false;}
  };
}

function mountEmbeddedSubtitleExport(panel,identity,current){
  const endpoint='/api/admin/catalog/'+identity+'/subtitles/embedded';
  const details=panel.querySelector('[data-embedded-subtitles]'),payload=details.querySelector('div');
  let loaded=false,offset=0;
  async function load(){
    payload.innerHTML='<p role="status">Finding verified video files…</p>';
    try{
      const data=await api(endpoint+'?offset='+offset);
      if(!current())return;
      payload.innerHTML=`<p class="subtle">Download a text track or recognize a window from a Blu-ray PGS image track. Neither changes the video.</p>
        ${data.items.length?`<label>Video<select>${data.items.map(video=>`<option value="${escape(video.id)}">${escape(video.name)}</option>`).join('')}</select></label>
          <button type="button" class="secondary" data-probe-embedded>Find embedded tracks</button>`:'<p>No verified videos on this page.</p>'}
        ${offset?'<button type="button" class="secondary" data-embedded-page="-20">Previous files</button>':''}
        ${data.hasMore?'<button type="button" class="secondary" data-embedded-page="20">More files</button>':''}
        <p role="status"></p><div data-embedded-tracks></div>
        <details data-pgs-window hidden><summary>PGS OCR window</summary><p>Choose a short interval with up to 16 captions. English is included in the container. Other languages need the corresponding Tesseract data. Review and correct recognized text.</p>
          <label>Start (seconds)<input data-ocr-start type="number" min="0" max="43199" step="1" value="0" required></label>
          <label>Length (seconds)<input data-ocr-length type="number" min="1" max="300" step="1" value="45" required></label>
          <label>Tesseract language code<input data-ocr-language value="eng" maxlength="8" pattern="[a-z]{3}(?:_[a-z]{3,4})?" required></label></details>`;
      payload.querySelectorAll('[data-embedded-page]').forEach(button=>button.onclick=()=>{offset+=Number(button.dataset.embeddedPage);load();});
      const video=payload.querySelector('select'),probe=payload.querySelector('[data-probe-embedded]');
      if(!video)return;
      mountSpeechClip(payload,video,identity,offset,current);
      const tracks=payload.querySelector('[data-embedded-tracks]'),status=payload.querySelector('[role=status]');
      const windowSettings=payload.querySelector('[data-pgs-window]');
      let generation=0;
      video.onchange=()=>{generation++;tracks.replaceChildren();status.textContent='';windowSettings.hidden=true;};
      probe.onclick=async()=>{
        const choose={video:video.value,offset},revision=++generation;
        const valid=()=>current()&&video.isConnected&&revision===generation;
        probe.disabled=true;tracks.replaceChildren();status.textContent='Reading embedded tracks…';
        try{
          const result=await api(endpoint,{method:'POST',body:choose});
          if(!valid())return;
          status.textContent=result.tracks.length?'':'No embedded subtitle tracks were found.';
          windowSettings.hidden=!result.tracks.some(track=>track.codec==='hdmv_pgs_subtitle');
          for(const track of result.tracks){
            const pgs=track.codec==='hdmv_pgs_subtitle';
            const control=document.createElement('button');
            control.type='button';control.className='secondary';control.disabled=!track.exportable&&!pgs;
            control.textContent=`Track ${track.index} · ${track.language||'Unknown language'}${track.forced?' · Forced':''}${track.hearingImpaired?' · SDH':''}${track.exportable?' · Download SRT':pgs?' · OCR selected window':' · Unsupported image format'}`;
            control.onclick=async()=>{
              control.disabled=true;
              status.textContent=pgs?'Recognizing image captions locally…':'Extracting text track…';
              try{
                const fields=pgs?[...windowSettings.querySelectorAll('input')]:[];
                if(fields.some(field=>!field.reportValidity()))return;
                const ocr=pgs?{start:Number(fields[0].value),seconds:Number(fields[1].value),language:fields[2].value}:null;
                const file=await api(endpoint,{method:'POST',body:{...choose,track:track.index,...(ocr?{ocr}:{})}});
                if(!valid())return;
                const url=URL.createObjectURL(new Blob([file.content],{type:'application/x-subrip;charset=utf-8'}));
                const link=document.createElement('a');link.href=url;link.download=file.filename;link.click();
                setTimeout(()=>URL.revokeObjectURL(url),1000);
                status.textContent='Subtitle export ready. The video was not changed.';
              }catch(error){if(valid())status.textContent=error.message;}
              finally{control.disabled=false;}
            };
            tracks.append(control);
          }
        }catch(error){if(valid())status.textContent=error.message;}
        finally{probe.disabled=false;}
      };
    }catch(error){
      if(current()){payload.querySelector('[role=status]').textContent=error.message;loaded=false;}
    }
  }
  details.addEventListener('toggle',()=>{if(details.open&&!loaded){loaded=true;void load();}});
}

async function localSubtitleDialog(identity){
  const version=beginDialog({push:true}),host=document.querySelector('#detail-content'),epoch=state.authEpoch;
  const endpoint='/api/admin/catalog/'+identity+'/subtitles/local';
  let offset=0;
  async function load(){
    host.innerHTML='<section class="profile-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Adjust an existing subtitle</h2><p role="status">Finding matching SRT files…</p></section>';
    const panel=host.firstElementChild,current=()=>panel.isConnected&&epoch===state.authEpoch&&version===dialogVersion&&document.querySelector('#detail-dialog').open;
    try{
      const data=await api(endpoint+'?offset='+offset);if(!current())return;
      const rates=['same','23.976','24','25','29.97','30'].map(rate=>`<option value="${rate}">${rate==='same'?'Keep unchanged':rate}</option>`).join('');
      panel.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>Adjust an existing subtitle</h2><p class="subtle">Preview the corrected timing and download a new SRT. Your library copy stays in place.</p>${data.items.length?`<form><label>Subtitle<select name="subtitle">${data.items.map(row=>`<option value="${escape(row.id)}">${escape(row.name)} · ${escape(row.video)}</option>`).join('')}</select></label><div class="folder-form"><label>Delay (seconds)<input name="delay" type="number" min="-600" max="600" step="0.001" value="0" required></label><label>Subtitle frame rate<select name="fromFps">${rates}</select></label><label>Video frame rate<select name="toFps">${rates}</select></label></div><button class="secondary" type="submit">Preview timing</button></form>`:'<p>No matching, readable SRT files on this page.</p>'}<div class="dialog-actions">${offset?'<button class="secondary" data-subtitle-page="-20">Previous files</button>':''}${data.hasMore?'<button class="secondary" data-subtitle-page="20">More files</button>':''}</div><p role="status"></p><div data-local-subtitle-preview></div><details data-embedded-subtitles><summary>Export an embedded text track</summary><div></div></details>`;
      mountEmbeddedSubtitleExport(panel,identity,current);
      panel.querySelectorAll('[data-subtitle-page]').forEach(button=>button.onclick=()=>{offset+=Number(button.dataset.subtitlePage);load();});
      const form=panel.querySelector('form');if(!form)return;
      const status=panel.querySelector('[role=status]'),preview=panel.querySelector('[data-local-subtitle-preview]'),submit=form.querySelector('button');
      let revision=0;
      form.addEventListener('input',()=>{revision++;preview.replaceChildren();});
      form.onsubmit=async event=>{
        event.preventDefault();const currentPreview=++revision;submit.disabled=true;preview.replaceChildren();
        const body={id:form.elements.subtitle.value,offset,
          timing:{offsetMs:Math.round(Number(form.elements.delay.value)*1000),fromFps:form.elements.fromFps.value,toFps:form.elements.toFps.value}};
        try{
          const result=await api(endpoint,{method:'POST',body});if(!current()||revision!==currentPreview)return;
          status.textContent='';
          preview.innerHTML=`<div class="folder-form">${[['Before',result.before],['After',result.after]].map(([label,cues])=>`<div><h3>${label}</h3>${cues.map(cue=>`<p><strong>${escape(cue.timing)}</strong><br>${escape(cue.text)}</p>`).join('')}</div>`).join('')}</div><button class="primary" type="button">Download corrected SRT</button>`;
          const download=preview.querySelector('button');
          download.onclick=async()=>{
            download.disabled=true;
            try{
              const file=await api(endpoint,{method:'POST',body:{...body,previewId:result.previewId}});
              if(!current()||revision!==currentPreview)return;
              const url=URL.createObjectURL(new Blob([file.content],{type:'application/x-subrip;charset=utf-8'}));
              const link=document.createElement('a');link.href=url;link.download=file.filename;link.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
            }catch(error){if(current())status.textContent=error.message;}
            finally{download.disabled=false;}
          };
        }catch(error){if(current()&&revision===currentPreview)status.textContent=error.message;}
        finally{submit.disabled=false;}
      };
    }catch(error){if(current())panel.querySelector('[role=status]').textContent=error.message;}
  }
  await load();
}

document.addEventListener('click',event=>{
  const button=event.target.closest('[data-adjust-local-subtitle]');
  if(button&&!state.demo)localSubtitleDialog(Number(button.dataset.adjustLocalSubtitle));
});

function subtitleTranslationInput(raw){
  const all=raw.replace(/^\uFEFF/u,'').replace(/\r\n?/g,'\n').trim().split(/\n\s*\n/);
  if(!all.length||all.length>2500)throw Error('Choose an SRT with up to 2,500 cues.');
  let previous=-1;
  const stamp=value=>{
    const [hours,minutes,seconds,millis]=value.split(/[:,]/).map(Number);
    if(hours>47||minutes>59||seconds>59)throw Error('The SRT has invalid timecodes.');
    return ((hours*60+minutes)*60+seconds)*1000+millis;
  };
  return all.map(block=>{
    const [index,timing,...caption]=block.split('\n');
    const times=/^(\d{2}:\d{2}:\d{2},\d{3})\s+-->\s+(\d{2}:\d{2}:\d{2},\d{3})$/.exec((timing||'').trim());
    const text=caption.join(' ').replace(/<[^<>]*>/g,'').replace(/\s+/g,' ').trim();
    if(!/^\d+$/.test(index.trim())||!times||!text||text.length>3000||text.includes('\0'))throw Error('The SRT has an invalid cue.');
    const start=stamp(times[1]),end=stamp(times[2]);
    if(start<previous||end<=start)throw Error('The SRT cue order or timing is invalid.');
    previous=start;
    return {timing:times[1]+' --> '+times[2],text};
  });
}

function subtitleTranslationBatches(parsed){
  const batches=[];let batch=[],size=0;
  for(const cue of parsed){
    if(batch.length===48||size+cue.text.length>4500){batches.push(batch);batch=[];size=0;}
    batch.push(cue.text);size+=cue.text.length;
  }
  if(batch.length)batches.push(batch);
  return batches;
}

function mountSubtitleProviders(root,current,providers,accounts){
  const prefs=root.querySelector('#subtitle-preferences');
  const rows=providers.length?providers:[{id:'opensubtitles',name:'OpenSubtitles',configured:false},{id:'subdl',name:'SubDL',configured:false}];
  prefs.insertAdjacentHTML('afterend',`<details class="setup-panel" data-subtitle-providers><summary>Subtitle provider keys</summary><div class="panel-body"><p class="subtle">Keys are stored encrypted and never shown again. OpenSubtitles and SubDL are external metadata services; no Connections card is needed.</p>${rows.map(row=>`<div class="subtitle-provider-row" data-subtitle-provider="${escape(row.id)}"><div><strong>${escape(row.name)}</strong><span class="status ${row.configured?'ready':''}" data-provider-status>${row.configured?'Configured':'Not configured'}</span></div><form class="folder-form" data-provider-form="${escape(row.id)}"><label>${escape(row.name)} API key<input type="password" name="api_key" autocomplete="off" placeholder="${row.configured?'Leave blank to keep the saved key':'Paste API key'}" ${state.demo?'disabled':''}></label><button class="secondary" type="submit" ${state.demo?'disabled':''}>Save key</button>${row.configured?`<button class="text-button" type="button" data-clear-provider="${escape(row.id)}" ${state.demo?'disabled':''}>Remove saved key</button>`:''}</form></div>`).join('')}<p role="status" data-provider-status-message></p><div data-subtitle-embedded></div><div data-subtitle-accounts></div><div data-subtitle-blacklist></div></div></details>`);
  const section=root.querySelector('[data-subtitle-providers]'),notice=section.querySelector('[data-provider-status-message]');
  const embeddedSection=section.querySelector('[data-subtitle-embedded]'),accountsSection=section.querySelector('[data-subtitle-accounts]'),blacklistSection=section.querySelector('[data-subtitle-blacklist]');
  function renderBlacklist(rows){blacklistSection.innerHTML=`<h4>Blacklisted subtitles</h4><p class="subtle">Releases you blacklisted are never offered again, in any search. Remove one to allow it again.</p>${rows.length?`<div class="subtitle-account-list">${rows.map(row=>`<div class="subtitle-provider-row" data-blacklist-row="${row.id}"><div><strong>${escape(row.release||('File '+row.fileId))}</strong> <span class="subtle">${escape(row.provider)}${row.language?' · '+escape(row.language):''}</span></div><button class="text-button" type="button" data-blacklist-remove="${row.id}" ${state.demo?'disabled':''}>Remove from blacklist</button></div>`).join('')}</div>`:'<p class="subtle">Nothing is blacklisted.</p>'}`;}
  (async function(){try{const data=await api('/api/admin/subtitles/blacklist');if(current())renderBlacklist(data.blacklist||[]);}catch(error){blacklistSection.innerHTML='<p class="subtle">Blacklisted subtitles are unavailable right now.</p>';}})();
  blacklistSection.addEventListener('click',async event=>{const button=event.target.closest('[data-blacklist-remove]');if(!button||state.demo||!current())return;button.disabled=true;try{const data=await api('/api/admin/subtitles/blacklist/'+encodeURIComponent(button.dataset.blacklistRemove),{method:'DELETE'});if(!current())return;notice.textContent=data.message||'Subtitle release removed from the blacklist.';renderBlacklist(data.blacklist||[]);}catch(error){if(current())notice.textContent=error.message;}});
  function renderEmbedded(){const row=providers.find(p=>p.id==='embedded')||{configured:false};embeddedSection.innerHTML=`<div class="subtitle-provider-row" data-subtitle-provider="embedded"><div><strong>Embedded subtitles</strong> <span class="status ${row.configured?'ready':''}" data-embedded-status>${row.configured?'Extract from video files':'Off'}</span></div><label class="subtitle-option"><input type="checkbox" data-embedded-toggle ${row.configured?'checked':''} ${state.demo?'disabled':''}><span><small>Use text subtitle tracks already inside the video file when providers have no match.</small></span></label></div>`;}
  function renderAccounts(){const rows=accounts||[];accountsSection.innerHTML=`<h4>Additional provider accounts</h4><p class="subtle">Add several accounts for the same provider. Every enabled account is searched, and each download uses the account that found it.</p>${rows.length?`<div class="subtitle-account-list">${rows.map(row=>`<div class="subtitle-provider-row" data-subtitle-account="${escape(row.id)}"><div><strong>${escape(row.name||row.kind)}</strong> <span class="subtle">${escape(row.kind)} · ${row.configured?'Configured':'Not configured'}${row.enabled===false?' · disabled':''}</span></div><button class="text-button" type="button" data-account-remove="${escape(row.id)}" ${state.demo?'disabled':''}>Remove account</button></div>`).join('')}</div>`:''}<form class="folder-form" data-account-form><label>Provider<select name="kind"><option value="opensubtitles">OpenSubtitles</option><option value="subdl">SubDL</option></select></label><label>Account name<input type="text" name="name" maxlength="80" placeholder="e.g. backup account"></label><label>API key<input type="password" name="api_key" autocomplete="off" ${state.demo?'disabled':''}></label><label>Custom address (optional)<input type="url" name="url" placeholder="Leave empty for the default"></label><button class="secondary" type="submit" ${state.demo?'disabled':''}>Add account</button></form>`;}
  renderEmbedded();renderAccounts();
  async function refreshAccounts(result){if(Array.isArray(result.accounts)){accounts=result.accounts;renderAccounts();}}
  async function save(id,body){
    if(state.demo||!current())return;
    section.querySelectorAll('button,input').forEach(control=>control.disabled=true);
    try{
      const result=await api('/api/admin/subtitles/providers/'+encodeURIComponent(id),{method:'POST',body});
      if(!current())return;
      notice.textContent=result.message||'Subtitle provider saved.';
      for(const row of result.providers||[]){
        const block=section.querySelector('[data-subtitle-provider="'+row.id+'"]');if(!block)continue;
        const status=block.querySelector('[data-provider-status]');if(status){status.textContent=row.configured?'Configured':'Not configured';status.classList.toggle('ready',!!row.configured);}
        const input=block.querySelector('input[name="api_key"]');if(input)input.value='';
      }
    }catch(error){if(current())notice.textContent=error.message;}
    finally{if(current())section.querySelectorAll('button,input').forEach(control=>control.disabled=state.demo);}
  }
  section.addEventListener('submit',event=>{
    event.preventDefault();const form=event.target.closest('[data-provider-form]');if(!form)return;
    const input=form.querySelector('input[name="api_key"]'),value=input.value.trim();
    const configured=section.querySelector('[data-subtitle-provider="'+form.dataset.providerForm+'"] [data-provider-status]')?.textContent==='Configured';
    if(!value&&!configured){notice.textContent='Enter an API key first.';return;}
    save(form.dataset.providerForm,value?{api_key:value}:{});
  });
  section.addEventListener('click',event=>{
    const button=event.target.closest('[data-clear-provider]');if(!button)return;
    save(button.dataset.clearProvider,{clear:true});
  });
  section.addEventListener('change',async event=>{
    const toggle=event.target.closest('[data-embedded-toggle]');if(!toggle||state.demo||!current())return;
    toggle.disabled=true;
    try{const result=await api('/api/admin/subtitles/providers/embedded',{method:'POST',body:{enabled:toggle.checked}});if(!current())return;notice.textContent=toggle.checked?'Embedded subtitle extraction turned on.':'Embedded subtitle extraction turned off.';for(const row of result.providers||[]){if(row.id!=='embedded')continue;const status=section.querySelector('[data-embedded-status]');if(status){status.textContent=row.configured?'Extract from video files':'Off';status.classList.toggle('ready',!!row.configured);}}}
    catch(error){if(current())notice.textContent=error.message;}
    finally{if(current())toggle.disabled=state.demo;}
  });
  section.addEventListener('submit',async event=>{
    const form=event.target.closest('[data-account-form]');if(!form)return;
    event.preventDefault();if(state.demo||!current())return;
    const value=form.elements.api_key.value.trim();
    if(!value){notice.textContent='Enter an API key first.';return;}
    const body={kind:form.elements.kind.value,api_key:value};
    if(form.elements.name.value.trim())body.name=form.elements.name.value.trim();
    if(form.elements.url.value.trim())body.url=form.elements.url.value.trim();
    form.querySelectorAll('button,input,select').forEach(control=>control.disabled=true);
    try{const result=await api('/api/admin/subtitles/provider-accounts',{method:'POST',body});if(!current())return;notice.textContent=result.message||'Subtitle provider account saved.';await refreshAccounts(result);}
    catch(error){if(current())notice.textContent=error.message;}
    finally{if(current())form.querySelectorAll('button,input,select').forEach(control=>control.disabled=state.demo);}
  });
  section.addEventListener('click',async event=>{
    const button=event.target.closest('[data-account-remove]');if(!button||state.demo||!current())return;
    button.disabled=true;
    try{const result=await api('/api/admin/subtitles/provider-accounts/'+encodeURIComponent(button.dataset.accountRemove),{method:'DELETE'});if(!current())return;notice.textContent=result.message||'Subtitle provider account removed.';await refreshAccounts(result);}
    catch(error){if(current())notice.textContent=error.message;}
  });
}

function mountSubtitleTranslation(root,current){
  const prefs=root.querySelector('#subtitle-preferences');
  const endpoint='/api/admin/subtitles/translation';
  prefs.insertAdjacentHTML('afterend','<details class="setup-panel" data-subtitle-translation><summary>Translate a text subtitle</summary><div class="panel-body"></div></details>');
  const area=root.querySelector('[data-subtitle-translation]'),panel=area.querySelector('div');
  let loaded=false;
  area.addEventListener('toggle',async()=>{
    if(!area.open||loaded||!current())return;
    loaded=true;panel.textContent='Checking the translation connection…';
    try{
      const info=await api(endpoint);
      if(!current())return;
      if(!info.configured){
        panel.innerHTML='<p>Connect a LibreTranslate server in <a href="/settings/server" data-nav="server">Connections</a> to translate captions.</p>';
        return;
      }
      const languages=info.languages;
      const options=rows=>rows.map(lang=>`<option value="${escape(lang.code)}">${escape(lang.name)}</option>`).join('');
      panel.innerHTML=`<p>Send only the text of the selected SRT to your configured translator. Timing and the original file stay as they are.</p>
        <form><label>Text subtitle file<input name="file" type="file" accept=".srt,application/x-subrip" required></label>
        <label>From<select name="source">${options(languages)}</select></label><label>To<select name="target"></select></label>
        <button class="secondary" type="submit">Translate and review</button></form>
        <p role="status"></p><div data-translation-result></div>`;
      const form=panel.querySelector('form'),button=form.querySelector('button'),status=panel.querySelector('[role=status]'),result=panel.querySelector('[data-translation-result]');
      const source=form.elements.source,target=form.elements.target;
      let generation=0;
      const choose=()=>{
        const targets=languages.find(lang=>lang.code===source.value)?.targets;
        target.innerHTML=options(languages.filter(lang=>lang.code!==source.value&&(!targets||targets.includes(lang.code))));
      };
      choose();
      form.addEventListener('change',event=>{if(event.target===source)choose();generation++;result.replaceChildren();});
      form.onsubmit=async event=>{
        event.preventDefault();
        const rev=++generation,valid=()=>current()&&rev===generation;
        const file=form.elements.file.files[0],from=source.value,to=target.value;
        result.replaceChildren();
        if(!file||file.size>256*1024||!to||from===to){status.textContent='Choose an SRT up to 256 KiB and two languages.';return;}
        button.disabled=true;
        try{
          const rows=subtitleTranslationInput(await file.text()),batches=subtitleTranslationBatches(rows),translated=[];
          for(let i=0;i<batches.length;i++){
            if(!valid())return;
            status.textContent=`Translating batch ${i+1} of ${batches.length}…`;
            const next=await api(endpoint,{method:'POST',body:{connection:info.connection,source:from,target:to,cues:batches[i]}});
            if(!valid())return;
            if(!Array.isArray(next.cues)||next.cues.length!==batches[i].length)throw Error('Translation returned an incomplete batch.');
            translated.push(...next.cues);
          }
          if(!valid())return;
          status.textContent='Translation ready. Review the sample before downloading.';
          result.innerHTML=`<ul>${rows.slice(0,3).map((row,i)=>`<li><strong>${escape(row.timing)}</strong><br>${escape(row.text)}<br>${escape(translated[i])}</li>`).join('')}</ul><button type="button" class="primary">Download translated SRT</button>`;
          result.querySelector('button').onclick=()=>{
            if(!valid())return;
            const text=rows.map((row,i)=>[i+1,row.timing,translated[i]].join('\n')).join('\n\n')+'\n';
            const url=URL.createObjectURL(new Blob([text],{type:'application/x-subrip;charset=utf-8'}));
            const link=document.createElement('a');link.href=url;link.download='translated-'+to+'.srt';link.click();
            setTimeout(()=>URL.revokeObjectURL(url),1000);
          };
        }catch(error){if(valid())status.textContent=error.message;}
        finally{if(current())button.disabled=false;}
      };
    }catch(error){if(current()){panel.textContent=error.message;loaded=false;}}
  });
}
