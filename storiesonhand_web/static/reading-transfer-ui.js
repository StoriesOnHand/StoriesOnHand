/* Parse locally and send only the selected reading file to the selected EPUB. */
function mountReadingTransfer(host,identity,books){
  host.insertAdjacentHTML('beforeend',`<details><summary>Move progress, notes &amp; shelves</summary>
    <p class="subtle">Use a Stories on Hand transfer file with the identical EPUB. Or filter your Grimmory Notebook to this book and choose its Markdown export. Grimmory notes are kept as a private notebook without made-up page locations.</p>
    <form data-reading-transfer="${Number(identity)}"><label>EPUB edition<select name="edition">${books.map(book=>`<option value="${escape(book.edition)}">${escape(book.label)}</option>`).join('')}</select></label>
    <label>Reading file<input name="file" type="file" accept="application/json,text/markdown,.json,.md"></label>
    <div class="dialog-actions"><button class="secondary" type="submit">Preview import</button><button class="secondary" type="button" data-export-reading-position>Download EPUB reading data</button></div>
    <p role="status" data-transfer-status></p><div data-transfer-preview></div></form></details>`);
}

function readingTransferPath(form){
  return '/api/catalog/'+Number(form.dataset.readingTransfer)+'/book/'+encodeURIComponent(form.elements.edition.value)+'/edition-transfer';
}
document.addEventListener('change',event=>{
  const form=event.target.closest('[data-reading-transfer]');
  if(form){form.querySelector('[data-transfer-preview]').replaceChildren();form.querySelector('[data-transfer-status]').textContent='';}
});
document.addEventListener('submit',async event=>{
  const form=event.target.closest('[data-reading-transfer]');
  if(!form||state.demo)return;
  event.preventDefault();
  const file=form.elements.file.files[0],path=readingTransferPath(form),epoch=state.authEpoch;
  const status=form.querySelector('[data-transfer-status]'),preview=form.querySelector('[data-transfer-preview]');
  const current=()=>form.isConnected&&state.authEpoch===epoch&&readingTransferPath(form)===path&&form.elements.file.files[0]===file;
  preview.replaceChildren();
  if(!file||file.size>188*1024){status.textContent='Choose a Stories on Hand JSON or a single-book Grimmory Markdown file.';return;}
  status.textContent='Checking the EPUB and reading data…';
  try{
    const raw=await file.text();
    if(!current())return;
    let bundle;
    if(file.name.toLowerCase().endsWith('.md')){
      if(file.size>32*1024)throw new Error('Filter your Grimmory Notebook to this book and choose a file under 32 KB.');
      bundle={format:'grimmory-notebook-markdown-v1',markdown:raw};
    }else{
      try{bundle=JSON.parse(raw);}catch{throw new Error('This is not a valid reading JSON file.');}
    }
    const legacy=bundle?.format==='storiesonhand-epub-position-v1';
    const endpoint=legacy?path.replace(/edition-transfer$/,'position-transfer'):path;
    const result=await api(endpoint,{method:'POST',body:legacy?{position:bundle}:{bundle}});
    if(!current())return;
    const summary=legacy?`Section ${result.chapter+1} · ${Math.round(result.offset/100)}% through this section`:
      result.external?(result.notebooksAdded?'One private notebook. No reading position or chapter anchors will be changed.':'This notebook is already saved.'):
      `${result.positionSaved?'Saved place will be added. ':result.positionKept?'Current reading position will be kept. ':''}${Number(result.annotationsAdded)} bookmarks or notes · ${Number(result.shelvesAdded)} shelf additions${result.notebooksAdded?' · '+Number(result.notebooksAdded)+' imported notebooks':''}`;
    status.textContent='Review what will be added before importing.';
    preview.innerHTML=`<p><strong>${escape(result.title)}</strong></p><p>${escape(summary)}</p>
      ${result.external?`<p class="subtle">Confirm this Notebook export contains only this book.</p><pre class="reader-notebook-text">${escape(raw.slice(0,500))}</pre>`:''}
      <button type="button" class="primary" data-confirm-reading-transfer>Import reading data</button>`;
    preview.querySelector('button').onclick=async event=>{
      if(!current())return;
      const button=event.currentTarget;button.disabled=true;
      try{
        const saved=await api(endpoint,{method:'POST',body:legacy?{preview:result.preview}:{preview:result.preview,bundle}});
        if(!current())return;
        status.textContent=saved.positionKept?'Reading data imported. Your current reading position was kept.':saved.message;preview.replaceChildren();
        if(!legacy&&!saved.positionSaved)return;
        const position=legacy?result:bundle.position;
        const picker=form.closest('.reading-picker');
        for(const entry of picker.querySelectorAll('[data-book-edition]')){
          if(entry.dataset.bookEdition!==form.elements.edition.value)continue;
          entry.dataset.bookChapter=String(position.chapter);entry.dataset.bookOffset=String(position.offset);
          entry.querySelector('strong').textContent='Resume reading';
        }
      }catch(error){if(current()){status.textContent=error.message;preview.replaceChildren();}}
    };
  }catch(error){if(current())status.textContent=error.message;}
});
document.addEventListener('click',async event=>{
  const button=event.target.closest('[data-export-reading-position]'),form=button?.closest('[data-reading-transfer]');
  if(!form||state.demo)return;
  const path=readingTransferPath(form),status=form.querySelector('[data-transfer-status]'),epoch=state.authEpoch;
  const current=()=>form.isConnected&&state.authEpoch===epoch&&readingTransferPath(form)===path;
  button.disabled=true;status.textContent='Preparing your saved reading data…';
  try{
    const saved=await api(path);if(!current())return;
    const url=URL.createObjectURL(new Blob([JSON.stringify(saved)],{type:'application/json'}));
    const download=document.createElement('a');download.href=url;download.download='stories-on-hand-epub-reading-data.json';download.click();
    setTimeout(()=>URL.revokeObjectURL(url),1000);
    status.textContent='Download ready. Keep this file private if it contains notes or shelf names.';
  }catch(error){if(current())status.textContent=error.message;}
  finally{if(form.isConnected&&state.authEpoch===epoch)button.disabled=false;}
});
