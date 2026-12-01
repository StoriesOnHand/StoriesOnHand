'use strict';
window.mountLibrarySetup=async function(container){
  if(!container||container.querySelector('[data-library-setup]'))return;
  const holder=document.createElement('section');holder.className='setup-panel';holder.dataset.librarySetup='true';
  holder.innerHTML='<div class="panel-heading"><div><h2>Set up your library</h2><p>Scan existing folders first. Choose where new downloads go separately.</p></div><button class="help-context-button" type="button" data-help-topic="folders-and-existing-library-matching">? Help</button></div><div class="panel-body" role="status">Checking mounted folders…</div>';
  container.prepend(holder);const epoch=state.authEpoch,e=escape,current=()=>holder.isConnected&&epoch===state.authEpoch;
  try{
    const data=await api('/api/admin/library/setup');if(!current())return;
    const roots=data.roots.filter(root=>root.available),categories=Object.entries(data.categories),library=data.roots.find(root=>root.library);
    let previewVersion=0,storageBusy=false;
    const approvalButton=()=>`<button type="button" class="secondary" data-storage-mode="shared-library">Allow new imports to ${e(library?.path||'/library')}</button>`;
    holder.querySelector('.panel-body').innerHTML=`<section class="library-import-access"><h3>New downloads · separate from scanning</h3><p data-storage-status></p><div class="library-access-actions">${approvalButton()}<button type="button" class="text-button" data-storage-mode="isolated">Use the test folder for new downloads</button></div><p class="subtle">Allowing imports permits new files and category folders inside the library mount. Scanning existing folders needs no write approval. Pause acquisition before changing import access.</p>${!library?.available||!library?.writable?'<p class="subtle">The library mount is unavailable or read-only. Scanning can still work; new imports need a writable library mount in Compose.</p>':''}<p data-storage-error role="alert" hidden></p></section>
      <form data-library-setup-form><h3>Scan existing folders or create new ones</h3><div class="folder-form"><label>Parent folder<select name="root" required>${roots.map(root=>`<option value="${e(root.path)}">${e(root.path)}${root.library?' · library':' · existing media'}</option>`).join('')}</select></label><label>What do you want to do?<select name="mode"><option value="existing">Scan my existing folders (read-only)</option><option value="new">Create category folders for new imports</option></select></label></div><fieldset data-setup-categories hidden><legend>Create folders for</legend><div class="library-setup-categories">${categories.map(([kind,label])=>`<label><input type="checkbox" name="kind" value="${e(kind)}" ${['movie','tv','book'].includes(kind)?'checked':''}>${e(label)}</label>`).join('')}</div></fieldset><p class="subtle">${roots.length?'Recognize category folder names and register them for library matching. Existing files are not moved, renamed or modified.':'Add your media mounts to Compose first, then reopen this page.'}</p><button type="submit" class="primary" ${!roots.length?'disabled':''}>Preview folders</button></form><div data-library-setup-preview aria-live="polite"></div><details class="library-matching-help"><summary>Why are existing movies or shows missing?</summary><p>Movie/show availability is matched through your connected Plex, Emby or Jellyfin server and its folder mappings. Reading metadata can be scanned from local files. Adding folders does not request or download titles.</p><p>TMDB supplies movie, TV and anime discovery/search. ${data.videoCatalogConfigured?'Its credential is saved; use Test connection if those pages fail.':'Connect TMDB to use those catalogs.'}</p><a href="/settings/server" data-nav="server">Check connections</a> · <a href="/help#folders-and-existing-library-matching" target="_blank" rel="noopener">Folder matching help ↗</a></details>`;
    const setup=holder.querySelector('[data-library-setup-form]'),preview=holder.querySelector('[data-library-setup-preview]');
    function updateAccess(){
      const allowed=data.mode==='shared-library'&&data.writeRoots.length>0;
      holder.querySelector('[data-storage-status]').textContent=allowed?'New imports may use the approved library folders. Existing files stay in place.':'New downloads currently stay in '+(data.testFolder||'/testing')+'. Existing folders can still be added and scanned read-only.';
      for(const button of holder.querySelectorAll('[data-storage-mode]'))button.disabled=!!state.demo||storageBusy||(button.dataset.storageMode==='shared-library'?(allowed||!library?.available||!library?.writable):!allowed);
      const needsWrites=setup.elements.mode.value==='new'&&!allowed;
      const warning=preview.querySelector('[data-write-warning]');if(warning)warning.hidden=!needsWrites;
      const submit=preview.querySelector('[data-submit-library]');if(submit)submit.disabled=!!state.demo||needsWrites||storageBusy;
      const importSubmit=preview.querySelector('[data-submit-imports]');if(importSubmit)importSubmit.disabled=!!state.demo||!allowed||storageBusy;
    }
    holder.addEventListener('click',async event=>{
      const button=event.target.closest('[data-storage-mode]');if(!button||storageBusy||state.demo||!current())return;
      storageBusy=true;updateAccess();const notices=[...holder.querySelectorAll('[data-storage-error]')];notices.forEach(notice=>notice.hidden=true);
      try{const saved=await api('/api/admin/library/storage',{method:'PUT',body:{mode:button.dataset.storageMode,allowLibraryWrites:button.dataset.storageMode==='shared-library'}});if(current()){Object.assign(data,saved);toast('New-download import access saved. Your scan selections were kept.');}}
      catch(error){if(current()){notices.forEach(notice=>{notice.textContent=error.message;notice.hidden=false;});}}
      finally{storageBusy=false;if(current())updateAccess();}
    });
    setup.addEventListener('change',()=>{previewVersion++;if(setup.elements.mode.value==='new'&&library?.available)setup.elements.root.value=library.path;holder.querySelector('[data-setup-categories]').hidden=setup.elements.mode.value!=='new';preview.replaceChildren();updateAccess();});
    setup.addEventListener('submit',async event=>{
      event.preventDefault();const button=setup.querySelector('button'),version=++previewVersion,mode=setup.elements.mode.value;button.disabled=true;preview.innerHTML='<p class="subtle">Checking folders…</p>';
      try{
        const result=await api('/api/admin/library/setup/preview',{method:'POST',body:{root:setup.elements.root.value,mode,kinds:[...setup.querySelectorAll('[name=kind]:checked')].map(input=>input.value)}});if(!current()||version!==previewVersion)return;
        preview.innerHTML=`<p class="subtle">${e(result.message)}</p>${result.limited?'<p class="subtle">This scan reached its limit. Review the detected folders; add any others individually below.</p>':''}${result.items.length?`<form data-apply-library-setup><div class="library-setup-rows">${result.items.map((row,index)=>`<label><input type="checkbox" name="selection" value="${index}" checked><span><strong>${e(row.name)}</strong><small>${e(data.categories[row.kind])} · ${row.exists?'Existing folder':'New folder'}</small><code>${e(row.path)}</code></span></label>`).join('')}</div>${mode==='new'?`<div class="library-write-warning" data-write-warning><p>Creating folders needs write access. This approval is for new folders and imports, not scanning.</p>${approvalButton()}<p data-storage-error role="alert" hidden></p></div>`:'<p class="subtle">Read-only scan: no write approval, downloads or file changes.</p>'}<button type="submit" class="primary" data-submit-library>${mode==='existing'?'Add selected libraries for scanning':'Create selected libraries'}</button></form>`:''}`;
        if(mode==='existing'&&result.items.length){const form=preview.querySelector('form'),section=document.createElement('section');section.className='library-write-warning';section.innerHTML=`<p>Want new downloads in these same folders? Enable import access, then choose the separate action below. Scanning alone keeps them protected from file changes and deletion.</p>${approvalButton()}<p data-storage-error role="alert" hidden></p><button type="submit" class="secondary" data-submit-imports>Use selected folders for new imports</button><p class="subtle">Requires these folders inside the writable library mount. This permits new imports and administrator file operations after confirmation.</p>`;form.append(section);}
        updateAccess();
        preview.querySelector('form')?.addEventListener('submit',async applyEvent=>{
          applyEvent.preventDefault();if(!current()||version!==previewVersion)return;const apply=applyEvent.target,allowImports=!!applyEvent.submitter?.hasAttribute('data-submit-imports');apply.querySelectorAll('button[type=submit]').forEach(button=>button.disabled=true);
          try{const saved=await api('/api/admin/library/setup/apply',{method:'POST',body:{planId:result.id,selected:[...apply.querySelectorAll('[name=selection]:checked')].map(input=>Number(input.value)),allowImports}});if(current()){toast(saved.message);render();}}
          catch(error){if(current())toast(error.message);}finally{if(current())updateAccess();}
        });
      }catch(error){if(current()&&version===previewVersion)preview.innerHTML=`<p role="alert">${e(error.message)}</p>`;}finally{if(current())button.disabled=false;}
    });
    mountLibraryMovePreview(holder,data.moveFolders||[],current);
    updateAccess();if(state.demo)holder.querySelectorAll('input,select,button[type=submit]').forEach(input=>input.disabled=true);
  }catch(error){if(current())holder.querySelector('.panel-body').textContent=error.message;}
};


function mountLibraryMovePreview(holder,folders,current){
  const panel=document.createElement('details');
  panel.className='setup-panel library-move-panel';
  panel.innerHTML='<summary>Preview a library move</summary><div class="panel-body"></div>';
  holder.after(panel);
  const content=panel.querySelector('.panel-body');
  const eligible=folders.filter(folder=>folders.some(other=>other.id!==folder.id&&other.kind===folder.kind));
  if(!eligible.length){
    content.textContent='Add a second library folder for the same media type to compare destinations.';
    return;
  }
  const options=rows=>rows.map(row=>`<option value="${Number(row.id)}">${escape(row.name)} · ${escape(row.path)}</option>`).join('');
  content.innerHTML=`<p class="subtle">Compare two registered folders before relocating files. This preview only reads the folders.</p><form><div class="folder-form"><label>From<select name="source">${options(eligible)}</select></label><label>To<select name="destination"></select></label></div><button type="submit" class="secondary">Check proposed move</button></form><div class="library-move-results" aria-live="polite"></div>`;
  const form=content.querySelector('form'),results=content.querySelector('.library-move-results'),submit=form.querySelector('button');
  const size=bytes=>new Intl.NumberFormat(undefined,{maximumFractionDigits:2}).format(bytes/1073741824)+' GiB';
  let revision=0;
  const updateDestinations=()=>{
    const source=eligible.find(row=>row.id===Number(form.elements.source.value));
    form.elements.destination.innerHTML=options(eligible.filter(row=>row.id!==source.id&&row.kind===source.kind));
  };
  updateDestinations();
  form.addEventListener('change',event=>{
    revision++;
    results.replaceChildren();
    if(event.target===form.elements.source)updateDestinations();
  });
  form.addEventListener('submit',async event=>{
    event.preventDefault();
    if(state.demo)return;
    const version=++revision;
    submit.disabled=true;
    results.textContent='Checking files and destination…';
    try{
      const plan=await api('/api/admin/library/move/preview',{method:'POST',body:{
        sourceId:Number(form.elements.source.value),destinationId:Number(form.elements.destination.value)
      }});
      if(!current()||revision!==version)return;
      const warnings=[
        plan.limited?'Preview reached its scan limit. Counts are partial.':'',
        plan.conflicts?`${Number(plan.conflicts)} destination conflicts found.`:'',
        plan.unsupported?`${Number(plan.unsupported)} linked, special or separately mounted entries skipped.`:'',
        !plan.writable?'One or both folders lack approved write access.':'',
        !plan.sameFilesystem&&plan.bytes>plan.freeBytes?'The destination has less free space than the scanned files require.':''
      ].filter(Boolean);
      results.innerHTML=`<h4>${Number(plan.files).toLocaleString()} files · ${size(plan.bytes)}</h4>
        <p class="subtle">${plan.sameFilesystem?'Same reported filesystem.':'Different filesystems. A move would need to copy files first.'} ${size(plan.freeBytes)} free at the destination.</p>
        ${warnings.length?`<ul>${warnings.map(value=>`<li>${escape(value)}</li>`).join('')}</ul>`:'<p>No name conflicts found in this preview.</p>'}
        ${plan.examples.length?`<details><summary>Example conflicts</summary><ul>${plan.examples.map(value=>`<li><code>${escape(value)}</code></li>`).join('')}</ul></details>`:''}`;
    }catch(error){
      if(current()&&revision===version)results.textContent=error.message;
    }finally{
      if(current())submit.disabled=false;
    }
  });
}
