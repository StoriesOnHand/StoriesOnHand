/* Parse locally and send only the selected reading file to the selected EPUB. */
function mountReadingTransfer(host,identity,books){
  host.insertAdjacentHTML('beforeend',`<details><summary>Move progress, notes &amp; shelves</summary>
    <p class="subtle">Use a Stories on Hand transfer file with the identical EPUB. Or filter your Grimmory Notebook to this book and choose its Markdown export. Grimmory notes are kept as a private notebook without made-up page locations.</p>
    <form data-reading-transfer="${Number(identity)}"><label>EPUB edition<select name="edition">${books.map(book=>`<option value="${escape(book.edition)}">${escape(book.label)}</option>`).join('')}</select></label>
    <label>Reading file<input name="file" type="file" accept="application/json,text/markdown,.json,.md"></label>
    <details><summary>Import Grimmory progress or shelves</summary><p class="subtle">Choose this book’s Grimmory book-details JSON above and the original EPUB below. Only its section location, shelf names and EPUB fingerprint are sent.</p>
      <label>Original EPUB from Grimmory<input name="sourceEpub" type="file" accept=".epub,application/epub+zip"></label></details>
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
  const source=form.elements.sourceEpub?.files[0];
  const status=form.querySelector('[data-transfer-status]'),preview=form.querySelector('[data-transfer-preview]');
  const current=()=>form.isConnected&&state.authEpoch===epoch&&readingTransferPath(form)===path&&form.elements.file.files[0]===file&&form.elements.sourceEpub?.files[0]===source;
  preview.replaceChildren();
  if(!file||file.size>188*1024){status.textContent='Choose a Stories on Hand or Grimmory reading file under 188 KB.';return;}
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
      if(!bundle?.format&&bundle?.primaryFile?.bookType==='EPUB'&&('epubProgress' in bundle||Array.isArray(bundle.shelves))){
        if(!source||!source.name.toLowerCase().endsWith('.epub')||!source.size||source.size>128*1024*1024)
          throw new Error('Choose the original EPUB you used in Grimmory (up to 128 MiB).');
        if(!globalThis.crypto?.subtle)throw new Error('Use HTTPS or localhost to verify the original EPUB.');
        const href=bundle.epubProgress?.href;
        const relative=typeof href==='string'&&!/^[\s/]|[:?\\]/u.test(href)?href.split('#',1)[0]:'';
        const shelves=Array.isArray(bundle.shelves)?bundle.shelves.map(s=>s?.name).filter(n=>typeof n==='string'):[];
        const hash=await globalThis.crypto.subtle.digest('SHA-256',await source.arrayBuffer());
        if(!current())return;
        const cfi=typeof bundle.epubProgress?.cfi==='string'?
          /^epubcfi\((\/6\/[1-9][0-9]{0,4}(?:\[[\w.:-]{1,128}\])?)!/.exec(bundle.epubProgress.cfi)?.[1]:'';
        bundle={format:'grimmory-epub-details-v1',sha256:Array.from(new Uint8Array(hash),b=>b.toString(16).padStart(2,'0')).join(''),href:relative,cfi:cfi||'',shelves};
      }
    }
    const legacy=bundle?.format==='storiesonhand-epub-position-v1';
    const endpoint=legacy?path.replace(/edition-transfer$/,'position-transfer'):path;
    const result=await api(endpoint,{method:'POST',body:legacy?{position:bundle}:{bundle}});
    if(!current())return;
    const summary=legacy?`Section ${result.chapter+1} · ${Math.round(result.offset/100)}% through this section`:
      result.external?(result.notebooksAdded?'One private notebook. No reading position or chapter anchors will be changed.':'This notebook is already saved.'):
      result.grimmory?`${result.positionKept?'Current reading position will be kept.':result.position?`Resume at the start of section ${result.position.chapter+1}.`:'No readable section matched. Reading position won’t change.'} ${Number(result.shelvesAdded)} shelf additions.`:
      `${result.positionSaved?'Saved place will be added. ':result.positionKept?'Current reading position will be kept. ':''}${Number(result.annotationsAdded)} bookmarks or notes · ${Number(result.shelvesAdded)} shelf additions${result.notebooksAdded?' · '+Number(result.notebooksAdded)+' imported notebooks':''}`;
    status.textContent='Review what will be added before importing.';
    preview.innerHTML=`<p><strong>${escape(result.title)}</strong></p><p>${escape(summary)}</p>
      ${result.external?`<p class="subtle">Confirm this Notebook export contains only this book.</p><pre class="reader-notebook-text">${escape(raw.slice(0,500))}</pre>`:''}
      ${result.grimmory&&result.shelfNames.length?`<p>Source shelves: ${escape(result.shelfNames.join(', '))}</p>`:''}
      <button type="button" class="primary" data-confirm-reading-transfer>Import reading data</button>`;
    preview.querySelector('button').onclick=async event=>{
      if(!current())return;
      const button=event.currentTarget;button.disabled=true;
      try{
        const saved=await api(endpoint,{method:'POST',body:legacy?{preview:result.preview}:{preview:result.preview,bundle}});
        if(!current())return;
        status.textContent=saved.positionKept?'Reading data imported. Your current reading position was kept.':saved.message;preview.replaceChildren();
        if(!legacy&&!saved.positionSaved)return;
        const position=legacy?result:saved.position||bundle.position;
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
