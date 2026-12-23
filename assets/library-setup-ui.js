'use strict';
window.mountLibrarySetup=async function(container,onApplied){
  if(!container||container.querySelector('[data-library-setup]'))return;
  const holder=document.createElement('section');holder.className='setup-panel';holder.dataset.librarySetup='true';
  holder.innerHTML='<div class="panel-heading"><div><h2>Set up your library</h2><p>Scan existing folders first. Choose where new downloads go separately.</p></div><button class="help-context-button" type="button" data-help-topic="folders-and-existing-library-matching">? Help</button></div><div class="panel-body" role="status">Checking mounted folders…</div>';
  container.prepend(holder);const epoch=state.authEpoch,e=escape,current=()=>holder.isConnected&&epoch===state.authEpoch;
  try{
    const data=await api('/api/admin/library/setup');if(!current())return;
    // Server contract: {libraryRoot, approvedRoots:[path], roots:[path], folders:[...]}.
    const categories={movie:'Movies',tv:'TV Shows',anime:'Anime',book:'Books',audiobook:'Audiobooks',manga:'Manga',manhwa:'Manhwa',comic:'Comics',webtoon:'Webtoons'};
    const roots=Array.isArray(data.roots)?data.roots.map(String):[];
    const approved=Array.isArray(data.approvedRoots)?data.approvedRoots.map(String):[];
    let previewVersion=0;
    holder.querySelector('.panel-body').innerHTML=`<section class="library-import-access"><h3>New downloads · separate from scanning</h3><p data-storage-status></p><p class="subtle">Scanning existing folders is read-only. Creating folder entries needs one of the deployment's writable library roots${approved.length?': '+approved.map(path=>`<code>${e(path)}</code>`).join(', '):' — none are approved right now'}. Existing files are never moved, renamed or modified by this form.</p><p data-storage-error role="alert" hidden></p></section>
      <form data-library-setup-form><h3>Scan existing folders or create new ones</h3><div class="folder-form"><label>Parent folder<select name="root" required>${roots.map(root=>`<option value="${e(root)}">${e(root)}${root===String(data.libraryRoot)?' · library':''}</option>`).join('')}</select></label><label>What do you want to do?<select name="mode"><option value="existing">Scan my existing folders (read-only)</option><option value="new">Create category folders for new imports</option></select></label></div><fieldset data-setup-categories hidden><legend>Create folders for</legend><div class="library-setup-categories">${Object.entries(categories).map(([kind,label])=>`<label><input type="checkbox" name="kind" value="${e(kind)}" ${['movie','tv','book'].includes(kind)?'checked':''}>${e(label)}</label>`).join('')}</div></fieldset><p class="subtle">${roots.length?'Existing-folder scans recognise the standard category folder names. Anything else in the folder is left alone.':'Add your media mounts to Compose first, then reopen this page.'}</p><button type="submit" class="primary" ${!roots.length?'disabled':''}>Preview folders</button></form><div data-library-setup-preview aria-live="polite"></div><details class="library-matching-help"><summary>Why are existing movies or shows missing?</summary><p>Movie/show availability is matched through your connected Plex, Emby or Jellyfin server and its folder mappings. Reading metadata can be scanned from local files. Adding folders does not request or download titles.</p><a href="/settings/server" data-nav="server">Check connections</a> · <a href="/help#folders-and-existing-library-matching" target="_blank" rel="noopener">Folder matching help ↗</a></details>`;
    const setup=holder.querySelector('[data-library-setup-form]'),preview=holder.querySelector('[data-library-setup-preview]'),status=holder.querySelector('[data-storage-status]');
    function updateUx(){
      const mode=setup.elements.mode.value;
      holder.querySelector('[data-setup-categories]').hidden=mode!=='new';
      status.textContent=approved.length?'Writable library roots approved: '+approved.join(', ')+'. New folders can be created there.':'No writable library roots are approved. Existing folders can still be scanned read-only; creating new folders will be rejected until the deployment approves one.';
    }
    setup.addEventListener('change',()=>{previewVersion++;preview.replaceChildren();updateUx();});
    setup.addEventListener('submit',async event=>{
      event.preventDefault();const button=setup.querySelector('button[type=submit]'),version=++previewVersion,mode=setup.elements.mode.value;
      const kinds=[...setup.querySelectorAll('[name=kind]:checked')].map(input=>input.value);
      if(mode==='new'&&!kinds.length){preview.innerHTML='<p role="alert">Choose at least one category to create.</p>';return;}
      button.disabled=true;preview.innerHTML='<p class="subtle">Checking folders…</p>';
      try{
        const result=await api('/api/admin/library/setup/preview',{method:'POST',body:{root:setup.elements.root.value,mode,kinds}});
        if(!current()||version!==previewVersion)return;
        const items=Array.isArray(result.items)?result.items:[];
        preview.innerHTML=`<p class="subtle">${e(result.message||'Review these folders, then add the ones you want.')}</p>${result.limited?'<p class="subtle">This scan reached its limit. Add any other folders individually below.</p>':''}${items.length?`<form data-apply-library-setup><div class="library-setup-rows">${items.map((row,index)=>`<label><input type="checkbox" name="selection" value="${index}" checked><span><strong>${e(row.name)}</strong><small>${e(categories[row.kind]||row.kind)} · ${row.exists?'Existing folder':'New folder'}</small><code>${e(row.path)}</code></span></label>`).join('')}</div>${mode==='existing'?'<p class="subtle">Read-only scan: no downloads or file changes.</p>':''}<div class="dialog-actions"><button type="button" class="secondary" data-cancel-preview>Cancel</button><button type="submit" class="primary">${mode==='existing'?'Add selected libraries for scanning':'Create selected libraries'}</button></div></form>`:'<p class="subtle">No matching category folders were found in that location.</p>'}`;
        preview.querySelector('[data-cancel-preview]')?.addEventListener('click',()=>preview.replaceChildren());
        preview.querySelector('form')?.addEventListener('submit',async applyEvent=>{
          applyEvent.preventDefault();if(!current()||version!==previewVersion)return;const apply=applyEvent.target;
          const selected=[...apply.querySelectorAll('[name=selection]:checked')].map(input=>Number(input.value));
          if(!selected.length){toast('Select at least one folder.');return;}
          apply.querySelectorAll('button').forEach(control=>control.disabled=true);
          try{
            const saved=await api('/api/admin/library/setup/apply',{method:'POST',body:{planId:result.id,selected}});
            if(current()){toast(saved.message||'Library folders added.');if(typeof onApplied==='function')await onApplied();else location.reload();}
          }catch(error){if(current()){apply.querySelectorAll('button').forEach(control=>control.disabled=false);toast(error.message);}}
        });
      }catch(error){if(current()&&version===previewVersion)preview.innerHTML=`<p role="alert">${e(error.message)}</p>`;}finally{if(current())button.disabled=false;}
    });
    mountLibraryMovePreview(holder);
    updateUx();if(state.demo)holder.querySelectorAll('input,select,button[type=submit]').forEach(input=>input.disabled=true);
  }catch(error){if(current())holder.querySelector('.panel-body').textContent=error.message;}
};


function mountLibraryMovePreview(holder){
  const panel=document.createElement('section');
  panel.className='setup-panel library-tool-card';
  panel.innerHTML=`<div class="panel-heading"><div><h2>Bulk library operations</h2><p>Move a whole folder, import a staging batch, or review duplicate editions.</p></div></div><div class="panel-body"><p class="subtle">These tools preview every matching file, then wait for an explicit confirmation. They do not rename unknown files, and the duplicate report never deletes or merges anything.</p><a class="cine-pillbtn" href="/library-tools" data-nav="library-tools">Open library tools</a></div>`;
  holder.after(panel);
}
