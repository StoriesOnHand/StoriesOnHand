'use strict';
window.mountLibrarySetup=async function(container){
  if(!container||container.querySelector('[data-library-setup]'))return;
  const holder=document.createElement('section');holder.className='setup-panel';holder.dataset.librarySetup='true';
  holder.innerHTML='<div class="panel-heading"><div><h2>Set up your library</h2><p>Choose a parent folder. Create category folders or recognize the folders you already have.</p></div><button class="help-context-button" type="button" data-help-topic="folders-and-existing-library-matching">? Help</button></div><div class="panel-body" role="status">Checking mounted folders…</div>';
  container.prepend(holder);const epoch=state.authEpoch,e=escape;
  try{
    const data=await api('/api/admin/library/setup');if(!holder.isConnected||epoch!==state.authEpoch)return;
    const roots=data.roots.filter(root=>root.available),categories=Object.entries(data.categories);
    holder.querySelector('.panel-body').innerHTML=`<details class="library-storage-access"><summary>${data.mode==='shared-library'?'Imports use connected library folders':'Imports currently use the isolated test folder'}</summary><form data-library-storage-form><label>Import destination<select name="mode"><option value="isolated" ${data.mode==='isolated'?'selected':''}>Isolated test folder</option><option value="shared-library" ${data.mode==='shared-library'?'selected':''}>Connected library folders</option></select></label><label class="toggle-row"><span>Allow new imports and category folders inside the approved library mount</span><input type="checkbox" name="allowLibraryWrites" ${data.mode==='shared-library'?'checked':''}></label><p class="subtle">Pause requests before changing this. Existing files stay in place. Your completed-download mount remains read-only.</p><button type="submit" class="secondary">Save import access</button></form></details>
      <form data-library-setup-form><div class="folder-form"><label>Parent folder<select name="root" required>${roots.map(root=>`<option value="${e(root.path)}">${e(root.path)}${root.library?' · library':' · existing media'}</option>`).join('')}</select></label><label>What do you want to do?<select name="mode"><option value="existing">Use my existing folders</option><option value="new">Create category folders</option></select></label></div><fieldset data-setup-categories hidden><legend>Create folders for</legend><div class="library-setup-categories">${categories.map(([kind,label])=>`<label><input type="checkbox" name="kind" value="${e(kind)}" ${['movie','tv','book'].includes(kind)?'checked':''}>${e(label)}</label>`).join('')}</div></fieldset><p class="subtle">${roots.length?'Existing files are scanned by folder name only. No files are moved or renamed.':'Add your media mounts to Compose first, then reopen this page. Your media server and download client must see those same physical folders.'}</p><button type="submit" class="primary" ${!roots.length?'disabled':''}>Preview folders</button></form><div data-library-setup-preview aria-live="polite"></div>`;
    const setup=holder.querySelector('[data-library-setup-form]'),storage=holder.querySelector('[data-library-storage-form]'),preview=holder.querySelector('[data-library-setup-preview]');
    const current=()=>holder.isConnected&&epoch===state.authEpoch;
    let previewVersion=0;
    setup.addEventListener('change',()=>{previewVersion++;holder.querySelector('[data-setup-categories]').hidden=setup.elements.mode.value!=='new';preview.replaceChildren()});
    storage.addEventListener('submit',async event=>{
      event.preventDefault();const button=storage.querySelector('button');button.disabled=true;
      try{await api('/api/admin/library/storage',{method:'PUT',body:{mode:storage.elements.mode.value,allowLibraryWrites:storage.elements.allowLibraryWrites.checked}});if(current()){toast('Import access saved.');render();}}
      catch(error){if(current())toast(error.message)}finally{if(current())button.disabled=false}
    });
    setup.addEventListener('submit',async event=>{
      event.preventDefault();const button=setup.querySelector('button'),version=++previewVersion;button.disabled=true;preview.innerHTML='<p class="subtle">Checking folders…</p>';
      try{
        const result=await api('/api/admin/library/setup/preview',{method:'POST',body:{root:setup.elements.root.value,mode:setup.elements.mode.value,kinds:[...setup.querySelectorAll('[name=kind]:checked')].map(input=>input.value)}});if(!current()||version!==previewVersion)return;
        preview.innerHTML=`<p class="subtle">${e(result.message)}</p>${result.limited?'<p class="subtle">This scan reached its limit. Review the detected folders; add any others individually below.</p>':''}${result.items.length?`<form data-apply-library-setup><div class="library-setup-rows">${result.items.map((row,index)=>`<label><input type="checkbox" name="selection" value="${index}" checked><span><strong>${e(row.name)}</strong><small>${e(data.categories[row.kind])} · ${row.exists?'Existing folder':'New folder'}</small><code>${e(row.path)}</code></span></label>`).join('')}</div><button type="submit" class="primary">Add selected libraries</button></form>`:''}`;
        preview.querySelector('form')?.addEventListener('submit',async applyEvent=>{
          applyEvent.preventDefault();if(!current()||version!==previewVersion)return;const apply=applyEvent.target,submit=apply.querySelector('button');submit.disabled=true;
          try{const saved=await api('/api/admin/library/setup/apply',{method:'POST',body:{planId:result.id,selected:[...apply.querySelectorAll('[name=selection]:checked')].map(input=>Number(input.value))}});if(current()){toast(saved.message);render()}}
          catch(error){if(current())toast(error.message)}finally{if(current())submit.disabled=false}
        });
      }catch(error){if(current()&&version===previewVersion)preview.innerHTML=`<p class="subtle">${e(error.message)}</p>`}finally{if(current())button.disabled=false}
    });
    if(state.demo)holder.querySelectorAll('input,select,button[type=submit]').forEach(input=>input.disabled=true);
  }catch(error){if(holder.isConnected)holder.querySelector('.panel-body').textContent=error.message;}
};
