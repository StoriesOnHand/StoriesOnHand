/* The file is parsed locally. Only the four position fields go to Stories on Hand. */
function mountReadingTransfer(host,identity,books){
  host.insertAdjacentHTML('beforeend',`<details><summary>Transfer EPUB progress</summary>
    <p class="subtle">Move a saved position between Stories on Hand installs with the same EPUB. Progress already saved here is kept.</p>
    <form data-reading-transfer="${Number(identity)}"><label>EPUB edition<select name="edition">${books.map(book=>`<option value="${escape(book.edition)}">${escape(book.label)}</option>`).join('')}</select></label>
    <label>Position file<input name="file" type="file" accept="application/json,.json"></label>
    <div class="dialog-actions"><button class="secondary" type="submit">Preview import</button><button class="secondary" type="button" data-export-reading-position>Download saved position</button></div>
    <p role="status" data-transfer-status></p><div data-transfer-preview></div></form></details>`);
}

function readingTransferPath(form){
  return '/api/catalog/'+Number(form.dataset.readingTransfer)+'/book/'+encodeURIComponent(form.elements.edition.value)+'/position-transfer';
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
  if(!file||file.size>4096){status.textContent='Choose a Stories on Hand position JSON file under 4 KB.';return;}
  status.textContent='Checking EPUB and saved position…';
  try{
    let position;
    try{position=JSON.parse(await file.text());}catch{throw new Error('This is not a valid position JSON file.');}
    if(!current())return;
    if(!position||Object.keys(position).sort().join(',')!=='chapter,format,offset,sha256')throw new Error('Choose a Stories on Hand EPUB position file.');
    const result=await api(path,{method:'POST',body:{position}});
    if(!current())return;
    status.textContent='Review the saved place before importing.';
    preview.innerHTML=`<p><strong>${escape(result.title)}</strong> · Section ${result.chapter+1} · ${Math.round(result.offset/100)}% through this section</p>
      <button type="button" class="primary" data-confirm-reading-transfer>Import this position</button>`;
    preview.querySelector('button').onclick=async event=>{
      const button=event.currentTarget;button.disabled=true;
      try{
        const saved=await api(path,{method:'POST',body:{preview:result.preview}});
        if(!current())return;
        status.textContent=saved.message;preview.replaceChildren();
        const picker=form.closest('.reading-picker');
        for(const entry of picker.querySelectorAll('[data-book-edition]')){
          if(entry.dataset.bookEdition!==form.elements.edition.value)continue;
          entry.dataset.bookChapter=String(result.chapter);entry.dataset.bookOffset=String(result.offset);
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
  button.disabled=true;status.textContent='Preparing the saved position…';
  try{
    const saved=await api(path);if(!current())return;
    const url=URL.createObjectURL(new Blob([JSON.stringify(saved,null,2)],{type:'application/json'}));
    const download=document.createElement('a');download.href=url;download.download='stories-on-hand-epub-position.json';download.click();
    setTimeout(()=>URL.revokeObjectURL(url),1000);
    status.textContent='Saved position ready to download. No notes or book contents are included.';
  }catch(error){if(current())status.textContent=error.message;}
  finally{if(form.isConnected&&state.authEpoch===epoch)button.disabled=false;}
});
