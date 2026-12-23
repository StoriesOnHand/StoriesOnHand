/* Status and exact release blocks, separate from catalog title blocks. */
async function mountReleaseManagement(root){
  if(!root||state.demo)return;
  const epoch=state.authEpoch;
  const current=()=>root.isConnected&&epoch===state.authEpoch;
  let view='history',event='all',page=1,generation=0;
  const names={grabbed:'Grabbed',imported:'Imported',failed:'Failed'};
  root.innerHTML=`<div class="panel-heading"><div><h2>Releases</h2><p class="subtle">Review grabs, imports and failed copies. A release block does not hide a title or stop a download already submitted.</p></div></div>
  <div class="panel-body"><div class="subtitle-toolbar"><label>View<select data-release-view><option value="history">Grab &amp; import history</option><option value="blocks">Blocked releases</option></select></label>
  <label data-release-filter>Event<select data-release-event><option value="all">All events</option>${Object.entries(names).map(([value,title])=>`<option value="${value}">${title}</option>`).join('')}</select></label></div>
  <div data-release-management-items aria-live="polite"></div><nav class="pagination" data-release-pages aria-label="Release pages"></nav></div>`;
  const items=root.querySelector('[data-release-management-items]'),paging=root.querySelector('[data-release-pages]');
  async function load(){
    const run=++generation;
    items.textContent='Loading releases…';paging.replaceChildren();
    try{
      const data=await api('/api/admin/releases?'+new URLSearchParams({view,event,page}));
      if(!current()||run!==generation)return;
      page=data.page;
      items.innerHTML=data.items.length?data.items.map(row=>`<article class="blocked-row release-history-row"><span><strong>${escape(row.title)}</strong><small>${escape([names[row.event],row.provider,row.protocol,new Date(row.createdAt*1000).toLocaleString()].filter(Boolean).join(' · '))}</small></span>${view==='blocks'?`<button type="button" class="secondary" data-release-unblock="${escape(row.fingerprint)}">Unblock</button>`:row.blocked?'<span class="status">Blocked</span>':`<button type="button" class="secondary" data-release-block-history="${row.id}">Block this release…</button>`}</article>`).join(''):`<p class="subtle">${view==='blocks'?'No visible release blocks.':'No matching activity in the last 90 days.'}</p>`;
      if(data.pages>1)paging.innerHTML=`<button class="secondary" data-release-page="${page-1}" ${page<=1?'disabled':''}>Previous</button><span>Page ${page} of ${data.pages} · ${data.total} entries</span><button class="secondary" data-release-page="${page+1}" ${page>=data.pages?'disabled':''}>Next</button>`;
    }catch(error){if(current()&&run===generation)items.textContent=error.message;}
  }
  root.querySelector('[data-release-view]').onchange=({target})=>{view=target.value;page=1;root.querySelector('[data-release-filter]').hidden=view==='blocks';load();};
  root.querySelector('[data-release-event]').onchange=({target})=>{event=target.value;page=1;load();};
  root.addEventListener('click',async click=>{
    const history=click.target.closest('[data-release-block-history]');
    if(history){await reviewReleaseBlock(['history',Number(history.dataset.releaseBlockHistory)],load);return;}
    const jump=click.target.closest('[data-release-page]');
    if(jump){page=Number(jump.dataset.releasePage);load();return;}
    const unblock=click.target.closest('[data-release-unblock]');if(!unblock)return;
    unblock.disabled=true;
    try{const result=await api('/api/admin/releases/block/'+unblock.dataset.releaseUnblock,{method:'DELETE',body:{}});if(current()){toast(result.message);load();}}
    catch(error){if(current())toast(error.message);}
    finally{if(current())unblock.disabled=false;}
  });
  await load();
}

async function reviewReleaseBlock(source,refresh){
  const version=beginDialog({push:true}),host=$('#detail-content'),epoch=state.authEpoch;
  host.innerHTML='<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close">×</button><h2>Block this release?</h2><p role="status">Reviewing this release…</p><button class="primary" type="button" data-confirm-release-block hidden>Confirm release block</button></section>';
  const panel=host.firstElementChild,notice=panel.querySelector('[role=status]'),button=panel.querySelector('[data-confirm-release-block]');
  const current=()=>panel.isConnected&&version===dialogVersion&&epoch===state.authEpoch;
  try{
    const result=await api('/api/admin/releases/block',{method:'POST',body:{source}});if(!current())return;
    const review=result.review||{};
    notice.textContent=`${review.title||'This release'}${review.provider?' · '+review.provider:''}. Blocks future grabs of this exact result, not the title. Existing files and downloads are kept.`;
    button.hidden=!review.fingerprint;
    button.onclick=async()=>{
      button.disabled=true;
      try{
        const saved=await api('/api/admin/releases/block',{method:'POST',body:{source,fingerprint:review.fingerprint}});
        if(current()){if(source[0]==='history')$('#detail-dialog').close();toast(saved.message);refresh();}
      }catch(error){if(current()){notice.textContent=error.message;button.disabled=false;}}
    };
  }catch(error){if(current())notice.textContent=error.message;}
}
