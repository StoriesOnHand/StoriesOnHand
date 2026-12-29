"use strict";
const copyTimers=new WeakMap();
function selectCopyText(target){
  target.closest('details')?.setAttribute('open','');
  const selection=window.getSelection(),range=document.createRange();
  range.selectNodeContents(target);selection.removeAllRanges();selection.addRange(range);
}
function fallbackCopy(text){
  const field=document.createElement('textarea'),active=document.activeElement;
  field.value=text;field.readOnly=true;field.className='clipboard-buffer';field.tabIndex=-1;field.setAttribute('aria-hidden','true');
  document.body.append(field);
  let copied=false;
  try{field.focus({preventScroll:true});field.select();field.setSelectionRange(0,text.length);copied=document.execCommand('copy')===true;}catch{}
  finally{field.remove();active?.focus({preventScroll:true});}
  return copied;
}
function bindCopy(buttonId,targetId,label,name){
  const button=document.getElementById(buttonId),target=document.getElementById(targetId);
  if(!button||!target)return;
  button.addEventListener('click',async()=>{
    clearTimeout(copyTimers.get(button));button.disabled=true;button.textContent='Copying…';
    let copied=false;
    try{if(navigator.clipboard?.writeText){await navigator.clipboard.writeText(target.textContent);copied=true;}}catch{}
    if(!copied)copied=fallbackCopy(target.textContent);
    const feedback=document.getElementById('copy-status');
    if(copied){button.textContent='Copied';if(feedback)feedback.textContent=name+' copied to clipboard.';}
    else{selectCopyText(target);button.textContent='Text selected';if(feedback)feedback.textContent='Your browser blocked copying. The text is selected; use your browser’s Copy command, or download compose.yaml.';}
    button.disabled=false;copyTimers.set(button,setTimeout(()=>button.textContent=label,3500));
  });
}
bindCopy('copy-commands','install-commands','Copy commands','Commands');
bindCopy('copy-compose','compose-file','Copy Compose','Compose');
for(const detail of document.querySelectorAll('.questions details'))detail.addEventListener('toggle',()=>{if(detail.open)for(const other of document.querySelectorAll('.questions details'))if(other!==detail)other.open=false;});
for(const step of document.querySelectorAll('[data-shot]')){
  step.addEventListener('toggle',()=>{
    if (!step.open) return;
    const phone=document.querySelector('#phone');
    phone.src='/site-assets/'+step.dataset.shot+'.jpg';
    phone.alt=step.querySelector('strong').textContent+' on a phone';
  });
}
