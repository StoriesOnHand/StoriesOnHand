'use strict';
window.openPdfReader=async function(identity,edition){
  if(!Number.isSafeInteger(identity)||identity<1||!/^[0-9a-f]{64}$/.test(edition))return;
  const version=beginDialog({push:true}),content=$('#detail-content'),dialog=$('#detail-dialog');
  const current=()=>version===dialogVersion&&dialog.open;
  const notice=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close reader">×</button><p role="status">`;
  content.innerHTML=notice+'Opening PDF…</p></section>';
  let task, rendering;
  const stop=()=>{
    observer.disconnect();
    if(rendering){rendering.cancel();rendering=null;}
    if(task){void task.destroy().catch(()=>{});task=null;}
  };
  const observer=new MutationObserver(()=>{if(!current())stop();});
  observer.observe(dialog,{attributes:true,attributeFilter:['open'],childList:true,subtree:true});
  try{
    const pdfjs=await import('/assets/vendor/pdfjs/pdf.min.mjs');
    if(!current()){stop();return;}
    pdfjs.GlobalWorkerOptions.workerSrc='/assets/vendor/pdfjs/pdf.worker.min.mjs';
    task=pdfjs.getDocument({
      url:`/api/catalog/${identity}/pdf/${edition}`,
      isEvalSupported:false,useWasm:false,disableFontFace:true,enableXfa:false,
      disableAutoFetch:true,disableStream:true,maxImageSize:8000000,canvasMaxAreaInBytes:16000000
    });
    const doc=await task.promise;
    if(!current()){stop();return;}
    if(!Number.isSafeInteger(doc.numPages)||doc.numPages<1||doc.numPages>2500)throw new Error('The PDF exceeds the supported page limit.');
    content.innerHTML=`<section class="book-reader comic-reader pdf-reader"><header class="comic-header">
      <button class="close-dialog" data-close aria-label="Close reader">${icon('close')}</button>
      <h2>PDF reader</h2></header>
      <article class="comic-pages" aria-label="PDF page" tabindex="0"><canvas role="img"></canvas></article>
      <nav aria-label="PDF controls">
       <button class="secondary" type="button" data-pdf-prev>Previous</button>
       <label>Page <input data-pdf-number type="number" min="1" max="${doc.numPages}" step="1" value="1"> of ${doc.numPages}</label>
       <button class="secondary" type="button" data-pdf-next>Next</button>
      </nav><p role="status" data-pdf-status></p></section>`;
    const panel=content.querySelector('.comic-pages'),canvas=panel.querySelector('canvas');
    const input=content.querySelector('[data-pdf-number]'),prev=content.querySelector('[data-pdf-prev]'),next=content.querySelector('[data-pdf-next]');
    const status=content.querySelector('[data-pdf-status]');
    let number=1,request=0;
    async function show(){
      const serial=++request;
      const previous=rendering;
      if(previous){previous.cancel();await previous.promise.catch(()=>{});}
      if(!current()||serial!==request)return;
      prev.disabled=number===1;next.disabled=number===doc.numPages;input.value=number;
      canvas.hidden=true;status.textContent=`Opening page ${number}…`;
      try{
        const page=await doc.getPage(number);
        if(!current()||serial!==request)return;
        const initial=page.getViewport({scale:1});
        if(!Number.isFinite(initial.width)||!Number.isFinite(initial.height)||initial.width<=0||initial.height<=0)throw new Error();
        const scale=Math.min(2,Math.max(120,panel.clientWidth-16)*Math.min(2,devicePixelRatio)/initial.width,
                             1800/initial.width,3600/initial.height,Math.sqrt(4e6/(initial.width*initial.height)));
        const viewport=page.getViewport({scale});
        canvas.width=Math.max(1,Math.floor(viewport.width));canvas.height=Math.max(1,Math.floor(viewport.height));
        const displayed=number;
        rendering=page.render({canvas,canvasContext:canvas.getContext('2d'),viewport,annotationMode:pdfjs.AnnotationMode.DISABLE});
        await rendering.promise;
        if(!current()||serial!==request)return;
        rendering=null;
        panel.scrollTop=0;canvas.setAttribute('aria-label',`Page ${displayed} of ${doc.numPages}`);
        canvas.hidden=false;status.textContent=`Page ${displayed} of ${doc.numPages}.`;
        page.cleanup();
      }catch{
        if(current()&&serial===request){rendering=null;status.textContent='This PDF page couldn’t be rendered.';}
      }
    }
    prev.addEventListener('click',()=>{if(number>1){number--;void show();}});
    next.addEventListener('click',()=>{if(number<doc.numPages){number++;void show();}});
    input.addEventListener('change',()=>{const target=input.valueAsNumber;if(Number.isSafeInteger(target)&&target>=1&&target<=doc.numPages)number=target;void show();});
    await show();
  }catch{
    if(current())content.innerHTML=notice+'This PDF couldn’t be opened. It may be damaged, password-protected, or unsupported.</p></section>';
    stop();
  }
};
