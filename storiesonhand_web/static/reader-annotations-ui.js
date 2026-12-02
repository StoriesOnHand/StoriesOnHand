'use strict';
window.mountReaderAnnotations=function(reader,{identity,edition,chapter,position,jump}){
  const details=document.createElement('details');
  details.className='reader-annotations';
  details.innerHTML=`<summary>Bookmarks &amp; notes</summary><section>
    <button type="button" class="secondary" data-reader-bookmark>Bookmark this spot</button>
    <form data-reader-note><label>Private note<textarea required maxlength="1000" name="text"></textarea></label>
      <button class="secondary" type="submit">Save note at this spot</button></form>
    <div data-reader-annotation-list></div><p role="status" data-reader-annotation-status></p>
    <details data-reader-notebooks><summary>Imported notebooks</summary>
      <p class="subtle">Notes from another reader. They do not jump to a specific page.</p>
      <div data-notebook-list></div><p role="status" data-notebook-status></p>
    </details>
  </section>`;
  reader.querySelector('nav').before(details);
  const base=`/api/catalog/${identity}/book/${edition}/annotations`;
  const list=details.querySelector('[data-reader-annotation-list]');
  const status=details.querySelector('[data-reader-annotation-status]');
  const notebooks=details.querySelector('[data-reader-notebooks]');
  const notebookPath=base.replace(/annotations$/,'notebooks');
  const notebookList=notebooks.querySelector('[data-notebook-list]');
  const notebookStatus=notebooks.querySelector('[data-notebook-status]');
  const epoch=state.authEpoch;
  const canRender=()=>details.isConnected&&state.authEpoch===epoch;
  let notebookBusy=false;
  async function loadNotebooks(remove){
    if(notebookBusy)return;
    notebookBusy=true;
    try{
      if(remove)await api(notebookPath+'/'+remove,{method:'DELETE',body:{}});
      const response=await api(notebookPath);
      if(!canRender())return;
      notebookList.replaceChildren();
      for(const [index,item] of response.items.entries()){
        const panel=document.createElement('details');
        const label=document.createElement('summary');label.textContent='Grimmory notebook '+(index+1);
        const text=document.createElement('pre');text.className='reader-notebook-text';text.textContent=item.markdown;
        const button=document.createElement('button');button.type='button';button.className='text-button';button.textContent='Remove notebook';
        button.onclick=()=>{if(window.confirm('Remove this imported notebook from Stories on Hand?'))void loadNotebooks(Number(item.id));};
        panel.append(label,text,button);notebookList.append(panel);
      }
      notebookStatus.textContent=response.items.length?(remove?'Notebook removed.':''):'No imported notebooks for this edition.';
    }catch(error){if(canRender())notebookStatus.textContent=error.message;}
    finally{notebookBusy=false;}
  }
  notebooks.addEventListener('toggle',()=>{if(notebooks.open)void loadNotebooks();});
  let loaded=false,busy=false;
  const render=items=>{
    list.innerHTML=items.length?items.map(item=>{
      const id=Number(item.id),section=Number(item.chapter),offset=Number(item.offset);
      return `<article class="reader-annotation" data-annotation-id="${id}">
        <button type="button" class="text-button" data-annotation-jump="${section}" data-annotation-offset="${offset}">${item.kind==='bookmark'?'Bookmark':'Note'} · Section ${section+1}</button>
        ${item.kind==='note'?`<p>${escape(item.text)}</p><button type="button" class="text-button" data-annotation-edit>Edit</button>
        <form data-annotation-save hidden><label>Private note<textarea required maxlength="1000" name="text">${escape(item.text)}</textarea></label><button class="secondary" type="submit">Save changes</button></form>`:''}
        <button type="button" class="text-button" data-annotation-delete>Remove</button>
      </article>`;
    }).join(''):'<p>No bookmarks or notes for this edition.</p>';
  };
  async function operation(url,options,message,form){
    if(busy)return;
    busy=true;
    try{
      const result=await api(url,options);
      if(!canRender())return;
      loaded=true;render(result.items);if(form?.matches('[data-reader-note]'))form.reset();
      status.textContent=message;
    }catch(error){if(canRender())status.textContent=error.message;}
    finally{busy=false;}
  }
  details.addEventListener('toggle',()=>{if(details.open&&!loaded)void operation(base,undefined,'');});
  details.addEventListener('submit',event=>{
    const form=event.target;
    if(!form.matches('[data-reader-note],[data-annotation-save]'))return;
    event.preventDefault();
    const text=new FormData(form).get('text');
    if(form.matches('[data-reader-note]')){
      void operation(base,{method:'POST',body:{kind:'note',chapter,offset:position(),text}},'Private note saved.',form);
    }else{
      const id=Number(form.closest('[data-annotation-id]').dataset.annotationId);
      void operation(base+'/'+id,{method:'PATCH',body:{text}},'Private note updated.');
    }
  });
  details.addEventListener('click',event=>{
    if(event.target.closest('[data-reader-bookmark]')){
      void operation(base,{method:'POST',body:{kind:'bookmark',chapter,offset:position()}},'Bookmark saved.');return;
    }
    const go=event.target.closest('[data-annotation-jump]');
    if(go){jump(Number(go.dataset.annotationJump),Number(go.dataset.annotationOffset));return;}
    const edit=event.target.closest('[data-annotation-edit]');
    if(edit){const form=edit.parentElement.querySelector('[data-annotation-save]');form.hidden=!form.hidden;if(!form.hidden)form.querySelector('textarea').focus();return;}
    const remove=event.target.closest('[data-annotation-delete]');
    if(remove){const id=Number(remove.closest('[data-annotation-id]').dataset.annotationId);void operation(base+'/'+id,{method:'DELETE',body:{}},'Annotation removed.');}
  });
};
