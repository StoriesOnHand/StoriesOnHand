'use strict';

function canManage(capability){return !!(state.user?.admin||state.user?.capabilities?.[capability]);}

function applyInstanceBranding(value){
  if(!value)return;document.title=value.name||'Stories on Hand';
  const name=document.querySelector('.stories-login-name');if(name)name.textContent=value.name;
  const welcome=document.querySelector('#login-card-welcome')||document.querySelector('#login-form>p');if(welcome)welcome.textContent=value.welcome;
}

function mountLocalInvitations(container){
  if(!container||state.demo)return;
  const panel=document.createElement('details');
  panel.className='setup-panel member-permissions';
  panel.innerHTML=`<summary><strong>Local member sign-in</strong></summary><div class="panel-body"><form>
    <label>Action<select name="mode"><option value="invite">Invite a member</option><option value="reset">Create a password reset code</option></select></label>
    <label>Username<input name="username" autocomplete="off" maxlength="64" minlength="3" required pattern="[A-Za-z0-9][A-Za-z0-9_.\\-]{2,63}"></label>
    <datalist id="local-reset-usernames"></datalist>
    <label data-display-name>Display name<input name="displayName" autocomplete="off" maxlength="80" required></label>
    <button class="secondary">Create one-time code</button>
    <p role="status"></p></form><div data-local-invitation-output></div><div data-invitation-list></div></div>`;
  container.prepend(panel);
  const form=panel.querySelector('form'),status=form.querySelector('[role=status]'),output=panel.querySelector('[data-local-invitation-output]');
  const pending=panel.querySelector('[data-invitation-list]');
  let refreshVersion=0;
  async function refreshPending(){
    const current=++refreshVersion;
    try{
      const data=await api('/api/admin/local-invitations');
      if(!panel.isConnected||!panel.open||current!==refreshVersion)return;
      const names=form.querySelector('datalist');names.replaceChildren();
      for(const member of data.resetAccounts||[]){
        const option=document.createElement('option');option.value=member.username;option.label=member.displayName;names.append(option);
      }
      pending.replaceChildren();
      if(!data.items.length)return;
      const heading=document.createElement('h3');heading.textContent='Pending codes';pending.append(heading);
      for(const item of data.items){
        const row=document.createElement('div');row.className='provider-row';
        row.innerHTML='<div><strong></strong><p class="subtle"></p></div><button type="button" class="secondary">Revoke code</button>';
        row.querySelector('strong').textContent=item.displayName+' · '+item.username;
        row.querySelector('p').textContent=(item.reset?'Password reset':'Invitation')+' · expires '+new Date(item.expiresAt*1000).toLocaleString();
        const button=row.querySelector('button');
        button.onclick=async()=>{
          button.disabled=true;
          try{
            const result=await api('/api/admin/local-invitations/revoke',{method:'POST',body:{username:item.username,expiresAt:item.expiresAt}});
            if(output.dataset.username===item.username)output.replaceChildren();
            status.textContent=result.message;
          }catch(error){status.textContent=error.message;}
          finally{button.disabled=false;await refreshPending();}
        };
        pending.append(row);
      }
    }catch(error){if(panel.isConnected&&panel.open&&current===refreshVersion)status.textContent=error.message;}
  }
  form.elements.mode.onchange=()=>{
    const reset=form.elements.mode.value==='reset';
    if(reset)form.elements.username.setAttribute('list','local-reset-usernames');
    else form.elements.username.removeAttribute('list');
    form.elements.displayName.required=!reset;
    form.querySelector('[data-display-name]').hidden=reset;
    output.replaceChildren();status.textContent='';
  };
  panel.addEventListener('toggle',()=>{
    if(panel.open){refreshPending();return;}
    ++refreshVersion;pending.replaceChildren();output.replaceChildren();status.textContent='';
  });
  form.onsubmit=async event=>{
    event.preventDefault();const button=form.querySelector('button');button.disabled=true;output.replaceChildren();
    try{
      const reset=form.elements.mode.value==='reset';
      const result=await api('/api/admin/local-invitations',{method:'POST',body:{
        username:form.elements.username.value.trim(),displayName:form.elements.displayName.value.trim(),reset
      }});
      if(!panel.isConnected||!panel.open)return;
      status.textContent='One-time code expires in 24 hours.';
      output.innerHTML='<label>Code<input readonly autocomplete="off"></label><p class="subtle">Share the code privately. The member opens Accept an invitation on the sign-in page and chooses their password.</p>';
      output.dataset.username=result.username;
      output.querySelector('input').value=result.code;
      output.querySelector('input').select();
      await refreshPending();
    }catch(error){if(panel.isConnected)status.textContent=error.message;}
    finally{button.disabled=false;}
  };
}

async function mountDelegatedAccess(container){
  const data=await api('/api/admin/privileges');if(!container.isConnected)return;
  const section=document.createElement('section');section.className='setup-panel';
  const users=data.users.filter(user=>!user.admin);
  section.classList.add('member-permissions');
  section.innerHTML=`<details><summary><span><strong>Member permissions</strong><small>Let members help with requests and issues</small></span><span aria-hidden="true">⌄</span></summary><div class="panel-body">${users.length?`<label class="permission-member">Member<select aria-label="Member permissions for"><option value="">Choose a member</option>${users.map(user=>`<option value="${Number(user.id)}">${escape(user.name)}</option>`).join('')}</select></label><div class="permission-editor"></div><p class="settings-note">Server settings and requester names stay administrator-only. Content restrictions still apply.</p>`:'<p class="subtle">Connect a member account to assign permissions.</p>'}</div></details>`;
  container.append(section);
  const select=section.querySelector('select');
  if(!select)return;
  select.onchange=()=>{
    const user=users.find(row=>String(row.id)===select.value),editor=section.querySelector('.permission-editor');
    if(!user){editor.replaceChildren();return;}
    editor.innerHTML=`<form data-delegated-user="${Number(user.id)}"><div class="permission-groups">${[['requests','Requests'],['issues','Reported issues']].map(([prefix,title])=>`<fieldset><legend>${title}</legend>${Object.entries(data.capabilities).filter(([key])=>key.startsWith(prefix+'.')).map(([key,label])=>`<label class="permission-choice"><span>${escape(label)}</span><input type="checkbox" role="switch" name="${escape(key)}" ${user.capabilities[key]?'checked':''} ${state.demo?'disabled':''}></label>`).join('')}</fieldset>`).join('')}</div><button type="submit" class="secondary" ${state.demo?'disabled':''}>Save permissions</button></form>`;
    const form=editor.querySelector('form');
    form.onsubmit=async event=>{
      event.preventDefault();if(state.demo)return;
      const body=Object.fromEntries(Object.keys(data.capabilities).map(key=>[key,form.elements.namedItem(key).checked])),button=form.querySelector('button');button.disabled=true;
      try{const result=await api('/api/admin/users/'+Number(user.id)+'/privileges',{method:'POST',body});user.capabilities=result.capabilities||body;if(form.isConnected)for(const key of Object.keys(data.capabilities))form.elements.namedItem(key).checked=!!user.capabilities[key];toast('Permissions saved.');}
      catch(error){toast(error.message);}finally{if(form.isConnected)button.disabled=false;}
    };
  };
  if(users.length>1&&!state.demo){
    const bulk=document.createElement('details');
    bulk.className='bulk-permissions';
    bulk.innerHTML=`<summary>Edit multiple members</summary><form><fieldset><legend>Members</legend><div class="bulk-member-list">${users.map(user=>`<label class="check-row"><input type="checkbox" name="member" value="${Number(user.id)}">${escape(user.name)}</label>`).join('')}</div></fieldset>
      <fieldset class="permission-groups"><legend>Permission changes</legend>${Object.entries(data.capabilities).map(([key,label])=>`<label>${escape(label)}<select name="${escape(key)}"><option value="">Leave as is</option><option value="grant">Grant</option><option value="revoke">Revoke</option></select></label>`).join('')}</fieldset>
      <p class="subtle">Revoking view access also revokes related actions unless you explicitly grant one.</p>
      <button class="secondary" type="submit" disabled>Apply changes</button><p role="status"></p></form>`;
    section.querySelector('.panel-body').append(bulk);
    const form=bulk.querySelector('form'),button=form.querySelector('button'),status=form.querySelector('[role=status]');
    const selection=()=>[...form.querySelectorAll('[name=member]:checked')].map(input=>Number(input.value));
    const changes=()=>Object.fromEntries(Object.keys(data.capabilities).flatMap(key=>{
      const value=form.elements.namedItem(key).value;
      return value?[[key,value==='grant']]:[];
    }));
    let busy=false;
    const update=()=>{
      const count=selection().length;
      button.disabled=busy||!count||count>50||!Object.keys(changes()).length;
      button.textContent=count?`Apply changes to ${count} member${count===1?'':'s'}`:'Apply changes';
      status.textContent=count>50?'Select up to 50 members per change.':'';
    };
    form.onchange=update;
    form.onsubmit=async event=>{
      event.preventDefault();if(button.disabled)return;
      const body={userIds:selection(),changes:changes()};busy=true;update();
      let message='';
      try{
        const response=await api('/api/admin/privileges/bulk',{method:'POST',body});
        if(!form.isConnected)return;
        for(const item of response.members){
          const member=users.find(row=>row.id===item.id);
          if(member)member.capabilities=item.capabilities;
        }
        select.onchange();form.reset();message=response.message;
      }catch(error){message=error.message;}
      finally{if(form.isConnected){busy=false;update();status.textContent=message;}}
    };
  }
}

async function instanceSettings(main,id){
  main.innerHTML=settingsPage('Instance & diagnostics','Recent problems, settings and help with troubleshooting.','<section class="setup-panel" id="admin-problems"></section><section id="media-types-settings" class="setup-panel"></section><div id="instance-settings">Loading instance settings…</div>');
  mountProblems($('#admin-problems'),id);
  mountMediaTypes($('#media-types-settings'),id);
  try{
    const data=await api('/api/admin/instance');if(id!==state.renderId)return;const value=data.settings;
    $('#instance-settings').innerHTML=`<section class="setup-panel"><div class="panel-heading"><h2>Instance preferences</h2></div><form id="instance-form" class="panel-body notification-form"><label>Instance name<input name="name" maxlength="60" required value="${escape(value.name)}"></label><label>Welcome message<input name="welcome" maxlength="240" required value="${escape(value.welcome)}"></label><label>Catalog language<input name="metadataLanguage" pattern="[a-z]{2}(-[A-Z]{2})?" required value="${escape(value.metadataLanguage)}"></label><label>Catalog region<input name="metadataRegion" pattern="[A-Z]{2}" required value="${escape(value.metadataRegion)}"></label><label>Theme<select name="theme">${['system','light','dark'].map(choice=>`<option value="${choice}" ${(value.theme||'system')===choice?'selected':''}>${choice}</option>`).join('')}</select></label><label>Library page size<input type="number" name="pageSize" min="10" max="100" value="${value.pageSize||25}" required></label><label><input type="checkbox" name="advancedMode" ${value.advancedMode?'checked':''}> Show advanced settings</label>${[['cacheSeconds','Catalog cache (seconds)',60,86400],['connectTimeout','Outbound connection timeout (seconds)',1,5],['readTimeout','Outbound response timeout (seconds)',3,20],['proxyHops','Trusted reverse proxy hops',0,2]].map(([key,label,min,max])=>`<label>${label}<input type="number" name="${key}" min="${min}" max="${max}" value="${value[key]}" required></label>`).join('')}<label data-advanced ${value.advancedMode?'':'hidden'}>Trusted proxy IP networks (one per line)<textarea name="trustedProxyCidrs" rows="3" placeholder="127.0.0.1/32">${escape(value.trustedProxyCidrs.join('\n'))}</textarea></label><p class="subtle">Forwarded addresses and HTTPS headers are used only when the immediate peer belongs to one of these networks. Host forwarding stays disabled. Keep the actual application URL in its private installation configuration.</p><fieldset><legend>Single sign-on (OpenID Connect)</legend><label class="check-row"><input type="checkbox" name="oidcEnabled" ${value.oidc?.enabled?'checked':''}> Allow signing in with an identity provider</label><label>Discovery URL<input name="oidcDiscoveryUrl" type="url" value="${escape(value.oidc?.discoveryUrl||'')}" placeholder="https://id.example.com/.well-known/openid-configuration"></label><label>Client ID<input name="oidcClientId" autocomplete="off" value="${escape(value.oidc?.clientId||'')}"></label><label>Client secret<input name="oidcClientSecret" type="password" autocomplete="off" placeholder="${value.oidc?.clientSecretConfigured?'Saved — leave blank to keep':''}"></label><label>Scopes<input name="oidcScopes" value="${escape(value.oidc?.scopes||'openid profile email')}"></label><label class="check-row"><input type="checkbox" name="oidcAutoCreate" ${value.oidc?.autoCreate?'checked':''}> Create a member account for unknown identities</label><label>Allowed email addresses (one per line)<textarea name="oidcAllowedEmails" rows="2">${escape((value.oidc?.allowedEmails||[]).join('\n'))}</textarea></label><label>Allowed email domains (one per line)<textarea name="oidcAllowedDomains" rows="2" placeholder="example.com">${escape((value.oidc?.allowedDomains||[]).join('\n'))}</textarea></label><p class="subtle">Existing accounts are linked by username or email; new accounts are always ordinary members. Identity providers never grant administrator roles.</p></fieldset><fieldset><legend>Reverse-proxy sign-in delegation</legend><label class="check-row"><input type="checkbox" name="proxyAuthEnabled" ${value.proxyAuth?.enabled?'checked':''}> Trust an identity header from listed proxy networks</label><label>Identity header<input name="proxyAuthHeader" value="${escape(value.proxyAuth?.header||'Remote-User')}" placeholder="Remote-User"></label><label class="check-row"><input type="checkbox" name="proxyAuthAutoCreate" ${value.proxyAuth?.autoCreate?'checked':''}> Create a member account for unknown header identities</label><label>Trusted proxy networks (one per line)<textarea name="proxyAuthTrustedProxies" rows="2" placeholder="127.0.0.1/32">${escape((value.proxyAuth?.trustedProxies||[]).join('\n'))}</textarea></label><p class="subtle">Headers are ignored unless this option is enabled and the immediate peer matches the allowlist. Unknown identities stay signed out unless member creation is enabled.</p></fieldset><fieldset><legend>Outbound HTTP proxy (optional)</legend><label>Proxy server URL<input name="proxyUrl" type="url" value="${escape(value.outboundProxy.url)}" placeholder="http://proxy.example.invalid:8080"></label><label>Proxy username<input name="proxyUsername" autocomplete="off" value="${escape(value.outboundProxy.username)}"></label><label>Proxy password<input name="proxyPassword" type="password" autocomplete="off" placeholder="${value.outboundProxy.passwordConfigured?'Saved — leave blank to keep':''}"></label><p class="subtle">Applies to outbound HTTP requests: catalog lookups, indexers, download clients, subtitles, sign-in providers and connection tests. Credentials are encrypted and never returned. Clear all proxy fields to disable it.</p></fieldset><button class="primary" ${state.demo?'disabled':''}>Save instance preferences</button></form></section><section class="setup-panel"><div class="panel-body"><h2>Version</h2><p>${escape(data.release.version)} · ${escape(data.release.revision)}</p><a href="/api/source">Source for this build</a> · <a href="/license">License</a><h2>Private diagnostics</h2><p class="subtle">Inspect aggregate counts and package versions. No service addresses, paths, titles, account details, raw errors or logs are included.</p><button id="load-diagnostics" class="secondary">Inspect diagnostics</button><div id="instance-diagnostics" aria-live="polite"></div><h2>Log viewer</h2><label>Level<select id="log-level"><option value="all">all</option><option value="error">error</option><option value="warn">warn</option><option value="info">info</option><option value="debug">debug</option></select></label><label>Search pattern<input id="log-regex" maxlength="120" placeholder="timeout"></label><button id="load-logs" class="secondary">Load logs</button><div id="instance-logs" aria-live="polite"></div></div></section>`;
    $('#instance-form').onsubmit=async event=>{
      event.preventDefault();const body=Object.fromEntries(new FormData(event.target));
      for(const key of ['cacheSeconds','connectTimeout','readTimeout','proxyHops','pageSize'])body[key]=Number(body[key]);
      body.advancedMode=Boolean(event.target.elements.advancedMode.checked);
      body.trustedProxyCidrs=body.trustedProxyCidrs.split(/\r?\n/).map(v=>v.trim()).filter(Boolean);
      body.outboundProxy={url:body.proxyUrl,username:body.proxyUsername,password:body.proxyPassword};delete body.proxyUrl;delete body.proxyUsername;delete body.proxyPassword;
      const form=event.target;
      body.oidc={enabled:!!form.elements.oidcEnabled.checked,discoveryUrl:body.oidcDiscoveryUrl.trim(),clientId:body.oidcClientId.trim(),clientSecret:body.oidcClientSecret,scopes:body.oidcScopes.trim(),autoCreate:!!form.elements.oidcAutoCreate.checked,allowedEmails:body.oidcAllowedEmails.split(/\r?\n/).map(v=>v.trim()).filter(Boolean),allowedDomains:body.oidcAllowedDomains.split(/\r?\n/).map(v=>v.trim()).filter(Boolean)};
      body.proxyAuth={enabled:!!form.elements.proxyAuthEnabled.checked,header:body.proxyAuthHeader.trim(),autoCreate:!!form.elements.proxyAuthAutoCreate.checked,trustedProxies:body.proxyAuthTrustedProxies.split(/\r?\n/).map(v=>v.trim()).filter(Boolean)};
      for(const key of ['oidcEnabled','oidcDiscoveryUrl','oidcClientId','oidcClientSecret','oidcScopes','oidcAutoCreate','oidcAllowedEmails','oidcAllowedDomains','proxyAuthEnabled','proxyAuthHeader','proxyAuthAutoCreate','proxyAuthTrustedProxies'])delete body[key];
      try{const result=await api('/api/admin/instance',{method:'POST',body});toast(result.message);document.title=result.settings.name;}catch(error){toast(error.message);}
    };
    $('#load-diagnostics').onclick=async()=>{try{const report=await api('/api/admin/diagnostics');$('#instance-diagnostics').innerHTML='<h3>Aggregate counts</h3><dl>'+Object.entries(report.counts||{}).map(([key,value])=>'<div><dt>'+escape(key)+'</dt><dd>'+Number(value)+'</dd></div>').join('')+'</dl><h3>Build and packages</h3><p>'+escape(report.runtime?.python||'Fictional runtime')+'</p><dl>'+Object.entries(report.packages||{}).map(([key,value])=>'<div><dt>'+escape(key)+'</dt><dd>'+escape(value)+'</dd></div>').join('')+'</dl><p class="subtle">'+escape(report.scope||'Fictional demonstration only.')+'</p>';}catch(error){toast(error.message);}};
    const advancedToggle=$('#instance-form').elements.namedItem('advancedMode');
    if(advancedToggle)advancedToggle.onchange=()=>{for(const field of document.querySelectorAll('#instance-form [data-advanced]'))field.hidden=!advancedToggle.checked;};
    $('#load-logs').onclick=async()=>{try{const level=$('#log-level').value;const regex=$('#log-regex').value.trim();const report=await api('/api/admin/logs?level='+encodeURIComponent(level)+(regex?'&regex='+encodeURIComponent(regex):''));$('#instance-logs').innerHTML=(report.items||[]).map(item=>'<p><strong>'+escape(item.level)+'</strong> '+escape(item.component)+' — '+escape(item.message)+'</p>').join('')||'<p class="subtle">No matching log entries.</p>';}catch(error){toast(error.message);}};
  }catch(error){if(id===state.renderId)sectionError($('#instance-settings'),error);}
}

async function showRequestOptions(catalogId,requestId=null){
  beginDialog({push:true});const version=dialogVersion;
  $('#detail-content').innerHTML='<section class="release-picker"><p>Loading approved profiles and folders…</p></section>';
  try{
    const data=await api(requestId?'/api/requests/'+requestId+'/options':'/api/request-options?catalogId='+catalogId);
    const seasons=!requestId&&['tv','anime'].includes(data.kind)?await api('/api/catalog/'+catalogId+'/seasons'):null;
    if(version!==dialogVersion)return;const value=data.options||{variant:'standard',profileId:null,folderId:null};
    const monitorPolicies=data.monitorPolicies||[],monitorNew=data.monitorNew||[],allTags=data.tags||[],metadataProfiles=data.metadataProfiles||[];
    const selectedTags=Array.isArray(value.tags)?value.tags:[];
    $('#detail-content').innerHTML=`<section class="release-picker"><button class="close-dialog" data-close aria-label="Close request options">${icon('close')}</button><h2>${requestId?'Request options':'Confirm request'}</h2><p class="subtle">${requestId?'Each variant has its own request, profile and destination. Existing copies are kept. Options lock after a download starts.':'Defaults are filled in from your profiles and folders. Adjust anything you like, then confirm.'}</p><form id="request-options-form" class="notification-form"><label>Variant<select name="variant" ${requestId?'disabled':''}>${(data.variants||[]).map(row=>`<option value="${row.id}" ${row.id===value.variant?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>${data.canConfigure?`<label>Root folder<select name="folderId"><option value="">Use automatic category folder</option>${(data.folders||[]).map(row=>`<option value="${row.id}" ${row.id===value.folderId?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label><label>Quality profile<select name="profileId"><option value="">Use category / folder default</option>${(data.profiles||[]).map(row=>`<option value="${row.id}" ${row.id===value.profileId?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label><label>Metadata profile<select name="metadataProfileId"><option value="">Use category / folder default</option>${metadataProfiles.map(row=>`<option value="${row.id}" ${row.id===value.metadataProfileId?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>`:'<p class="subtle">The administrator selects the profile, metadata profile and destination. Members can choose the variant, monitor policy and tags.</p>'}${monitorPolicies.length?`<label>Monitor policy<select name="monitorPolicy">${monitorPolicies.map(row=>`<option value="${escape(row.id)}" ${row.id===(value.monitorPolicy||'all')?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>`:''}${monitorNew.length?`<label>When new episodes or seasons appear<select name="monitorNew">${monitorNew.map(row=>`<option value="${escape(row.id)}" ${row.id===(value.monitorNew||'new')?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>`:''}${allTags.length?`<label>Tags<select name="tags" multiple size="${Math.min(4,Math.max(2,allTags.length))}">${allTags.map(row=>`<option value="${escape(row.name)}" ${selectedTags.includes(row.name)?'selected':''}>${escape(row.name)}</option>`).join('')}</select><small class="subtle">Hold Ctrl or ⌘ to choose more than one tag.</small></label>`:''}<button class="primary" ${state.demo||requestId&&!data.canConfigure?'disabled':''}>${requestId?(data.canConfigure?'Save request options':'Configured by administrator'):'Confirm request'}</button><p id="request-options-status" role="status"></p></form></section>`;
    if(data.canConfigure&&data.editions?.length){
      const fields=document.createElement('label');fields.innerHTML='Movie edition<select name="edition">'+data.editions.map(row=>`<option value="${escape(row.id)}" ${row.id===(value.edition||'any')?'selected':''}>${escape(row.name)}</option>`).join('')+'</select><small class="subtle">Each named cut can have its own HD or 4K request. Matches need evidence of the selected cut.</small>';
      const form=$('#request-options-form');form.insertBefore(fields,form.querySelector('button'));
    }
    if(seasons){
      const fields=document.createElement('fieldset');fields.innerHTML='<legend>Seasons for this variant</legend>'+
        seasons.items.filter(row=>row.episodeCount>0).map(row=>`<label class="inline-check"><input type="checkbox" name="requestedSeason" value="${Number(row.number)}" ${row.number>0?'checked':''}>${escape(row.name)}</label>`).join('')+
        (seasons.ongoing?'<label class="inline-check"><input type="checkbox" name="futureSeasons" checked> Include future seasons</label>':'');
      const form=$('#request-options-form');form.insertBefore(fields,form.querySelector('button'));
    }
    {
      const form=$('#request-options-form'),submit=form.querySelector('button.primary');
      const keep=new Set([form.querySelector('label'),form.querySelector('fieldset')]);
      const adv=document.createElement('details');adv.className='request-advanced';adv.open=!!requestId;
      adv.innerHTML='<summary>Advanced options</summary><div class="request-advanced-body"></div>';
      form.insertBefore(adv,submit);
      const body=adv.querySelector('.request-advanced-body');
      for(const child of [...form.children]){
        if(child===adv||child===submit||child.tagName==='P')continue;
        if(keep.has(child))continue;
        if(child===form.querySelector('p.subtle'))continue;
        body.appendChild(child);
      }
    }
    $('#request-options-form').onsubmit=async event=>{
      event.preventDefault();const form=event.target,options=data.canConfigure?{profileId:form.elements.profileId.value?Number(form.elements.profileId.value):null,folderId:form.elements.folderId.value?Number(form.elements.folderId.value):null}:{};
      if(data.canConfigure&&form.elements.edition)options.edition=form.elements.edition.value;
      if(data.canConfigure&&form.elements.metadataProfileId?.value)options.metadataProfileId=Number(form.elements.metadataProfileId.value);
      if(form.elements.monitorPolicy?.value)options.monitorPolicy=form.elements.monitorPolicy.value;
      if(form.elements.monitorNew?.value)options.monitorNew=form.elements.monitorNew.value;
      if(form.elements.tags)options.tags=[...form.elements.tags.selectedOptions].map(option=>option.value);
      const selection=seasons?{seasonSelection:{seasons:[...form.querySelectorAll('[name=requestedSeason]:checked')].map(input=>Number(input.value)),futureSeasons:!!form.elements.futureSeasons?.checked}}:{};
      try{const result=requestId?await api('/api/requests/'+requestId+'/options',{method:'POST',body:{variant:value.variant,...options}}):await api('/api/requests',{method:'POST',body:{catalogId,variant:form.elements.variant.value,options,...selection}});toast(result.message);$('#detail-dialog').close();if(requestId)render();else navigate('requests');}catch(error){$('#request-options-status').textContent=error.message;}
    };
  }catch(error){if(version===dialogVersion)$('#detail-content').innerHTML='<section class="release-picker"><p>'+escape(error.message)+'</p></section>';}
}

document.addEventListener('click',event=>{
  const button=event.target.closest('[data-request-options]');if(button)showRequestOptions(Number(button.dataset.requestOptions),button.dataset.requestIdentity?Number(button.dataset.requestIdentity):null);
});

function collectionDiagnostics(plan){
  const rows=plan.diagnostics||[],evidence=plan.sourceEvidence;
  if(!rows.length&&!evidence)return '';
  return `<details class="collection-warning"><summary>Catalog evidence and unresolved volumes</summary>${rows.length?'<ul>'+rows.map(row=>`<li>${escape(row.message)}${row.positions?.length?' · '+row.positions.map(Number).join(', '):''}</li>`).join('')+'</ul>':''}${evidence?`<p>${escape(evidence.provider)} · ${Number(evidence.pagesRead)||0} pages checked · ${evidence.paginationComplete?'pagination complete':'pagination incomplete'} · ${evidence.totalVerified?'total verified':'total unresolved'}</p>`:''}${plan.unresolvedVolumes?.length?'<p>Unresolved: '+plan.unresolvedVolumes.map(row=>`${Number(row.position)} (${escape(row.state)})`).join(', ')+'</p>':''}</details>`;
}
