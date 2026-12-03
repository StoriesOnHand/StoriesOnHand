'use strict';

async function readingShelves(titleId, restoreId=null) {
  const version = beginDialog({push:restoreId===null});
  const epoch = state.authEpoch;
  const root = $('#detail-content');
  const active = () => dialogVersion === version && state.authEpoch === epoch && $('#detail-dialog').open;
  root.innerHTML = '<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Reading shelves</h2><p role="status">Loading shelves…</p></section>';
  try {
    const data = await api('/api/reading-shelves');
    if (!active()) return;
    const shelves = data.shelves;
    const creating = !shelves.length;
    root.innerHTML = `<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button>
      <h2>${titleId?'Save to a reading shelf':'Reading shelves'}</h2><div class="subtitle-timing-fields">
      <label>My shelves<select data-shelf-select></select></label>
      <details ${creating?'open':''}><summary>Create a shelf</summary><form data-shelf-create>
      <label>Shelf name<input required maxlength="64" name="name" autocomplete="off"></label>
      <button class="secondary" type="submit">Create shelf</button></form></details></div>
      <div data-shelf-body></div><p role="status" data-shelf-status></p>
      ${!titleId?'<details><summary>Find matching EPUBs for reading transfers</summary><form data-reader-match><p>Choose reading data from Stories on Hand or Grimmory. Add the EPUBs used in Grimmory to verify their contents. Only proposed matches are shown until you confirm.</p><label>Reading JSON files<input name="documents" type="file" accept=".json,application/json" multiple required></label><label>Original Grimmory EPUBs<input name="epubs" type="file" accept=".epub,application/epub+zip" multiple></label><button type="submit" class="secondary">Find exact editions</button><p role="status"></p><div data-reader-match-result></div></form></details>':''}</section>`;
    if(!titleId)mountReaderMatch(root,active);
    const select = root.querySelector('[data-shelf-select]');
    const panel = root.querySelector('[data-shelf-body]');
    const status = root.querySelector('[data-shelf-status]');
    let sequence = 0;
    function options(selected) {
      select.replaceChildren(...shelves.map(s => new Option(s.name,s.id)));
      if (selected) select.value = String(selected);
      select.disabled = !shelves.length;
    }
    async function load(message='') {
      const turn = ++sequence;
      const shelf = Number(select.value);
      select.dataset.shelfCurrent=String(shelf);
      select.dataset.shelfTitle=String(titleId||0);
      const current = () => active() && turn === sequence && Number(select.value) === shelf;
      panel.replaceChildren();
      status.textContent = message;
      if (!shelf) return;
      const base = '/api/reading-shelves/'+shelf;
      try {
        const {items} = await api(base);
        if (!current()) return;
        const local = items.filter(i=>!i.ref).length;
        const member = titleId && items.some(i=>i.id===titleId);
        panel.innerHTML = `${titleId?`<button type="button" class="primary" data-shelf-add>${member?'Remove from this shelf':'Add to this shelf'}</button>`:''}
          <p>${items.length} visible title${items.length===1?'':'s'}</p>
          <div data-shelf-rows></div><div class="pagination" data-shelf-pages></div>
          <details><summary>Transfer shelf titles</summary>
          <p>Import matches public catalog IDs already known to this server. Open a missing title here, then try the file again.</p>
          <a class="secondary" href="${base}/export" download="reading-shelf.json">Export shelf file</a>
          ${local?`<p>${local} local-only title${local===1?' is':'s are'} excluded from export.</p>`:''}
          <label>Import a shelf file<input type="file" accept=".json,application/json" data-shelf-file></label>
          <button type="button" class="secondary" data-shelf-import hidden>Import matched titles</button></details>
          <details><summary>Import Kavita reading lists</summary>
          <p>Choose up to four Kavita CBL or JSON reading lists for this shelf. Review series matches before adding them. Shelves don’t preserve individual issues or reading order.</p>
          <label>Kavita list files<input type="file" multiple accept=".cbl,.json,text/xml,application/json" data-cbl-file></label>
          <div data-cbl-review aria-live="polite"></div></details>
          <details><summary>Bring titles from Mihon or Suwayomi</summary>
          <p>Choose a .tachibk backup. Your browser reads the file and sends supported series addresses to check for matches.</p>
          <label>Backup file<input type="file" accept=".tachibk,.gz" data-mihon-file></label><div data-mihon-review></div></details>
          <details><summary>Remove shelf</summary><form data-shelf-remove><label>Enter this shelf’s name<input name="name" required autocomplete="off"></label>
          <small>This removes the list. Your titles and files stay in the library.</small><button class="secondary" type="submit">Remove shelf</button></form></details>`;
        const change = async(id,enabled) => {
          await api(base+'/titles',{method:'POST',body:{catalogId:id,enabled}});
          if(current()) await load(enabled?'Added to shelf.':'Removed from shelf.');
        };
        function action(element,handler) {
          element.onclick = async () => {
            element.disabled = true;
            try { await handler(); } catch(error) { if(current())status.textContent=error.message; }
            finally { if(current() && element.isConnected)element.disabled=false; }
          };
        }
        if(titleId) action(panel.querySelector('[data-shelf-add]'),()=>change(titleId,!member));
        const rows = panel.querySelector('[data-shelf-rows]');
        const pages = panel.querySelector('[data-shelf-pages]');
        function renderPage(page) {
          rows.innerHTML = items.slice(page*20,page*20+20).map(i=>`<div class="blocked-row"><button class="text-button" data-open="${i.id}">${escape(i.title)}</button><button class="text-button" data-remove="${i.id}" aria-label="Remove ${escape(i.title)} from shelf">Remove</button></div>`).join('');
          rows.querySelectorAll('[data-open]').forEach(b=>b.onclick=()=>{
            const id=Number(b.dataset.open), item=items.find(row=>row.id===id);
            if(!state.cards.has(id))state.cards.set(id,{...item,catalogId:id});
            showDetails(id,true);
          });
          rows.querySelectorAll('[data-remove]').forEach(b=>action(b,()=>change(Number(b.dataset.remove),false)));
          pages.replaceChildren();
          if(items.length<=20)return;
          for(const [text,next] of [['Previous',page-1],['Next',page+1]]) {
            const button=document.createElement('button');button.type='button';button.className='secondary';button.textContent=text;
            button.disabled=next<0||next*20>=items.length;button.onclick=()=>renderPage(next);pages.append(button);
          }
        }
        renderPage(0);
        const upload = panel.querySelector('[data-shelf-file]');
        const apply = panel.querySelector('[data-shelf-import]');
        let fileGeneration=0, manifest=null;
        upload.onchange = async () => {
          const generation=++fileGeneration;
          const live=()=>current() && generation===fileGeneration;
          manifest=null;apply.hidden=true;status.textContent='';
          try {
            const file=upload.files[0];if(!file)return;
            if(file.size>61440)throw new Error('Choose a shelf file under 60 KB.');
            const candidate=JSON.parse(await file.text());if(!live())return;
            const preview=await api(base+'/import',{method:'POST',body:{manifest:candidate,apply:false}});
            if(!live())return;
            status.textContent=`${preview.additions} to add · ${preview.existing} already on shelf · ${preview.unavailable} unavailable.`;
            manifest=candidate;apply.hidden=!preview.additions;
          } catch(error) { if(live())status.textContent=error instanceof SyntaxError?'Choose a valid JSON shelf file.':error.message; }
        };
        action(apply,async()=>{
          if(!manifest)return;
          const result=await api(base+'/import',{method:'POST',body:{manifest,apply:true}});
          if(current())await load(`${result.additions} added · ${result.existing} already on shelf · ${result.unavailable} unavailable.`);
        });
        const cbl=panel.querySelector('[data-cbl-file]'),cblReview=panel.querySelector('[data-cbl-review]');
        let cblGeneration=0;
        cbl.onchange=async()=>{
          const generation=++cblGeneration;
          const live=()=>current()&&generation===cblGeneration;
          cblReview.replaceChildren();
          const files=[...cbl.files];
          if(!files.length)return;
          try{
            if(files.length>4||files.some(file=>file.size>32*1024))
              throw new Error('Choose up to four Kavita reading lists under 32 KB each.');
            const data=await Promise.all(files.map(file=>file.text()));
            if(!live())return;
            const result=await api(base+'/cbl',{method:'POST',body:{files:data}});
            if(!live())return;
            const seen=new Set();
            const matched=result.entries.filter(row=>{
              if(!row.match||seen.has(row.match.id))return false;
              seen.add(row.match.id);return true;
            });
            const unmatched=result.entries.filter(row=>!row.match);
            const details=row=>[row.sourceList,row.series,row.startYear?'Started '+row.startYear:'',row.volume?'Volume '+row.volume:'',row.issue?'Issue '+row.issue:''].filter(Boolean).join(' · ')||'Unnamed entry';
            cblReview.innerHTML=`<p><strong>${escape(result.name)}</strong> · ${matched.length} distinct series to review · ${unmatched.length} entries without a unique match</p>
              <div class="library-move-results">${matched.map(row=>`<label class="inline-check"><input type="checkbox" value="${Number(row.match.id)}" data-cbl-match>
                <span><strong>${escape(row.match.title)}</strong><small>${escape(details(row))}</small></span></label>`).join('')}</div>
              ${unmatched.length?`<details><summary>See unmatched entries</summary><ul>${unmatched.map(row=>`<li>${escape(details(row))}${row.ambiguous?' · More than one series matches':''}</li>`).join('')}</ul></details>`:''}
              ${matched.length?'<button type="button" class="secondary" data-cbl-confirm disabled>Add selected series</button>':''}<p data-cbl-status role="status"></p>`;
            const confirm=cblReview.querySelector('[data-cbl-confirm]');
            if(!confirm)return;
            const selected=()=>[...cblReview.querySelectorAll('[data-cbl-match]:checked')].map(input=>Number(input.value));
            cblReview.onchange=()=>{confirm.disabled=!selected().length;};
            confirm.onclick=async()=>{
              if(!live()||!selected().length)return;
              confirm.disabled=true;
              try{
                const done=await api(base+'/cbl',{method:'POST',body:{preview:result.preview,titles:selected()}});
                if(live())await load(`${done.additions} added · ${done.existing} already on shelf · ${done.unavailable} no longer available.`);
              }catch(error){if(live()){confirm.disabled=!selected().length;cblReview.querySelector('[data-cbl-status]').textContent=error.message;}}
            };
          }catch(error){if(live())cblReview.textContent=error.message;}
        };
        const backup=panel.querySelector('[data-mihon-file]'),review=panel.querySelector('[data-mihon-review]');
        let backupGeneration=0,known=null;
        backup.onchange=async()=>{
          const generation=++backupGeneration;review.textContent='Reading the backup…';known=null;
          const live=()=>current()&&generation===backupGeneration;
          try{
            const file=backup.files[0];if(!file){review.replaceChildren();return;}
            const result=await readMihonBackup(file);if(!live())return;known=result;
            await previewBackup(0,generation);
          }catch(error){if(live())review.textContent=error.message;}
        };
        async function previewBackup(offset,generation){
          const live=()=>current()&&generation===backupGeneration;
          const page=known.items.slice(offset,offset+50);
          const note=`${known.items.length} supported series · ${known.unsupported} unsupported entries`;
          if(!page.length){review.textContent=note;return;}
          review.textContent='Checking catalog matches…';
          try{
            const result=await api(base+'/source-matches',{method:'POST',body:{urls:page.map(row=>row.url)}});
            if(!live())return;
            review.innerHTML=`<p>${note}</p><p class="subtle">Review the backup titles before adding them. Adding a shelf title does not request a download.</p>
              <div class="library-move-results">${page.map((row,index)=>`<div class="blocked-row"><span>${escape(row.title)}</span>
                <button type="button" class="secondary" data-backup-item="${index}">${result.items[index]?'Add to shelf':'Verify source & add'}</button></div>`).join('')}</div>
              <div class="dialog-actions">${offset?'<button class="secondary" type="button" data-backup-page="-50">Previous</button>':''}${offset+50<known.items.length?'<button class="secondary" type="button" data-backup-page="50">Next</button>':''}<button class="secondary" type="button" data-backup-done>Done</button></div><p role="status"></p>`;
            const message=review.querySelector('[role=status]');
            review.querySelector('[data-backup-done]').onclick=()=>load();
            review.querySelectorAll('[data-backup-page]').forEach(button=>button.onclick=()=>previewBackup(offset+Number(button.dataset.backupPage),++backupGeneration));
            review.querySelectorAll('[data-backup-item]').forEach(button=>button.onclick=async()=>{
              const index=Number(button.dataset.backupItem);button.disabled=true;message.textContent='';
              const panelLive=()=>live()&&button.isConnected;
              try{
                const match=result.items[index];
                const title=match?.id||(await api('/api/reading-source/resolve',{method:'POST',body:{url:page[index].url}})).item.catalogId;
                if(!panelLive())return;
                await api(base+'/titles',{method:'POST',body:{catalogId:title,enabled:true}});
                if(panelLive()){button.textContent='Added';message.textContent='Title added to this shelf.';}
              }catch(error){if(panelLive()){button.disabled=false;message.textContent=error.message;}}
            });
          }catch(error){if(live())review.textContent=error.message;}
        }
        panel.querySelector('[data-shelf-remove]').onsubmit=async event=>{
          event.preventDefault();
          try {
            await api(base+'/remove',{method:'POST',body:{confirmName:event.currentTarget.elements.name.value}});
            if(!current())return;
            shelves.splice(shelves.findIndex(s=>s.id===shelf),1);options();await load('Shelf removed.');
          } catch(error) { if(current())status.textContent=error.message; }
        };
      } catch(error) { if(current())status.textContent=error.message; }
    }
    options(shelves.some(s=>s.id===restoreId)?restoreId:null);
    select.onchange=()=>load();
    root.querySelector('[data-shelf-create]').onsubmit=async event=>{
      event.preventDefault();
      const field=event.currentTarget.elements.name;
      try {
        const added=await api('/api/reading-shelves',{method:'POST',body:{name:field.value}});
        if(!active())return;
        shelves.push(added);options(added.id);field.value='';field.closest('details').open=false;
        await load('Shelf created.');
      } catch(error) { if(active())status.textContent=error.message; }
    };
    await load();
  } catch(error) { if(active())root.querySelector('[role=status]').textContent=error.message; }
}
document.addEventListener('click',event=>{
  const button=event.target.closest('[data-reading-shelves]');
  if(button)readingShelves(Number(button.dataset.readingShelves)||null);
});
