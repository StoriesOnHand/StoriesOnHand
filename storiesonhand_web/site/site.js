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
const tours={discover:{image:'app-preview.png',phone:'discover-phone.png',path:'/',label:'Discover',alt:'Discovery interface showing fictional titles and personal recommendations.'},requests:{image:'requests-preview.png',phone:'requests-phone.png',path:'/requests',label:'Requests',alt:'Actual request list showing fictional titles and their availability.'},profiles:{image:'profiles-preview.png',phone:'profiles-phone.png',path:'/settings/profiles',label:'Quality profiles',alt:'Actual administrator profiles screen showing separate movie, TV, anime and reading preferences.'}};
function selectTour(button){const tour=tours[button.dataset.tour];if(!tour)return;for(const other of document.querySelectorAll('[data-tour]')){const active=other===button;other.setAttribute('aria-selected',String(active));other.tabIndex=active?0:-1;}document.querySelector('#tour-image').src='/site-assets/'+tour.image;document.querySelector('#tour-image').alt=tour.alt;document.querySelector('#tour-phone').srcset='/site-assets/'+tour.phone;document.querySelector('#tour-caption').textContent=tour.label+' · Actual app, fictional demo data';document.querySelector('#tour-link').href='https://demo.storiesonhand.com'+tour.path;document.querySelector('#tour-panel').setAttribute('aria-labelledby',button.id);}
for(const button of document.querySelectorAll('[data-tour]')){button.addEventListener('click',()=>selectTour(button));button.addEventListener('keydown',event=>{const buttons=[...document.querySelectorAll('[data-tour]')],index=buttons.indexOf(button);let next;if(event.key==='ArrowRight'||event.key==='ArrowDown')next=(index+1)%buttons.length;else if(event.key==='ArrowLeft'||event.key==='ArrowUp')next=(index-1+buttons.length)%buttons.length;else if(event.key==='Home')next=0;else if(event.key==='End')next=buttons.length-1;else return;event.preventDefault();buttons[next].focus();selectTour(buttons[next]);});}

