'use strict';
(()=>{
 const form=document.querySelector('#first-run-form'),result=document.querySelector('#setup-result'),button=form.querySelector('button');let csrf;
 form.elements.publicUrl.value=location.origin;
 async function call(path,body,token){const response=await fetch(path,{method:body?'POST':'GET',headers:body?{'Content-Type':'application/json','X-CSRF-Token':token}:{},body:body?JSON.stringify(body):undefined,credentials:'same-origin'});const value=await response.json();if(!response.ok)throw Error(value.message||'Setup could not continue.');return value}
 call('/api/setup/session').then(value=>{csrf=value.csrf;button.disabled=false}).catch(()=>result.textContent='Refresh this page to start setup.');
 form.addEventListener('submit',async event=>{
  event.preventDefault();if(!form.reportValidity())return;
  if(form.elements.password.value!==form.elements.confirmation.value){result.textContent='The passwords do not match.';return}
  button.disabled=true;result.textContent='Creating your administrator account…';let claimed=false;const username=form.elements.username.value.trim();form.elements.username.value=username;const password=form.elements.password.value;
  try{
   const response=await call('/api/setup/claim',{code:form.elements.code.value,username,password,publicUrl:location.origin},csrf);claimed=true;
   form.elements.code.value='';
   if(response.restarting){result.textContent='Administrator created. Restarting Stories on Hand…';await new Promise(resolve=>setTimeout(resolve,3000))}
   let lastError='Setup could not continue.';
   for(let attempt=0;attempt<60;attempt++){
    try{
     const state=await call('/api/session');
     await call('/api/login',{username,password},state.csrf);
     form.elements.password.value='';form.elements.confirmation.value='';location.replace('/setup');return;
    }catch(error){lastError=error.message||lastError;await new Promise(resolve=>setTimeout(resolve,500))}
   }
   throw Error(lastError);
  }catch(error){result.textContent=claimed?'Administrator created. Refresh this page to sign in and continue setup.':error.message;button.disabled=claimed;if(claimed){form.elements.password.value='';form.elements.confirmation.value=''}}
 });
})();