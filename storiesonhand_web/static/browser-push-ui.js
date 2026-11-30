'use strict';

async function mountBrowserPush(container){
  if(state.demo){container.insertAdjacentHTML('beforeend','<section class="setup-panel"><div class="panel-body"><h2>Browser notifications</h2><p class="subtle">Your own installation can send generic private updates to subscribed browsers. This fictional demo cannot request notification permission or send messages.</p><button class="secondary" disabled>Enable browser notifications</button></div></section>');return;}
  const panel=document.createElement('section');panel.className='setup-panel';
  panel.innerHTML='<div class="panel-body"><h2>This browser</h2><p class="subtle">Receive a generic private update when one of your requests or issues changes. Titles and account details stay in your signed-in inbox.</p><button class="secondary" id="enable-browser-push">Enable browser notifications</button><div id="browser-push-devices"></div><p id="browser-push-status" role="status"></p></div>';
  container.append(panel);
  const supported=isSecureContext&&'serviceWorker' in navigator&&'PushManager' in window&&'Notification' in window;
  const button=panel.querySelector('#enable-browser-push');button.disabled=!supported;
  if(!supported)panel.querySelector('#browser-push-status').textContent='Use a browser with Push support over HTTPS (or localhost).';
  async function refresh(){
    const data=await api('/api/webpush');if(!panel.isConnected)return data;
    panel.querySelector('#browser-push-devices').innerHTML=data.subscriptions.map(row=>`<div class="notification-row"><span>${escape(row.name)} · ${row.enabled?'Enabled':'Expired'}</span><button class="secondary" data-test-browser="${row.id}">Send test</button><button class="secondary" data-remove-browser="${row.id}">Remove</button></div>`).join('');
    panel.querySelectorAll('[data-remove-browser]').forEach(remove=>remove.onclick=async()=>{try{await api('/api/webpush/'+remove.dataset.removeBrowser,{method:'DELETE',body:{}});await refresh();}catch(error){toast(error.message);}});
    panel.querySelectorAll('[data-test-browser]').forEach(test=>test.onclick=async()=>{try{toast((await api('/api/webpush/test',{method:'POST',body:{id:test.dataset.testBrowser}})).message);}catch(error){toast(error.message);}});
    return data;
  }
  await refresh();
  button.onclick=async()=>{
    button.disabled=true;
    try{
      const permission=await Notification.requestPermission();if(permission!=='granted')throw new Error('Allow notifications in your browser settings before enabling delivery.');
      const data=await refresh(),registration=await navigator.serviceWorker.register('/service-worker.js',{scope:'/'});
      await navigator.serviceWorker.ready;
      const raw=data.publicKey.replace(/-/g,'+').replace(/_/g,'/'),key=Uint8Array.from(atob(raw+'='.repeat((4-raw.length%4)%4)),c=>c.charCodeAt(0));
      const subscription=await registration.pushManager.getSubscription()||await registration.pushManager.subscribe({userVisibleOnly:true,applicationServerKey:key});
      toast((await api('/api/webpush',{method:'POST',body:{subscription:subscription.toJSON(),name:'This browser'}})).message);await refresh();
    }catch(error){panel.querySelector('#browser-push-status').textContent=error.message;}finally{button.disabled=false;}
  };
}

async function disableThisBrowserPush(){
  if(!('serviceWorker' in navigator))return;
  const registration=await navigator.serviceWorker.getRegistration('/');
  const subscription=await registration?.pushManager?.getSubscription();
  if(subscription){
    await subscription.unsubscribe();
    // A shared browser may retain an expired session's older account binding.
    // Local unsubscribe always succeeds independently of that server identity.
    try{await api('/api/webpush/remove',{method:'POST',body:{endpoint:subscription.endpoint},signal:AbortSignal.timeout(3000)});}catch{}
  }
}
