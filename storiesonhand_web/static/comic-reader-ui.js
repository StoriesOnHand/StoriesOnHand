'use strict';
window.openComicReader=async function(identity,edition){
  if(!Number.isSafeInteger(identity)||identity<1||!/^[0-9a-f]{64}$/.test(edition))return;
  const version=beginDialog({push:true}),content=$('#detail-content');
  const current=()=>version===dialogVersion&&$('#detail-dialog').open;
  const base=`/api/catalog/${identity}/comic/${edition}`;
  content.innerHTML='<section class="reading-picker"><p role="status">Opening comic…</p></section>';
  try{
    const comic=await api(base);
    if(!current())return;
    if(!Number.isSafeInteger(comic.pages)||comic.pages<1||comic.pages>2500)throw new Error('This comic has no readable pages.');
    content.innerHTML=`<section class="book-reader comic-reader"><header class="comic-header">
      <button class="close-dialog" data-close aria-label="Close reader">${icon('close')}</button>
      <h2>${escape(comic.title)}</h2>
      <label>View <select data-comic-mode><option value="page">One page</option><option value="scroll">Vertical scroll</option></select></label>
      </header><article class="comic-pages" aria-label="Comic pages" tabindex="0"></article>
      <nav aria-label="Comic page controls">
        <button class="secondary" type="button" data-comic-prev>Previous</button>
        <label>Page <input data-comic-number type="number" min="1" max="${comic.pages}" step="1" value="1"> <span>of ${comic.pages}</span></label>
        <button class="secondary" type="button" data-comic-next>Next</button>
        <button class="secondary" type="button" data-comic-more hidden>Load more pages</button>
      </nav><p class="sr-only" role="status" data-comic-status></p></section>`;
    const reader=content.querySelector('.comic-reader');
    const panel=reader.querySelector('.comic-pages');
    const select=reader.querySelector('[data-comic-mode]');
    const input=reader.querySelector('[data-comic-number]');
    const prev=reader.querySelector('[data-comic-prev]'),next=reader.querySelector('[data-comic-next]');
    const more=reader.querySelector('[data-comic-more]');
    const status=reader.querySelector('[data-comic-status]');
    let page=0,end=0;
    function addPage(index,lazy){
      const figure=document.createElement('figure'),img=document.createElement('img');
      img.src=`${base}/page/${index}`;img.alt=`Page ${index+1}`;img.loading=lazy?'lazy':'eager';img.decoding='async';
      img.addEventListener('error',()=>{img.replaceWith(document.createTextNode(`Page ${index+1} couldn’t be loaded.`));});
      figure.append(img);panel.append(figure);
    }
    function append(){
      const stop=Math.min(comic.pages,end+6);
      for(;end<stop;end++)addPage(end,end!==page);
      more.hidden=end>=comic.pages;
      status.textContent=`Pages ${page+1} through ${end} of ${comic.pages}.`;
    }
    function render(){
      input.value=page+1;prev.disabled=page===0;next.disabled=page>=comic.pages-1;
      panel.replaceChildren();panel.scrollTop=0;end=page;
      if(select.value==='scroll'){prev.hidden=next.hidden=true;append();}
      else{prev.hidden=next.hidden=false;more.hidden=true;addPage(page,false);status.textContent=`Page ${page+1} of ${comic.pages}.`;}
    }
    select.addEventListener('change',render);
    input.addEventListener('change',()=>{const next=input.valueAsNumber;if(Number.isSafeInteger(next)&&next>=1&&next<=comic.pages)page=next-1;render();});
    prev.addEventListener('click',()=>{if(page>0){page--;render();}});
    next.addEventListener('click',()=>{if(page<comic.pages-1){page++;render();}});
    more.addEventListener('click',append);
    // In vertical mode, load another small group only as the reader nears the end.
    panel.addEventListener('scroll',()=>{
      if(select.value==='scroll'&&end<comic.pages&&panel.scrollHeight-panel.scrollTop-panel.clientHeight<180)append();
    },{passive:true});
    render();
  }catch(error){
    if(current())content.innerHTML=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close reader">×</button><p role="status">${escape(error.message)}</p></section>`;
  }
};
