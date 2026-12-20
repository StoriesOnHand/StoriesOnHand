'use strict';
window.mountMediaTypes=async function(holder,id){
 if(!holder)return;
 const epoch=state.authEpoch,current=()=>holder.isConnected&&id===state.renderId&&epoch===state.authEpoch&&!!state.user?.admin;
 holder.innerHTML='<p class="panel-body subtle">Loading media types…</p>';
 try{
  const data=await api('/api/media-types');if(!current())return;
  holder.innerHTML=`<div class="panel-heading"><div><h2>Media types</h2><p>Choose what everyone sees in navigation, Discover and search.</p></div></div><form class="panel-body" data-media-types-form><div class="library-access-actions"><button type="button" class="secondary" data-media-preset="watch">Movies & shows only</button><button type="button" class="secondary" data-media-preset="reading">Reading only</button><button type="button" class="text-button" data-media-preset="all">Show everything</button></div><fieldset><legend>Show these media types</legend><div class="category-checks">${Object.entries(labels).filter(([kind])=>kind!=='all').map(([kind,name])=>`<label><input type="checkbox" name="mediaKind" value="${escape(kind)}" ${data.visibleKinds.includes(kind)?'checked':''}>${escape(name)}</label>`).join('')}</div></fieldset><p class="subtle">Admin setting · applies to the whole instance. Empty sections disappear. Existing requests, downloads, reader accounts and files are kept; content access rules still apply.</p><p role="alert" data-media-error hidden></p><button type="submit" class="primary">Save media types</button></form>`;
  const form=holder.querySelector('[data-media-types-form]'),notice=form.querySelector('[data-media-error]');
  holder.addEventListener('click',event=>{
   const preset=event.target.closest('[data-media-preset]');if(!preset||state.demo||!current())return;
   for(const input of form.querySelectorAll('[name=mediaKind]'))input.checked=preset.dataset.mediaPreset==='all'||(preset.dataset.mediaPreset==='watch')===['movie','tv','anime'].includes(input.value);
  });
  form.addEventListener('submit',async event=>{
   event.preventDefault();if(state.demo||!current())return;
   const visibleKinds=[...form.querySelectorAll('[name=mediaKind]:checked')].map(input=>input.value),button=form.querySelector('[type=submit]');
   notice.hidden=true;if(!visibleKinds.length){notice.textContent='Choose at least one media type.';notice.hidden=false;return;}
   button.disabled=true;
   try{const saved=await api('/api/admin/media-types',{method:'PUT',body:{visibleKinds}});if(current()){state.visibleMediaKinds=saved.visibleKinds;cancelSearch();document.dispatchEvent(new Event('storiesonhand:media-types-changed'));renderNavigation();toast(saved.message);render();}}
   catch(error){if(current()){notice.textContent=error.message;notice.hidden=false;}}
   finally{if(current())button.disabled=false;}
  });
  if(state.demo)holder.querySelectorAll('input,button').forEach(input=>input.disabled=true);
 }catch(error){if(current())holder.innerHTML=`<p class="panel-body" role="alert">${escape(error.message)}</p>`;}
};
