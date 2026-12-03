/* Parse locally and send only the selected reading file to the selected EPUB. */
let readingBatch={epoch:null,items:[],busy:false};
function currentReadingBatch(){
  if(readingBatch.epoch!==state.authEpoch)readingBatch={epoch:state.authEpoch,items:[],busy:false};
  return readingBatch;
}
window.addEventListener('storiesonhand:account-changed',()=>{readingBatch={epoch:null,items:[],busy:false};});

function renderReadingBatch(host){
  const node=host.querySelector('[data-reading-batch]');
  if(!node)return;
  const batch=currentReadingBatch();
  const items=batch.items;
  node.innerHTML=items.length?`<h3>Reviewed import batch</h3><p class="subtle">Import together or remove an edition. Previews expire after ten minutes. This queue stays in this tab and clears when you sign out.</p>
    <ul>${items.map((item,index)=>`<li><strong>${escape(item.title)}</strong> · ${escape(item.summary)}
      <button type="button" class="text-button" data-reading-remove="${index}" ${batch.busy?'disabled':''}>Remove</button></li>`).join('')}</ul>
    <button type="button" class="primary" data-import-reading-batch ${batch.busy?'disabled':''}>Import ${items.length} reviewed ${items.length===1?'edition':'editions'}</button>`:
    '<p class="subtle">Moving several editions? Add each preview to the batch, then import them together.</p>';
}

document.addEventListener('click',async event=>{
  const control=event.target.closest('[data-import-reading-batch],[data-reading-remove]');
  const host=control?.closest('[data-reading-transfer]');
  if(!host||state.demo)return;
  const batch=currentReadingBatch();
  if(batch.busy)return;
  const status=host.querySelector('[data-batch-status]');
  if(control.hasAttribute('data-reading-remove')){
    batch.items.splice(Number(control.dataset.readingRemove),1);
    status.textContent='';
    renderReadingBatch(host);return;
  }
  if(!batch.items.length)return;
  const items=batch.items.map(item=>item.payload);
  batch.busy=true;renderReadingBatch(host);
  status.textContent='Importing the reviewed editions…';
  try{
    const result=await api('/api/reading/edition-transfer/batch',{method:'POST',body:{items}});
    if(currentReadingBatch()!==batch)return;
    batch.items=[];
    if(host.isConnected){
      status.textContent=`Imported ${result.items.length} reviewed ${result.items.length===1?'edition':'editions'}. Existing reading positions were kept.`;
      host.querySelector('[data-transfer-preview]').replaceChildren();
    }
  }catch(error){
    if(host.isConnected&&currentReadingBatch()===batch)status.textContent=error.message;
  }finally{
    batch.busy=false;
    if(host.isConnected&&currentReadingBatch()===batch)renderReadingBatch(host);
  }
});
function mountReadingTransfer(host,identity,books){
  host.insertAdjacentHTML('beforeend',`<details><summary>Move progress, notes &amp; shelves</summary>
    <p class="subtle">Use a Stories on Hand transfer file with the identical EPUB. Or filter your Grimmory Notebook to this book and choose its Markdown export. Grimmory notes are kept as a private notebook without made-up page locations.</p>
    <form data-reading-transfer="${Number(identity)}"><label>EPUB edition<select name="edition">${books.map(book=>`<option value="${escape(book.edition)}">${escape(book.label)}</option>`).join('')}</select></label>
    <label>Reading file<input name="file" type="file" accept="application/json,text/markdown,.json,.md"></label>
    <details><summary>Import Grimmory progress or shelves</summary><p class="subtle">Choose this book’s Grimmory book-details JSON above and the original EPUB below. Only its section location, shelf names and EPUB fingerprint are sent.</p>
      <label>Original EPUB from Grimmory<input name="sourceEpub" type="file" accept=".epub,application/epub+zip"></label></details>
    <div class="dialog-actions"><button class="secondary" type="submit">Preview import</button><button class="secondary" type="button" data-export-reading-position>Download EPUB reading data</button></div>
    <p role="status" data-transfer-status></p><div data-transfer-preview></div>
    <div data-reading-batch></div><p role="status" data-batch-status></p></form></details>`);
  renderReadingBatch(host);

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
      <div class="dialog-actions"><button type="button" class="primary" data-confirm-reading-transfer>Import reading data</button>
      ${legacy?'':'<button type="button" class="secondary" data-queue-reading-import>Add to import batch</button>'}</div>`;
    const queue=preview.querySelector('[data-queue-reading-import]');
    if(queue)queue.onclick=()=>{
      if(!current())return;
      const batch=currentReadingBatch();
      if(batch.busy)return;
      const payload={catalogId:Number(form.dataset.readingTransfer),edition:form.elements.edition.value,bundle,preview:result.preview};
      const next={payload,title:result.title,summary};
      const index=batch.items.findIndex(item=>item.payload.catalogId===payload.catalogId&&item.payload.edition===payload.edition);
      const items=[...batch.items];
      if(index>=0)items[index]=next;else items.push(next);
      if(items.length>8||new TextEncoder().encode(JSON.stringify({items:items.map(item=>item.payload)})).length>512*1024){
        status.textContent='This batch can hold up to eight editions and 512 KB. Import or remove some first.';return;
      }
      batch.items=items;
      status.textContent='Added to the import batch.';
      preview.replaceChildren();
      renderReadingBatch(form);
    };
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

async function readerMatchEntry(file,epubs){
  const data=JSON.parse(await file.text());
  if(data?.format==='storiesonhand-epub-library-v1'&&typeof data.bookTitle==='string'){
    const {bookTitle,bookRef,...bundle}=data;
    return {title:bookTitle,...(bookRef?{ref:bookRef}:{}),bundle};
  }
  if(!data?.format&&data?.primaryFile?.bookType==='EPUB'){
    const title=data.metadata?.title||data.title;
    const basename=data.primaryFile.fileName;
    if(typeof title!=='string'||typeof basename!=='string'||!/^[^/\\]+\.epub$/i.test(basename))throw Error('No unambiguous title and EPUB filename were found.');
    const originals=epubs.filter(book=>book.name.toLowerCase()===basename.toLowerCase());
    if(originals.length!==1||!originals[0].size||originals[0].size>128*1024*1024)
      throw Error('Select one original EPUB with the filename recorded by Grimmory.');
    if(!globalThis.crypto?.subtle)throw Error('Open Stories on Hand over HTTPS to check EPUB files.');
    const bytes=await crypto.subtle.digest('SHA-256',await originals[0].arrayBuffer());
    const hash=Array.from(new Uint8Array(bytes),value=>value.toString(16).padStart(2,'0')).join('');
    const href=data.epubProgress?.href;
    const relative=typeof href==='string'&&!/^[\s/]|[:?\\]/u.test(href)?href.split('#',1)[0]:'';
    const cfi=typeof data.epubProgress?.cfi==='string'?
      /^epubcfi\((\/6\/[1-9][0-9]{0,4}(?:\[[\w.:-]{1,128}\])?)!/.exec(data.epubProgress.cfi)?.[1]:'';
    const shelves=Array.isArray(data.shelves)?data.shelves.map(s=>s?.name).filter(n=>typeof n==='string'):[];
    if(!relative&&!cfi&&!shelves.length)throw Error('This file has no supported location or shelves to move.');
    return {title,bundle:{format:'grimmory-epub-details-v1',sha256:hash,href:relative,cfi:cfi||'',shelves}};
  }
  throw Error('Choose a newly exported Stories on Hand EPUB bundle or Grimmory book details JSON.');
}

function mountReaderMatch(root,active){
  const form=root.querySelector('[data-reader-match]');
  if(!form)return;
  const status=form.querySelector('[role=status]'),choices=form.querySelector('[data-reader-match-result]');
  const preview=form.querySelector('button');
  let generation=0;
  form.addEventListener('change',()=>{generation++;choices.replaceChildren();status.textContent='';});
  form.onsubmit=async event=>{
    event.preventDefault();
    if(!active()||state.demo)return;
    const version=++generation,current=()=>active()&&form.isConnected&&version===generation;
    const documents=[...form.elements.documents.files],books=[...form.elements.epubs.files];
    choices.replaceChildren();
    if(!documents.length||documents.length>8||documents.some(file=>file.size>188*1024)
      ||books.length>8||books.reduce((size,file)=>size+file.size,0)>256*1024*1024){
      status.textContent='Choose up to eight JSON files and up to 256 MiB of EPUBs.';return;
    }
    preview.disabled=true;status.textContent='Checking exact editions…';
    try{
      const entries=[],skipped=[];
      for(const file of documents){
        try{entries.push(await readerMatchEntry(file,books));}
        catch(error){skipped.push(file.name+' · '+error.message);}
        if(!current())return;
      }
      if(!entries.length){status.textContent=skipped.join(' | ');return;}
      const encoded=new TextEncoder().encode(JSON.stringify({items:entries})).length;
      if(encoded>480*1024)throw Error('This preview is too large. Select a smaller batch.');
      const result=await api('/api/reading/edition-transfer/match',{method:'POST',body:{items:entries}});
      if(!current())return;
      const used=new Set(),matched=[];
      result.items.forEach((row,index)=>{
        if(!row.matched){skipped.push(entries[index].title+' · '+(row.reason==='review-required'?'Needs manual edition review':'No readable exact edition'));return;}
        const key=row.catalogId+'/'+row.edition;
        if(used.has(key)){skipped.push(entries[index].title+' · Duplicate edition, review separately');return;}
        used.add(key);
        matched.push({row,bundle:entries[index].bundle});
      });
      choices.innerHTML=`<p>${matched.length} exact editions to review</p>
        ${matched.map(({row},index)=>`<label class="inline-check"><input type="checkbox" value="${index}" data-reader-selected>
          <span><strong>${escape(row.title)}</strong><br>${row.positionSaved?'Add reading position. ':row.positionKept?'Keep current position. ':row.positionUnresolved?'Source section could not be matched. Reading position won’t change. ':''}${Number(row.shelvesAdded||0)} shelves · ${Number(row.annotationsAdded||0)} notes or bookmarks</span></label>`).join('')}
        ${skipped.length?`<details><summary>${skipped.length} not selected</summary><ul>${skipped.map(reason=>`<li>${escape(reason)}</li>`).join('')}</ul></details>`:''}
        ${matched.length?'<button type="button" class="primary" data-reader-apply disabled>Import selected editions</button>':''}`;
      const apply=choices.querySelector('[data-reader-apply]');
      status.textContent=matched.length?'Select the reviewed editions to import.':'No exact editions could be selected.';
      if(!apply)return;
      const selected=()=>[...choices.querySelectorAll('[data-reader-selected]:checked')].map(input=>matched[Number(input.value)]);
      choices.onchange=()=>{apply.disabled=!selected().length;};
      apply.onclick=async()=>{
        if(!current()||!selected().length)return;
        const items=selected().map(({row,bundle})=>({catalogId:row.catalogId,edition:row.edition,preview:row.preview,bundle}));
        apply.disabled=true;
        try{
          const done=await api('/api/reading/edition-transfer/batch',{method:'POST',body:{items}});
          if(!current())return;
          choices.replaceChildren();status.textContent=`Imported reading data for ${done.items.length} reviewed editions.`;
        }catch(error){if(current()){status.textContent=error.message;apply.disabled=false;}}
      };
    }catch(error){if(current())status.textContent=error.message;}
    finally{if(active()&&form.isConnected)preview.disabled=false;}
  };
}
