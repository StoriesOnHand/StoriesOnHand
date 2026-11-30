'use strict';

window.mountInventorySettings = async function(container) {
  if (!container || container.querySelector('[data-inventory-mappings]')) return;
  const holder = document.createElement('section');
  holder.className = 'setup-panel'; holder.dataset.inventoryMappings = 'true';
  holder.innerHTML = '<div class="panel-heading"><div><h2>Match existing libraries</h2><p>Connect the folders your media servers see to the folders mounted in Stories on Hand.</p></div></div><div class="panel-body" role="status">Loading folder mappings…</div>';
  const status=container.querySelector('#refresh-inventory')?.closest('section');
  if(status)(status.closest('.mobile-settings-section')||status).after(holder);else container.append(holder);
  const e = value => String(value ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  const mediaNames = {plex:'Plex',emby:'Emby',jellyfin:'Jellyfin',audiobookshelf:'Audiobookshelf'};
  const readingNames = {book:'Books',audiobook:'Audiobooks',manga:'Manga',manhwa:'Manhwa',comic:'Comics',webtoon:'Webtoons'};
  const choices = (names, selected) => Object.entries(names).map(([key,name]) => `<option value="${key}"${key===selected?' selected':''}>${name}</option>`).join('');
  const mappingRow = (provider='plex', pair={}) => `<div class="folder-form inventory-map-row" data-inventory-mapping><label>Server<select name="provider">${choices(mediaNames,provider)}</select></label><label>Folder on that server<input name="serverPath" required maxlength="1000" placeholder="/media/movies" value="${e(pair.serverPath)}"></label><label>Same folder mounted here<input name="localPath" required maxlength="1000" placeholder="/library/video/movies" value="${e(pair.localPath)}"></label><div><button type="button" class="text-button" data-remove-mapping>Remove</button></div></div>`;
  const readingRow = (entry={}) => `<div class="folder-form" data-reading-root><label>Category<select name="kind">${choices(readingNames,entry.kind||'book')}</select></label><label>Mounted reading folder<input name="path" required maxlength="1000" placeholder="/library/reading/ebooks" value="${e(entry.path)}"></label><div><button type="button" class="text-button" data-remove-mapping>Remove</button></div></div>`;
  try {
    const data = await api('/api/admin/library/mappings');
    if (!holder.isConnected) return;
    holder.querySelector('.panel-body').outerHTML = `<form class="panel-body" data-inventory-form>
      ${data.configurationNeedsReview?'<p class="error" role="alert">The saved mappings no longer fit this deployment. Review and save the mounted folders below.</p>':''}
      <label class="check-row"><input name="enabled" type="checkbox"${data.enabled?' checked':''}> Match existing files automatically</label>
      <p class="subtle">Available mounts: ${(data.approvedRoots||[]).map(e).join(' · ')}. Matching reads metadata and checks file existence.</p>
      <label>Library source<select name="primaryServer">${choices({auto:'Automatic: one healthy server, with fallback',plex:'Plex',emby:'Emby',jellyfin:'Jellyfin',all:'All servers: for different library collections'},data.primaryServer||'auto')}</select></label><p class="subtle">Use Automatic when your servers share the same folders. It avoids scanning and caching the same files three times. Identical approved paths need no folder mapping.</p>
      <div data-inventory-rows>${Object.entries(data.pathMappings||{}).flatMap(([provider,pairs])=>pairs.map(pair=>mappingRow(provider,pair))).join('')}</div>
      <button class="secondary" type="button" data-add-inventory-mapping>Add server folder</button>
      <details class="inventory-reading-roots"><summary>Book and illustrated library folders</summary><p class="subtle">Read ISBN, author and series metadata from files already in these folders.</p><div data-reading-rows>${(data.readingRoots||[]).map(readingRow).join('')}</div><button class="secondary" type="button" data-add-reading-root>Add reading folder</button></details>
      <div class="folder-form inventory-interval"><label>Refresh every (minutes)<input name="interval" type="number" min="5" max="1440" step="1" value="${Math.round(Number(data.intervalSeconds||600)/60)}" required></label><div><button class="primary" type="submit">Save library matching</button></div></div>
      <p class="error" role="alert" data-inventory-error hidden></p></form>`;
    holder.addEventListener('click', event => {
      if(event.target.closest('[data-add-inventory-mapping]')) holder.querySelector('[data-inventory-rows]').insertAdjacentHTML('beforeend',mappingRow());
      if(event.target.closest('[data-add-reading-root]')) holder.querySelector('[data-reading-rows]').insertAdjacentHTML('beforeend',readingRow());
      if(event.target.closest('[data-remove-mapping]')) event.target.closest('[data-inventory-mapping],[data-reading-root]')?.remove();
    });
    holder.querySelector('form').addEventListener('submit',async event => {
      event.preventDefault();const form=event.target, button=form.querySelector('[type=submit]'),error=form.querySelector('[data-inventory-error]');button.disabled=true;error.hidden=true;
      const pathMappings={};
      form.querySelectorAll('[data-inventory-mapping]').forEach(row=>{const provider=row.querySelector('[name=provider]').value;(pathMappings[provider]||=[]).push({serverPath:row.querySelector('[name=serverPath]').value.trim(),localPath:row.querySelector('[name=localPath]').value.trim()});});
      const readingRoots=Array.from(form.querySelectorAll('[data-reading-root]'),row=>({kind:row.querySelector('[name=kind]').value,path:row.querySelector('[name=path]').value.trim()}));
      try {const result=await api('/api/admin/library/mappings',{method:'POST',body:{enabled:form.elements.enabled.checked,intervalSeconds:Number(form.elements.interval.value)*60,primaryServer:form.elements.primaryServer.value,pathMappings,readingRoots}});toast(result.message);}
      catch(failure){error.textContent=failure.message;error.hidden=false;}
      finally{button.disabled=false;}
    });
  } catch(error) {if(holder.isConnected)holder.querySelector('.panel-body').textContent=error.message;}
};
