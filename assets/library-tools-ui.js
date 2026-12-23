'use strict';
window.mountLibraryTools=async function(main,renderId){
  const current=()=>main.isConnected&&renderId===state.renderId&&state.view==='library-tools';
  main.innerHTML=intro('Bulk library','Move a whole folder, import a confirmed batch, or review duplicate editions.')+
    '<div class="library-tools" id="library-tools-root"><section class="setup-panel library-tool-card"><div class="panel-body"><p class="subtle">Loading library tools…</p></div></section></div>';
  const root=main.querySelector('#library-tools-root');
  let setup={moveFolders:[]},duplicates={groups:[],total:0};
  try{
    const [folders,report]=await Promise.all([
      api('/api/admin/library/setup'),
      api('/api/admin/library/duplicates')
    ]);
    if(!current())return;
    setup=folders;duplicates=report;
  }catch(error){
    if(current())root.innerHTML=`<section class="setup-panel library-tool-card"><div class="panel-body"><p role="alert">${escape(error.message)}</p></div></section>`;
    return;
  }
  const folders=setup.moveFolders||[];
  const bytes=value=>`${(Number(value||0)/1073741824).toFixed(2)} GiB`;
  root.innerHTML=`
    <section class="setup-panel library-tool-card" data-tool="move">
      <div class="panel-heading"><div><h2>Move a library folder</h2><p>Every file is listed, copied, verified, and only then removed from the source. Existing destination names are left untouched.</p></div></div>
      <div class="panel-body">
        <p class="library-tool-label">From</p><div class="library-tool-pills" role="radiogroup" aria-label="Source folder" data-move-source></div>
        <p class="library-tool-label">To</p><div class="library-tool-pills" role="radiogroup" aria-label="Destination folder" data-move-destination></div>
        <div class="library-tool-actions"><button type="button" class="secondary" data-move-preview>Preview move</button></div>
        <div data-move-result aria-live="polite"></div>
      </div>
    </section>
    <section class="setup-panel library-tool-card" data-tool="import">
      <div class="panel-heading"><div><h2>Bulk manual import</h2><p>Match files in an approved staging folder to wanted items. One confirmed batch is imported, and source files stay in place.</p></div></div>
      <div class="panel-body">
        <p class="library-tool-label">Import source</p>
        <div class="library-tool-pills" role="radiogroup" aria-label="Import source" data-import-mount>
          <button type="button" class="cine-pillbtn" role="radio" aria-checked="true" data-mount="downloads">Downloads</button>
          <button type="button" class="cine-pillbtn" role="radio" aria-checked="false" data-mount="staging">Staging folder</button>
        </div>
        <label class="library-tool-field">Folder inside that source<input name="import-path" autocomplete="off" placeholder="Leave empty for the whole source"></label>
        <div class="library-tool-actions"><button type="button" class="secondary" data-import-preview>Preview matches</button></div>
        <div data-import-result aria-live="polite"></div>
      </div>
    </section>
    <section class="setup-panel library-tool-card" data-tool="duplicates">
      <div class="panel-heading"><div><h2>Duplicate and edition report</h2><p>Paths that share a provider id or ISBN. This report does not delete, merge, or rename files.</p></div></div>
      <div class="panel-body" data-duplicate-result></div>
    </section>`;
  const sourceBox=root.querySelector('[data-move-source]'),destBox=root.querySelector('[data-move-destination]');
  let sourceId=null,destinationId=null,movePlan=null,importBatch=null;
  function paintFolders(){
    const eligible=folders.filter(folder=>folders.some(other=>other.id!==folder.id&&other.kind===folder.kind));
    if(!eligible.length){
      sourceBox.innerHTML='<p class="subtle">Add a second library folder for the same media type before moving files.</p>';
      destBox.replaceChildren();
      root.querySelector('[data-move-preview]').disabled=true;
      return;
    }
    if(!eligible.some(folder=>folder.id===sourceId))sourceId=eligible[0].id;
    const source=eligible.find(folder=>folder.id===sourceId);
    const destinations=eligible.filter(folder=>folder.id!==source.id&&folder.kind===source.kind);
    if(!destinations.some(folder=>folder.id===destinationId))destinationId=destinations[0].id;
    sourceBox.innerHTML=eligible.map(folder=>`<button type="button" class="cine-pillbtn" role="radio" data-source-id="${Number(folder.id)}" aria-checked="${folder.id===sourceId?'true':'false'}"><span>${escape(folder.name)}</span><small>${escape(folder.path)}</small></button>`).join('');
    destBox.innerHTML=destinations.map(folder=>`<button type="button" class="cine-pillbtn" role="radio" data-destination-id="${Number(folder.id)}" aria-checked="${folder.id===destinationId?'true':'false'}"><span>${escape(folder.name)}</span><small>${escape(folder.path)}</small></button>`).join('');
  }
  function duplicateHtml(report){
    if(!report.groups.length)return `<p>${escape(report.message||'No shared provider ids or ISBNs were found.')}</p><p class="subtle">Nothing is deleted or merged by this report.</p>`;
    const groups=Number(report.total);
    const shown=report.groups.length;
    return `<p class="subtle">${groups.toLocaleString()} ${groups===1?'group':'groups'} · read only${report.hasMore?` · showing ${shown.toLocaleString()} of ${groups.toLocaleString()}`:''}</p>`+report.groups.map(group=>`<article class="library-tool-group"><header><span class="cine-pill">${escape(group.provider.toUpperCase())} ${escape(group.providerId)}</span><strong>${Number(group.pathCount)} ${group.pathCount===1?'path':'paths'}</strong></header><ul>${group.paths.map(file=>`<li><code class="library-tool-path">${escape(file.path)}</code><span>${escape(file.title||'')}</span>${file.edition?`<span class="cine-pill">${escape(file.edition)}</span>`:''}${file.quality?`<span class="cine-pill">${escape(file.quality)}</span>`:''}</li>`).join('')}</ul></article>`).join('')+(report.hasMore?`<div class="library-tool-actions"><button type="button" class="secondary" data-duplicate-more data-duplicate-offset="${Number(report.offset||0)+shown}">Load more duplicates</button></div>`:'');
  }
  function renderDuplicates(message){
    root.querySelector('[data-duplicate-result]').innerHTML=duplicateHtml(duplicates)+(message?`<p role="alert">${escape(message)}</p>`:'');
  }
  renderDuplicates();
  paintFolders();
  function selectedMount(){return root.querySelector('[data-import-mount] [aria-checked="true"]')?.dataset.mount||'downloads';}
  root.addEventListener('click',async event=>{
    const sourceButton=event.target.closest('[data-source-id]');
    const destinationButton=event.target.closest('[data-destination-id]');
    const mountButton=event.target.closest('[data-mount]');
    if(sourceButton||destinationButton||mountButton){
      if(sourceButton){sourceId=Number(sourceButton.dataset.sourceId);movePlan=null;}
      if(destinationButton){destinationId=Number(destinationButton.dataset.destinationId);movePlan=null;}
      if(mountButton){
        mountButton.parentElement.querySelectorAll('[data-mount]').forEach(button=>button.setAttribute('aria-checked',button===mountButton?'true':'false'));
        importBatch=null;
      }
      if(sourceButton||destinationButton)paintFolders();
      root.querySelector('[data-move-result]').replaceChildren();
      return;
    }
    if(event.target.closest('[data-duplicate-more]'))return loadMoreDuplicates(event.target.closest('[data-duplicate-more]'));
    if(event.target.closest('[data-move-preview]'))return previewMove(0);
    if(event.target.closest('[data-move-page]'))return previewMove(Number(event.target.closest('[data-move-page]').dataset.movePage));
    if(event.target.closest('[data-move-queue]'))return queueMove(event.target.closest('[data-move-queue]'));
    if(event.target.closest('[data-import-preview]'))return previewImport(0);
    if(event.target.closest('[data-import-page]'))return previewImport(Number(event.target.closest('[data-import-page]').dataset.importPage));
    const manual=event.target.closest('[data-import-manual]');
    if(manual&&importBatch&&!state.demo){
      const item=importBatch.items.find(row=>row.ordinal===Number(manual.dataset.importManual));
      if(item)return reviewStagingMatch(importBatch.batchId,item);
    }
    if(event.target.closest('[data-import-run]'))return runImport(event.target.closest('[data-import-run]'));
  });
  async function loadMoreDuplicates(button){
    button.disabled=true;
    try{
      const next=await api('/api/admin/library/duplicates?limit=50&offset='+Number(button.dataset.duplicateOffset||0));
      if(!current())return;
      const seen=new Set(duplicates.groups.map(group=>group.provider+'|'+group.kind+'|'+group.providerId));
      const added=(next.groups||[]).filter(group=>!seen.has(group.provider+'|'+group.kind+'|'+group.providerId));
      duplicates={...duplicates,groups:duplicates.groups.concat(added),hasMore:next.hasMore,total:next.total,offset:next.offset};
      renderDuplicates();
    }catch(error){if(current())renderDuplicates(error.message);}
  }
  async function previewMove(offset){
    if(state.demo)return;
    const button=root.querySelector('[data-move-preview]'),result=root.querySelector('[data-move-result]');
    button.disabled=true;result.textContent='Reading every file…';
    try{
      const body=movePlan&&offset?{planId:movePlan.planId,limit:50,offset}:{sourceId,destinationId,limit:50,offset};
      const plan=await api('/api/admin/library/move/preview',{method:'POST',body});
      if(!current())return;
      movePlan=plan;
      const warnings=[plan.conflicts?`${Number(plan.conflicts)} destination names already exist.`:'',plan.unsupported?`${Number(plan.unsupported)} linked or special entries were counted and will be skipped.`:'',!plan.writable?'These folders are not approved for writes.':'',!plan.sameFilesystem&&plan.bytes>plan.freeBytes?'The destination does not have enough free space for a verified copy.':''].filter(Boolean);
      const count=Number(plan.total);
      result.innerHTML=`<div class="library-tool-summary"><strong>${count.toLocaleString()} ${count===1?'file':'files'}</strong><span>${bytes(plan.bytes)} · page ${Math.floor(offset/plan.limit)+1}</span><span class="cine-pill">${plan.truncated?'Incomplete':'Complete scan'}</span></div>
        <p class="subtle">${plan.sameFilesystem?'Same reported filesystem.':'Different filesystems.'} Files are copied and verified either way. ${bytes(plan.freeBytes)} free.</p>
        ${warnings.length?`<ul>${warnings.map(value=>`<li>${escape(value)}</li>`).join('')}</ul>`:'<p>No destination name conflicts in this plan.</p>'}
        <ul class="library-tool-files">${plan.entries.map(file=>`<li><code class="library-tool-path">${escape(file.path)}</code>${file.conflict?'<span class="cine-pill cine-pill-failed">Conflict</span>':''}</li>`).join('')}</ul>
        <div class="library-tool-actions">${offset?`<button type="button" class="cine-pillbtn" data-move-page="${offset-plan.limit}">Previous page</button>`:''}${plan.hasMore?`<button type="button" class="cine-pillbtn" data-move-page="${offset+plan.limit}">Next page</button>`:''}</div>
        ${plan.conflicts||!plan.files?'':'<label class="library-tool-field">Type '+escape(plan.confirmName)+' to queue the move<input data-move-confirm autocomplete="off"></label><button type="button" class="primary" data-move-queue>Queue verified move</button>'}`;
    }catch(error){if(current())result.textContent=error.message;}
    finally{if(current())button.disabled=!!state.demo||!sourceId;}
  }
  async function queueMove(button){
    const result=root.querySelector('[data-move-result]');
    const confirmation=result.querySelector('[data-move-confirm]')?.value||'';
    button.disabled=true;
    try{
      const queued=await api('/api/admin/library/move/execute',{method:'POST',body:{planId:movePlan.planId,confirmation}});
      if(!current())return;
      result.insertAdjacentHTML('afterbegin',`<p class="subtle">${escape(queued.message)}</p>`);
      pollMove(queued.planId);
    }catch(error){if(current()){result.insertAdjacentHTML('afterbegin',`<p role="alert">${escape(error.message)}</p>`);button.disabled=false;}}
  }
  async function pollMove(planId){
    if(!current())return;
    try{
      const status=await api('/api/admin/library/move/'+planId);
      if(!current())return;
      if(!['complete','recovered','failed'].includes(status.state)){setTimeout(()=>pollMove(planId),1000);return;}
      root.querySelector('[data-move-result]').insertAdjacentHTML('afterbegin',`<p>${escape(status.message)}</p>`);
      toast(status.message);
    }catch(error){if(current())root.querySelector('[data-move-result]').insertAdjacentHTML('afterbegin',`<p role="alert">${escape(error.message)}</p>`);}
  }
  async function previewImport(offset){
    if(state.demo)return;
    const button=root.querySelector('[data-import-preview]'),result=root.querySelector('[data-import-result]');
    button.disabled=true;result.textContent='Matching wanted items…';
    try{
      const plan=await api('/api/admin/library/bulk-import/preview',{method:'POST',body:{mount:selectedMount(),path:root.querySelector('[name=import-path]').value,limit:50,offset}});
      if(!current())return;
      importBatch=plan;
      result.innerHTML=`<div class="library-tool-summary"><strong>${Number(plan.matchCount)} ready</strong><span>${Number(plan.unmatchedCount)} unmatched · ${Number(plan.ambiguousCount)} ambiguous</span></div>
        <ul class="library-tool-files">${plan.items.map(item=>`<li><code class="library-tool-path">${escape(item.path)}</code><span class="cine-pill">${escape(item.state)}</span><span>${escape(item.title||item.detail)}</span>${['unmatched','ambiguous'].includes(item.state)?`<button type="button" class="secondary" data-import-manual="${Number(item.ordinal)}">Match manually…</button>`:''}</li>`).join('')}</ul>
        <div class="library-tool-actions">${offset?`<button type="button" class="cine-pillbtn" data-import-page="${Math.max(0,offset-plan.limit)}">Previous page</button>`:''}${plan.hasMore?`<button type="button" class="cine-pillbtn" data-import-page="${offset+plan.limit}">Next page</button>`:''}</div>
        ${plan.matchCount?`<label class="library-tool-field">Type ${escape(plan.confirmText)} to import this batch<input data-import-confirm autocomplete="off"></label><button type="button" class="primary" data-import-run>Import confirmed batch</button>`:'<p class="subtle">No automatic matches. Choose Match manually beside a file to review a Wanted item.</p>'}`;
    }catch(error){if(current())result.textContent=error.message;}
    finally{if(current())button.disabled=!!state.demo;}
  }
  async function reviewStagingMatch(batchId,item){
    const version=beginDialog({push:true}),host=$('#detail-content'),epoch=state.authEpoch;
    const active=()=>current()&&host.contains(panel)&&dialogVersion===version&&state.authEpoch===epoch;
    const endpoint='/api/admin/library/bulk-import/'+encodeURIComponent(batchId)+'/'+Number(item.ordinal);
    host.innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button>
      <h2>Match a staging file</h2><p class="library-tool-path">${escape(item.path)}</p>
      <p class="subtle">Choose an existing Wanted item. The file will be checked and copied under the import naming settings. The original stays in place. If the filename gives no clue, check what the file contains before confirming.</p>
      <form data-match-search><label>Find a Wanted title or episode<input name="q" type="search" maxlength="120" placeholder="Title or S01E02"></label><button type="submit" class="secondary">Search</button></form>
      <div data-match-choices></div><div data-match-preview></div><p role="status" data-match-status></p></section>`;
    const panel=host.firstElementChild,form=panel.querySelector('[data-match-search]'),status=panel.querySelector('[data-match-status]');
    const choices=panel.querySelector('[data-match-choices]'),preview=panel.querySelector('[data-match-preview]');
    let generation=0;
    async function search(){
      const run=++generation;
      choices.replaceChildren();preview.replaceChildren();status.textContent='Looking for compatible Wanted items…';
      try{
        const result=await api(endpoint+'/choices?'+new URLSearchParams({q:form.elements.q.value.trim()}));
        if(!active()||generation!==run)return;
        status.textContent=result.hasMore?'Showing the first 25 items. Search to narrow the list.':result.items.length?'':'No available Wanted items match. Request the correct title or episode first.';
        if(!result.items.length)return;
        choices.innerHTML=`<label>Wanted item<select data-match-job><option value="">Choose an item</option>${result.items.map(row=>`<option value="${row.jobId}">${escape([row.title,row.unit,row.kind].filter(Boolean).join(' · '))}</option>`).join('')}</select></label>
          <button type="button" class="secondary" data-preview-match>Preview new path</button>`;
        choices.querySelector('select').onchange=()=>{++generation;preview.replaceChildren();choices.querySelector('button').disabled=false;};
        choices.querySelector('button').onclick=check;
      }catch(error){if(active()&&generation===run)status.textContent=error.message;}
    }
    async function check(event){
      const jobId=Number(choices.querySelector('select').value),button=event.currentTarget;
      if(!jobId){status.textContent='Choose a Wanted item.';return;}
      const run=++generation;button.disabled=true;preview.replaceChildren();
      status.textContent='Checking the file and its proposed library name…';
      try{
        const plan=await api(endpoint+'/match',{method:'POST',body:{jobId}});
        if(!active()||generation!==run)return;
        status.textContent='';
        preview.innerHTML=`<h3>Review the copy</h3><p><strong>${escape(plan.title)}</strong>${plan.unit?' · '+escape(plan.unit):''} · ${plan.shared?'Shared library':'Isolated test library'}</p>
          <ul class="library-tool-files">${plan.files.map(file=>`<li><code class="library-tool-path">${escape(file.source)}</code><span aria-hidden="true">→</span><code class="library-tool-path">${escape(file.destination)}</code></li>`).join('')}</ul>
          <button type="button" class="primary" data-confirm-match>Confirm copy</button>`;
        preview.querySelector('button').onclick=async confirm=>{
          const control=confirm.currentTarget;control.disabled=true;
          try{
            const saved=await api(endpoint+'/match',{method:'POST',body:{preview:plan.preview}});
            if(active()){$('#detail-dialog').close();toast(saved.message);await previewImport(0);}
          }catch(error){if(active()){status.textContent=error.message;preview.replaceChildren();}}
        };
      }catch(error){if(active()&&generation===run)status.textContent=error.message;}
      finally{if(active()&&generation===run)button.disabled=false;}
    }
    form.onsubmit=event=>{event.preventDefault();void search();};
    await search();
  }
  async function runImport(button){
    const result=root.querySelector('[data-import-result]');
    button.disabled=true;
    try{
      const done=await api('/api/admin/library/bulk-import/execute',{method:'POST',body:{batchId:importBatch.batchId,confirmation:result.querySelector('[data-import-confirm]')?.value||''}});
      if(!current())return;
      toast(done.message);result.insertAdjacentHTML('afterbegin',`<p>${escape(done.message)}</p>`);
    }catch(error){if(current()){result.insertAdjacentHTML('afterbegin',`<p role="alert">${escape(error.message)}</p>`);button.disabled=false;}}
  }
  if(state.demo){
    root.querySelectorAll('button,input').forEach(control=>control.disabled=true);
    root.querySelector('[data-tool="move"] .panel-body').insertAdjacentHTML('afterbegin','<p class="notice">Read-only demo. Folder moves and imports are disabled.</p>');
  }
};
