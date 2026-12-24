'use strict';

async function notificationInbox(main,id){
  main.innerHTML=intro('Notifications','Updates about your requests and issues.')+'<div id="notification-inbox" aria-live="polite">Loading updates…</div>';
  try{
    const data=await api('/api/notifications?page='+(state.requestPage||1));if(id!==state.renderId)return;
    $('#notification-inbox').innerHTML=`<div class="notification-toolbar"><a href="/settings/notification-settings" data-nav="notification-settings" class="secondary">Delivery settings</a><button class="secondary" id="notifications-read-all" ${data.unread?'':'disabled'}>Mark all read</button></div>`+(data.items.map(item=>`<article class="notification-row ${item.isRead?'':'unread'}"><div><strong>${escape(item.title)}</strong><p>${escape(item.message)}</p><time datetime="${new Date(item.created*1000).toISOString()}">${escape(humanClock.format(new Date(item.created*1000)))}</time></div>${item.isRead?'':`<button class="secondary" data-notification-read="${item.id}">Mark read</button>`}</article>`).join('')||'<div class="empty"><h2>You’re all caught up</h2><p>New requests, library arrivals and issue replies will appear here.</p></div>')+requestPagination(data);
    $('#notifications-read-all').onclick=async()=>{try{await api('/api/notifications/read',{method:'POST',body:{}});render();}catch(e){toast(e.message);}};
    document.querySelectorAll('[data-notification-read]').forEach(button=>button.onclick=async()=>{try{await api('/api/notifications/read',{method:'POST',body:{id:Number(button.dataset.notificationRead)}});render();}catch(e){toast(e.message);}});
    updateNotificationBadge(data.unread);
  }catch(error){if(id===state.renderId)sectionError($('#notification-inbox'),error);}
}

function updateNotificationBadge(count){const badge=$('#notification-count');if(badge){badge.textContent=count?String(Math.min(count,99))+(count>99?'+':''):'';badge.hidden=!count;}}
async function notificationBadge(){if(!state.user||state.demo||document.hidden)return;try{updateNotificationBadge((await api('/api/notifications?page=1')).unread);}catch{}}

async function notificationSettings(main,id){
  const admin=state.view==='notifications-admin',base=admin?'/api/admin/notification-settings':'/api/notification-settings';
  main.innerHTML=settingsPage(admin?'Administrator alerts':'Notifications',admin?'Private destinations for approvals and operational alerts.':'Choose where your own request and issue updates arrive.','<div id="notification-settings">Loading notification settings…</div>');
  try{
    const data=await api(base);if(id!==state.renderId)return;
    const panel=$('#notification-settings');
    panel.innerHTML=`${state.demo?'<p class="settings-note">Fictional demo. Sending and saving are disabled.</p>':''}<section class="automation-settings"><h3>${admin?'Admin destinations':'Your destinations'}</h3><p class="subtle">${admin?'These channels can include private request titles. Only connect destinations intended for administrators.':'Only your own notices are sent. Saved credentials are kept private.'} Changes apply to future events.</p><div class="notification-channels">${data.channels.map(channel=>`<div class="notification-row"><div><strong>${escape(channel.name)}</strong><small>${escape(data.kinds[channel.kind].name)} · ${channel.enabled?'On':'Off'}${channel.kind==='email'&&!channel.verified?' · Verification required':''}</small></div><button class="secondary" data-edit-channel="${channel.id}">Edit</button></div>`).join('')||'<p class="subtle">No delivery channels yet. Your in-app inbox works without one.</p>'}</div><button class="secondary" id="notification-add">Add destination</button><div id="notification-editor"></div></section>${admin?'<section class="automation-settings"><h3>Email server</h3><p class="subtle">Encrypted delivery only. Members verify their address before enabling email.</p><div id="notification-smtp"></div></section><section class="automation-settings"><h3>Self-hosted push servers</h3><p class="subtle">Approve an ntfy or Gotify server for members to choose.</p><div id="notification-servers"></div></section>':''}`;
    panel.querySelectorAll('[data-edit-channel]').forEach(button=>button.onclick=()=>editor(data.channels.find(c=>c.id===button.dataset.editChannel)));
    $('#notification-add').onclick=()=>editor();
    if(!admin)await mountBrowserPush(panel);
    function editor(channel){
      const target=$('#notification-editor');
      target.innerHTML=`<form id="notification-channel-form" class="notification-form"><h4>${channel?'Edit destination':'New destination'}</h4><label>Service<select name="kind" ${channel?'disabled':''}>${Object.entries(data.kinds).map(([kind,def])=>`<option value="${kind}" ${kind===(channel?.kind||'email')?'selected':''}>${escape(def.name)}</option>`).join('')}</select></label><label>Name<input name="name" maxlength="80" required value="${escape(channel?.name||'')}"></label><div id="notification-fields"></div><fieldset class="notification-events"><legend>Send updates for</legend>${data.categories.map(category=>`<label class="inline-check"><input type="checkbox" name="events" value="${category}" ${(channel?.events||data.categories).includes(category)?'checked':''}>${escape(({request:'New requests',approval:'Approval decisions',ready:'Ready in library',problem:'Needs attention',issue:'Issue updates'})[category])}</label>`).join('')}</fieldset><label class="inline-check"><input type="checkbox" name="enabled" ${channel?.enabled?'checked':''}>Enable delivery</label><div class="notification-actions"><button class="primary" type="submit" ${state.demo?'disabled':''}>Save destination</button><button class="secondary" type="button" data-notification-cancel>Cancel</button>${channel?`<button class="secondary" type="button" id="notification-test" ${state.demo?'disabled':''}>Send test</button><button class="secondary danger" type="button" id="notification-delete" ${state.demo?'disabled':''}>Remove</button>`:''}</div><div id="notification-email-verification"></div><p class="subtle" role="status" id="notification-feedback"></p></form>`;
      const form=$('#notification-channel-form');
      function fields(){
        const kind=form.elements.kind.value,definition=data.kinds[kind];
        $('#notification-fields').innerHTML=definition.fields.map(field=>{
          const saved=channel?.fields.find(f=>f.key===field.key),value=saved?.value||'';
          if(field.key==='serverId')return `<label>${escape(field.label)}<select name="field-${field.key}" required><option value="">Choose a server</option>${data.servers.filter(server=>server.kind===kind).map(server=>`<option value="${server.id}" ${server.id===value?'selected':''}>${escape(server.name)}</option>`).join('')}</select></label>`;
          return `<label>${escape(field.label)}${field.optional?' (optional)':''}<input name="field-${field.key}" type="${field.secret?'password':field.key==='address'?'email':'text'}" maxlength="2000" autocomplete="off" value="${escape(value)}" ${!field.optional&&!saved?.configured?'required':''} placeholder="${field.secret&&saved?.configured?'Saved — leave blank to keep':''}"></label>`;
        }).join('');
        if(kind==='email'&&!channel?.verified){form.elements.enabled.checked=false;form.elements.enabled.disabled=true;}
        else form.elements.enabled.disabled=false;
      }
      fields();form.elements.kind.onchange=fields;
      target.querySelector('[data-notification-cancel]').onclick=()=>target.replaceChildren();
      form.onsubmit=async event=>{event.preventDefault();const button=form.querySelector('[type=submit]');button.disabled=true;try{
        const kind=form.elements.kind.value,fields=Object.fromEntries(data.kinds[kind].fields.map(f=>[f.key,form.elements['field-'+f.key].value]));
        const result=await api(base+'/channels',{method:'POST',body:{...(channel?{id:channel.id}:{}),kind,name:form.elements.name.value,enabled:form.elements.enabled.checked,events:[...form.querySelectorAll('[name=events]:checked')].map(e=>e.value),fields}});toast(result.message);await notificationSettings(main,id);
      }catch(e){$('#notification-feedback').textContent=e.message;button.disabled=false;}};
      if(channel){
        $('#notification-test').onclick=()=>action('test');
        $('#notification-delete').onclick=async()=>{try{await api(base+'/channels/'+channel.id,{method:'DELETE',body:{}});await notificationSettings(main,id);}catch(e){$('#notification-feedback').textContent=e.message;}};
        if(channel.kind==='email'&&!channel.verified){
          $('#notification-email-verification').innerHTML='<button class="secondary" type="button" id="notification-email-code">Email a verification code</button><label>Six-digit code<input id="notification-email-proof" inputmode="numeric" maxlength="6" autocomplete="one-time-code"></label><button class="secondary" type="button" id="notification-email-verify">Verify address</button>';
          $('#notification-email-code').onclick=()=>action('email-code');$('#notification-email-verify').onclick=()=>action('email-verify',{code:$('#notification-email-proof').value});
        }
        async function action(name,body={}){try{const r=await api(base+'/channels/'+channel.id+'/'+name,{method:'POST',body});$('#notification-feedback').textContent=r.message;if(name==='email-verify'){toast(r.message);await notificationSettings(main,id);}}catch(e){$('#notification-feedback').textContent=e.message;}}
      }
    }
    if(admin){
      const smtp=data.smtp||{};
      $('#notification-smtp').innerHTML=`<form id="notification-smtp-form" class="notification-form"><label>Host<input name="host" required autocomplete="off" value="${escape(smtp.host||'')}"></label><label>Port<input name="port" type="number" min="1" max="65535" required value="${smtp.port||587}"></label><label>Connection<select name="mode"><option value="starttls">STARTTLS</option><option value="tls" ${smtp.mode==='tls'?'selected':''}>TLS</option></select></label><label>Username<input name="username" autocomplete="off" value="${escape(smtp.username||'')}"></label><label>Password<input name="password" type="password" autocomplete="off" placeholder="${smtp.passwordConfigured?'Saved — leave blank to keep':''}"></label><label>From address<input name="from_address" type="email" required value="${escape(smtp.from_address||'')}"></label><button class="secondary" ${state.demo?'disabled':''}>Save email server</button></form>`;
      $('#notification-smtp-form').onsubmit=async event=>{event.preventDefault();const body=Object.fromEntries(new FormData(event.target));body.port=Number(body.port);try{toast((await api(base+'/smtp',{method:'POST',body})).message);}catch(e){toast(e.message);}};
      $('#notification-servers').innerHTML=data.servers.filter(s=>s.id!=='ntfy-public').map(s=>`<div class="notification-row"><span><strong>${escape(s.name)}</strong><small>${escape(s.kind)} · ${escape(s.url)}</small></span><button class="secondary" data-remove-push-server="${s.id}" ${state.demo?'disabled':''}>Remove</button></div>`).join('')+`<form id="notification-server-form" class="notification-form"><label>Service<select name="kind"><option value="ntfy">ntfy</option><option value="gotify">Gotify</option></select></label><label>Name<input name="name" maxlength="80" required></label><label>HTTPS server address<input name="url" type="url" required placeholder="https://push.example.com"></label><button class="secondary" ${state.demo?'disabled':''}>Add server</button></form>`;
      $('#notification-server-form').onsubmit=async event=>{event.preventDefault();try{toast((await api(base+'/servers',{method:'POST',body:Object.fromEntries(new FormData(event.target))})).message);await notificationSettings(main,id);}catch(e){toast(e.message);}};
      panel.querySelectorAll('[data-remove-push-server]').forEach(button=>button.onclick=async()=>{try{toast((await api(base+'/servers/'+button.dataset.removePushServer,{method:'DELETE',body:{}})).message);await notificationSettings(main,id);}catch(e){toast(e.message);}});
    }
  }catch(error){if(id===state.renderId)sectionError($('#notification-settings'),error);}
}
