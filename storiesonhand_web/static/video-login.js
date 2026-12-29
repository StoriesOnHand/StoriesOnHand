'use strict';
const form=document.querySelector('form'), submit=document.querySelector('#submit'), errorBox=document.querySelector('#error');
let csrf, method='local';
async function api(path, body) {
  const r=await fetch('/api/'+path,{cache:'no-store',credentials:'same-origin',...(body?{method:'POST',headers:{'Content-Type':'application/json','X-CSRF-Token':csrf},body:JSON.stringify(body)}:{})});
  const value=await r.json();
  if(!r.ok) throw Error(value.message || 'Sign-in failed. Please try again.');
  return value;
}
function select(id){
  method=id;
  for(const button of document.querySelectorAll('#providers button'))button.setAttribute('aria-pressed',String(button.value===id));
  errorBox.textContent='';
  submit.textContent=id==='local'?'Sign in':'Sign in with '+(id==='emby'?'Emby':'Jellyfin');
}
async function start(){
  const s=await api('session');
  if(s.user)return location.replace('/discover');
  csrf=s.csrf;
  const methods={local:'Local',emby:'Emby',jellyfin:'Jellyfin',plex:'Plex'};
  if(s.providers?.length)for(const id of ['local',...s.providers]){
    if(!Object.hasOwn(methods,id))continue;
    const b=document.createElement('button');
    const icon=document.createElement('img');
    icon.src=id==='local'?'/assets/stories-icon.png':'/assets/providers/'+id+'.svg';
    icon.width=24;icon.height=24;icon.alt='';
    b.append(icon,document.createTextNode(methods[id]));b.value=id;
    b.type='button';
    b.onclick=async()=>{
      if(id!=='plex')return select(id);
      try{const v=await api('auth/plex/start',{});location.assign(v.authorizationUrl);}
      catch(e){errorBox.textContent=e.message;}
    };
    document.querySelector('#providers').append(b);
  }
  select('local');
  if(new URL(location.href).searchParams.get('auth')==='plex'){
    errorBox.textContent='Waiting for Plex…';
    for(let i=0;i<80;i++){
      const v=await api('auth/plex/complete',{});
      if(v.ok)return location.replace('/discover');
      await new Promise(resolve=>setTimeout(resolve,2500));
    }
    errorBox.textContent='Plex sign-in expired. Please try again.';
  }
}
form.onsubmit=async e=>{
  e.preventDefault();submit.disabled=true;errorBox.textContent='';
  try{await api(method==='local'?'login':'auth/media/'+method,Object.fromEntries(new FormData(form)));location.replace('/discover');}
  catch(e){errorBox.textContent=e.message;submit.disabled=false;}
};
start().catch(e=>{errorBox.textContent=e.message;}).finally(()=>{submit.disabled=!csrf;});
document.querySelector('#join').onsubmit=async e=>{
 e.preventDefault();
 try{await api('auth/local-invitation',Object.fromEntries(new FormData(e.target)));location.replace('/discover')}
 catch(err){errorBox.textContent=err.message}
};
