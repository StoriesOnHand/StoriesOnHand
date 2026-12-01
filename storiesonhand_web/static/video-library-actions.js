'use strict';

(() => {
  const e=value=>String(value??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  const bytes=value=>Number(value)>=1024**3?(Number(value)/1024**3).toFixed(2)+' GB':(Number(value)/1024**2).toFixed(1)+' MB';
  let generation=0;
  async function wait(task,holder,token){
    while(holder.isConnected&&token===generation&&document.querySelector('#detail-dialog').open){
      await new Promise(resolve=>setTimeout(resolve,1000));
      if(!holder.isConnected||token!==generation)return null;
      const data=await api('/api/admin/library/operations/'+task);
      if(data.state==='complete')return data.result;
      if(['failed','interrupted'].includes(data.state))throw new Error(data.result?.message||'Make a fresh preview before retrying.');
    }
    return null;
  }
  document.addEventListener('click',async event=>{
    const button=event.target.closest('[data-organize-library],[data-move-library]');if(!button)return;
    event.preventDefault();const moving=button.hasAttribute('data-move-library');
    const identity=Number(button.dataset.moveLibrary||button.dataset.organizeLibrary);if(!Number.isInteger(identity)||identity<1)return;
    const token=++generation;beginDialog({push:true});
    const host=document.querySelector('#detail-content');host.innerHTML='<article class="profile-dialog" data-library-operation><button class="close-dialog" data-close aria-label="Close">×</button><h2>Organize library files</h2><p role="status">Checking naming, playback and file contents in the background…</p><p class="subtle">You can close this panel and continue browsing. File checks run one operation at a time.</p></article>';
    const holder=host.querySelector('[data-library-operation]');
    const showError=error=>{
      if(holder.isConnected){
        const status=holder.querySelector('[role=status],[data-operation-error]');
        if(status){status.textContent=error.message;status.hidden=false;}
      }
    };
    async function preview(body){
      const task=await api('/api/admin/catalog/'+identity+'/organize-preview',{method:'POST',body});
      const plan=await wait(task.taskId,holder,token);if(!plan)return;
      holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>${moving?'Move':'Organize'} ${e(plan.title)}</h2><p class="subtle">${e(plan.message)}</p>${plan.files.map(file=>`<div class="provider-row"><div><small>Current</small><p class="library-operation-path">${e(file.from)}</p><small>Proposed</small><p class="library-operation-path">${e(file.to)}</p></div><span class="subtle">${bytes(file.bytes)}</span></div>`).join('')}${plan.canApply?`<form data-apply-library-plan><label>Type ${e(plan.title)} to confirm<input name="confirmation" required autocomplete="off" maxlength="500"></label><button class="primary" type="submit" disabled>${moving?'Move these files':'Apply these filenames'}</button></form>`:'<p>No verified files need this change.</p>'}<button class="secondary" data-review-existing-quality="${identity}" type="button">Review existing copy quality…</button><p class="error" role="alert" data-operation-error hidden></p>`;
      const form=holder.querySelector('form');if(!form)return;
      const submit=form.querySelector('button'),input=form.elements.confirmation;
      input.addEventListener('input',()=>{submit.disabled=input.value!==plan.title;});
      form.addEventListener('submit',async event=>{
        event.preventDefault();submit.disabled=true;input.disabled=true;submit.textContent='Checking and applying…';
        try{const queued=await api('/api/admin/catalog/'+identity+'/organize-apply',{method:'POST',body:{planId:plan.planId,confirmation:input.value}});const result=await wait(queued.taskId,holder,token);if(!result)return;toast(result.message);holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>${moving?'Library files moved':'Library filenames updated'}</h2><p>${e(result.message)}</p>`;}
        catch(error){const message=holder.querySelector('[data-operation-error]');message.textContent=error.message;message.hidden=false;submit.textContent='Make a new preview to retry';}
      });

    }
    try{
      if(!moving){await preview({});return;}
      const data=await api('/api/admin/library/setup');
      if(!holder.isConnected||token!==generation)return;
      const folders=(data.moveFolders||[]).filter(folder=>folder.kind===button.dataset.mediaKind);
      holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>Move video files</h2><p class="subtle">Choose an approved library folder. Files going to another volume are copied and verified before their old names are removed.</p>
        ${folders.length?`<form><label>Destination<select name="folder" required><option value="">Choose a library folder</option>${folders.map(folder=>`<option value="${Number(folder.id)}">${e(folder.name)} · ${e(folder.path)}</option>`).join('')}</select></label><button class="primary">Preview move</button></form>`:'<p>Add a writable library folder for this media type first.</p>'}<p role="status"></p>`;
      const choose=holder.querySelector('form');
      if(choose)choose.onsubmit=async event=>{
        event.preventDefault();
        const control=choose.querySelector('button');
        control.disabled=true;
        holder.querySelector('[role=status]').textContent='Checking files in the background…';
        try{await preview({destinationId:Number(choose.elements.folder.value)});}
        catch(error){showError(error);}
        finally{control.disabled=false;}
      };
    }catch(error){showError(error);}
  });

  document.addEventListener('click',async event=>{
    const button=event.target.closest('[data-review-existing-quality]');if(!button)return;
    const identity=Number(button.dataset.reviewExistingQuality);if(!Number.isInteger(identity)||identity<1)return;
    const token=++generation;beginDialog();
    const host=document.querySelector('#detail-content');host.innerHTML='<article class="profile-dialog" data-quality-review><button class="close-dialog" data-close aria-label="Close">×</button><h2>Review existing copy quality</h2><p role="status">Loading approved requests…</p></article>';
    const holder=host.querySelector('[data-quality-review]');
    try{
      const data=await api('/api/admin/catalog/'+identity+'/managed-copy-requests');if(!holder.isConnected)return;
      if(!data.requests.length){holder.querySelector('[role=status]').textContent='Create an approved HD or 4K request from this title’s request options first. Its profile and folder determine how existing copies can be managed.';return;}
      holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>Review existing copy quality</h2><p class="subtle">Use a matching request to choose its profile and destination. This review does not change any media files.</p><form data-choose-existing-request><label>Request<select name="requestId">${data.requests.map(row=>`<option value="${Number(row.id)}">${row.variant==='4k'?'4K':'HD'} · request ${Number(row.id)}</option>`).join('')}</select></label><button class="primary" type="submit">Measure existing files</button></form><p role="status"></p>`;
      const chooseForm=holder.querySelector('form');
      const loadPlan=async(offset=0)=>{
        const pageToken=++generation,requestId=Number(chooseForm.elements.requestId.value);
        holder.innerHTML='<button class="close-dialog" data-close aria-label="Close">×</button><h2>Review existing copy quality</h2><p role="status">Measuring this batch and checking current playback in the background…</p>';
        try{
          const queued=await api('/api/admin/catalog/'+identity+'/adoption-preview',{method:'POST',body:{requestId,offset}});
          const plan=await wait(queued.taskId,holder,pageToken);if(!plan)return;
          holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>Manage existing copies · ${e(plan.title)}</h2><p class="subtle">Choose one copy per movie or episode to manage, and leave other versions unchecked. Measurements verify resolution; review the source quality separately.</p>${plan.canAdopt?`<form data-adopt-plan>${plan.files.map(file=>`<div class="provider-row" data-existing-file="${Number(file.fileId)}" data-unit-key="${e(file.unitKey||String(file.fileId))}"><div><label class="check-row"><input name="selectFile" type="checkbox"> Manage this ${e(file.unitLabel||'copy')}</label><strong class="library-operation-path">${e(file.path)}</strong><small>Measured: ${e(file.measuredResolution||'Unknown')} · ${e(file.warning||'')}</small><label>Reviewed quality<select name="quality"><option value=""${!file.suggestedQuality?' selected':''}>Choose after reviewing this copy…</option>${file.qualityChoices.map(choice=>`<option value="${e(choice)}"${choice===file.suggestedQuality?' selected':''}>${e(choice)}</option>`).join('')}</select></label></div></div>`).join('')}<label class="check-row"><input name="monitor" type="checkbox"> Monitor for better copies using this request’s quality profile</label><label>Type ${e(plan.title)} to confirm<input name="confirmation" required autocomplete="off" maxlength="500"></label><button class="primary" type="submit" disabled>Save reviewed qualities</button></form>`:'<p>No verified files are ready for adoption under this request. Check its variant, folders and current library match.</p>'}<div class="dialog-actions">${Number(plan.offset)>0?`<button class="secondary" type="button" data-quality-offset="${Math.max(0,Number(plan.offset)-20)}">Previous batch</button>`:''}${plan.hasMore?`<button class="secondary" type="button" data-quality-offset="${Number(plan.nextOffset)}">Next batch</button>`:''}</div><p class="error" role="alert" data-adoption-error hidden></p>`;
          holder.querySelectorAll('[data-quality-offset]').forEach(button=>button.onclick=()=>loadPlan(Number(button.dataset.qualityOffset)));
          const adopt=holder.querySelector('form');if(!adopt)return;
          const submit=adopt.querySelector('[type=submit]');
          const refresh=()=>{const selected=Array.from(adopt.querySelectorAll('[data-existing-file]')).filter(row=>row.querySelector('[name=selectFile]').checked);submit.disabled=adopt.elements.confirmation.value!==plan.title||!selected.length||selected.some(row=>!row.querySelector('[name=quality]').value);};
          adopt.elements.confirmation.addEventListener('input',refresh);
          adopt.addEventListener('change',event=>{if(event.target.name==='selectFile'&&event.target.checked){const current=event.target.closest('[data-existing-file]');adopt.querySelectorAll('[data-existing-file]').forEach(row=>{if(row!==current&&row.dataset.unitKey===current.dataset.unitKey)row.querySelector('[name=selectFile]').checked=false;});}refresh();});
          adopt.addEventListener('submit',async event=>{
            event.preventDefault();submit.disabled=true;holder.querySelectorAll('[data-quality-offset]').forEach(button=>button.disabled=true);submit.textContent='Saving verified baselines…';const error=holder.querySelector('[data-adoption-error]');error.hidden=true;
            try{const selections=Array.from(adopt.querySelectorAll('[data-existing-file]')).filter(row=>row.querySelector('[name=selectFile]').checked).map(row=>({fileId:Number(row.dataset.existingFile),quality:row.querySelector('[name=quality]').value}));const queued=await api('/api/admin/catalog/'+identity+'/adoption-apply',{method:'POST',body:{planId:plan.planId,confirmation:adopt.elements.confirmation.value,selections,monitor:adopt.elements.monitor.checked}});const result=await wait(queued.taskId,holder,pageToken);if(!result)return;toast(result.message);holder.innerHTML=`<button class="close-dialog" data-close aria-label="Close">×</button><h2>Existing quality reviewed</h2><p>${e(result.message)}</p>${plan.hasMore?`<button class="secondary" type="button" data-quality-offset="${Number(plan.nextOffset)}">Review next batch</button>`:''}`;holder.querySelectorAll('[data-quality-offset]').forEach(button=>button.onclick=()=>loadPlan(Number(button.dataset.qualityOffset)));}
            catch(failure){error.textContent=failure.message;error.hidden=false;holder.querySelectorAll('[data-quality-offset]').forEach(button=>button.disabled=false);refresh();submit.textContent='Save reviewed qualities';}
          });
        }catch(failure){if(holder.isConnected){let status=holder.querySelector('[role=status]');if(!status){status=document.createElement('p');status.setAttribute('role','status');holder.append(status);}status.textContent=failure.message;}}
      };
      chooseForm.addEventListener('submit',event=>{event.preventDefault();loadPlan(0);});
    }catch(failure){if(holder.isConnected)holder.querySelector('[role=status]').textContent=failure.message;}
  });

  window.mountVideoLibraryActions=async function(container){
    if(!container||container.querySelector('[data-video-file-policies]'))return;
    const panel=document.createElement('section');panel.className='setup-panel';panel.dataset.videoFilePolicies='true';
    panel.innerHTML='<div class="panel-heading"><div><h2>Video file handling</h2><p>Control what happens after a verified import.</p></div></div><div class="panel-body" role="status">Loading file policies…</div>';container.append(panel);
    try{
      const policy=await api('/api/admin/library/video-policy');if(!panel.isConnected)return;
      panel.querySelector('.panel-body').outerHTML=`<form class="panel-body"><label class="check-row"><input name="replaceUpgrades" type="checkbox"${policy.replaceUpgrades?' checked':''}> Replace earlier SOH copies after a verified quality upgrade</label><p class="subtle">Applies to copies imported by SOH with a verified release baseline. The new file must validate first, and playback must be idle. Downloads and seeding files remain untouched.</p>${'hardlinkImports' in policy?`<label class="check-row"><input name="hardlinkImports" type="checkbox"${policy.hardlinkImports?' checked':''}> Prefer hardlinks for video imports</label><p class="subtle">Avoids an additional data copy when source permissions and filesystem layout allow it. Otherwise SOH uses a validated copy.</p>`:''}${'writeNfo' in policy?`<label class="check-row"><input name="writeNfo" type="checkbox"${policy.writeNfo?' checked':''}> Write NFO metadata for new movies and single episodes</label><p class="subtle">Saves a small metadata file beside each newly imported video, for readers such as Jellyfin and Kodi.</p>`:''}<button class="primary" type="submit">Save file policies</button><p class="error" data-policy-error role="alert" hidden></p></form>`;
      panel.querySelector('form').addEventListener('submit',async event=>{event.preventDefault();const form=event.target,button=form.querySelector('button'),error=form.querySelector('[data-policy-error]');button.disabled=true;error.hidden=true;const body={replaceUpgrades:form.elements.replaceUpgrades.checked};if(form.elements.hardlinkImports)body.hardlinkImports=form.elements.hardlinkImports.checked;if(form.elements.writeNfo)body.writeNfo=form.elements.writeNfo.checked;try{const result=await api('/api/admin/library/video-policy',{method:'POST',body});toast(result.message);}catch(failure){error.textContent=failure.message;error.hidden=false;}finally{button.disabled=false;}});
    }catch(error){if(panel.isConnected)panel.querySelector('.panel-body').textContent=error.message;}
  };
})();
