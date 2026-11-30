'use strict';

class StoriesReaderSettings {
  constructor({api, escape, toast, current, refresh}) {
    Object.assign(this, {api, escape, toast, current, refresh});
    this.names = {kavita: 'Kavita', grimmory: 'Grimmory'};
    document.addEventListener('submit', event => this.submit(event));
    document.addEventListener('click', event => this.click(event));
    document.querySelector('#detail-dialog').addEventListener('close', () => {
      const content=document.querySelector('#detail-content');
      document.querySelector('#dialog-back').hidden=true;
      document.querySelector('#detail-dialog').setAttribute('aria-label','Title details');
      if(content.querySelector('[data-reader-password],#reader-link-form'))content.replaceChildren();
    });
  }

  checks(provider, libraries, selected, required = false) {
    const e = this.escape;
    return `<fieldset class="reader-library-selection" data-reader-libraries="${e(provider)}" data-required="${required}"><legend>${e(this.names[provider])} libraries</legend>${libraries.map(library => `<label class="reading-check"><input type="checkbox" name="reader-library" value="${Number(library.id)}" ${selected.includes(library.id) ? 'checked' : ''}>${e(library.name)}</label>`).join('')}</fieldset>`;
  }

  async defaults(container, id) {
    if (!container) return;
    const e = this.escape;
    try {
      const result = await this.api('/api/admin/readers');
      if (!container.isConnected || !this.current(id)) return;
      container.innerHTML = result.items.length ? `<div class="panel-heading"><div><h2>Reader accounts</h2><p>Create member accounts in your connected readers automatically.</p></div></div><div class="panel-body reader-account-grid">${result.items.map(reader => `<form data-reader-defaults="${e(reader.provider)}"><h3>${e(this.names[reader.provider])}</h3>${reader.libraries.length ? this.checks(reader.provider, reader.libraries, reader.defaultLibraries) + '<p class="subtle">Defaults apply to new accounts without content limits. Review libraries for age-limited users in Users & access → Content settings. Clear every selection to pause new accounts.</p><button class="secondary" type="submit">Save default libraries</button>' : `<p class="subtle">${e(reader.message || 'No reader libraries are available yet.')}</p>`}</form>`).join('')}<p class="settings-note">Existing accounts and passwords are kept. Native readers keep their own sign-in and reading progress. Choose only libraries appropriate for the people receiving access.</p></div>` : '';
      container.hidden = !result.items.length;
    } catch (error) { if (container.isConnected && this.current(id)) container.textContent = error.message; }
  }

  async own(container, id) {
    if (!container) return;
    const e = this.escape;
    try {
      const result = await this.api('/api/account/readers');
      if (!container.isConnected || !this.current(id)) return;
      container.innerHTML = result.items.length ? `<div class="panel-heading"><div><h2>Your reading accounts</h2><p>Read in the apps your administrator has connected.</p></div></div><div class="panel-body reader-account-grid">${result.items.map(reader => this.ownCard(reader)).join('')}</div>` : '';
      container.hidden = !result.items.length;
    } catch (error) { if (container.isConnected && this.current(id)) container.textContent = error.message; }
  }

  ownCard(reader) {
    const e=this.escape,provider=e(reader.provider),name=e(this.names[reader.provider]);
    const caption=reader.nativeAdministrator?'Existing reader administrator. Its full reader access is managed in the reader.':reader.accountId?'Additional linked account. Its reading progress was kept.':reader.state==='ready'?'Your account is ready. Use its sign-in below.':reader.state==='not-created'?'An administrator can approve your libraries, or you can link an account you already own.':reader.message||'Account setup is in progress.';
    const binding=reader.accountId?'data-reader-account-id="'+Number(reader.accountId)+'"':'';
    const action=reader.state==='ready'?`<button class="secondary" type="button" data-reader-credentials="${provider}" ${binding}>Show sign-in</button><button class="text-button" type="button" data-reader-link="${provider}" ${binding}>Update saved sign-in</button>`:reader.state==='not-created'?`<button class="secondary" type="button" data-reader-link="${provider}">Link existing account</button><button class="text-button" type="button" data-reader-create="${provider}">Set up my account</button>`:`<button class="text-button" type="button" data-reader-create="${provider}">Check setup</button>`;
    return `<article class="reader-account-card"><h3>${name}</h3><p class="subtle">${e(caption)}</p><div class="reader-account-actions"><a class="secondary" href="${e(reader.url)}" target="_blank" rel="noopener noreferrer">Open ${name} ↗</a>${action}</div></article>`;
  }

  async policy(form, userId) {
    document.querySelector('#dialog-back').hidden=true;
    document.querySelector('#detail-dialog').setAttribute('aria-label','Content settings');
    const save = form.querySelector('[type=submit]'); save.disabled = true;
    form.dataset.readerPolicyReady='false';
    const holder = form.querySelector('.reader-policy-libraries')||document.createElement('div'); holder.className = 'reader-policy-libraries';
    holder.textContent = 'Checking reader library access…';
    form.querySelector('.dialog-actions').before(holder);
    const controller=new AbortController(),timer=setTimeout(()=>controller.abort(),8000);
    try {
      const [configuration, access] = await Promise.all([this.api('/api/admin/readers',{signal:controller.signal}), this.api('/api/admin/users/' + userId + '/readers',{signal:controller.signal})]);
      if (!form.isConnected) return;
      let unavailable = false;
      holder.innerHTML = configuration.items.map(reader => {
        const linked=access.items.filter(item=>item.provider===reader.provider);
        const independent=linked.some(item=>item.nativeAdministrator&&access.userIsAdmin);
        const account = linked.find(item => item.state==='ready'&&!(item.nativeAdministrator&&access.userIsAdmin))||linked.find(item=>!item.nativeAdministrator);
        const ready = account?.state === 'ready';
        if (ready && !reader.libraries.length) unavailable = true;
        const note=independent?`<p class="settings-note">The linked ${this.escape(this.names[reader.provider])} administrator retains full native access. These library choices apply to member accounts.</p>`:'';
        if(independent&&!account)return note;
        return note+(reader.libraries.length ? this.checks(reader.provider, reader.libraries, account?.libraries || [], ready) : ready ? `<p class="source-notice">Reconnect ${this.escape(this.names[reader.provider])} before changing this user's content settings.</p>` : '');
      }).join('');
      if (configuration.items.length) holder.insertAdjacentHTML('afterbegin', '<h3>Reader library access</h3><p class="subtle">Readers share whole libraries. Select only libraries you have reviewed for this person’s age and categories. Changing a content limit also checks these permissions in the reader.</p>');
      form.dataset.readerPolicyReady = unavailable ? 'false' : 'true';
      save.disabled = unavailable;
    } catch (error) {
      if (!form.isConnected) return;
      holder.textContent = error.name==='AbortError'?'Reader library access took too long to check. Your current permissions were kept.':error.message;
      const retry=document.createElement('button');retry.type='button';retry.className='secondary';retry.dataset.readerPolicyRetry=String(userId);retry.textContent='Retry reader check';holder.append(retry);
      form.dataset.readerPolicyReady = 'false';
    } finally { clearTimeout(timer);controller.abort(); }
  }

  collectPolicy(form) {
    if (form.dataset.readerPolicyReady === 'false') throw new Error('Finish checking reader library access before saving.');
    const grants = {};
    for (const group of form.querySelectorAll('[data-reader-libraries]')) {
      const ids = [...group.querySelectorAll('input:checked')].map(input => Number(input.value));
      if (group.dataset.required === 'true' && !ids.length) throw new Error('Choose at least one appropriate library for each existing reader account.');
      if (ids.length) grants[group.dataset.readerLibraries] = ids;
    }
    return Object.keys(grants).length ? grants : undefined;
  }

  async submit(event) {
    const form = event.target;
    if (!form.matches('[data-reader-defaults],#reader-link-form')) return;
    event.preventDefault();
    const button = form.querySelector('[type=submit]'); button.disabled = true;
    try {
      const provider = form.dataset.readerDefaults || form.dataset.provider;
      const proof=form.id==='reader-link-form'?{username:form.elements.username.value,password:form.elements.password.value}:null;
      if(proof&&form.dataset.accountId)proof.accountId=Number(form.dataset.accountId);
      const result = form.id === 'reader-link-form'
        ? await this.api('/api/account/readers/' + provider + '/link', {method: 'POST', body: proof})
        : await this.api('/api/admin/readers/' + provider + '/defaults', {method: 'POST', body: {libraries: [...form.querySelectorAll('input:checked')].map(input => Number(input.value))}});
      if (form.id === 'reader-link-form') {
        form.elements.password.value = '';
        document.querySelector('#detail-dialog').close();
      }
      this.toast(result.message);
      if (form.id === 'reader-link-form') this.refresh();
    } catch (error) { this.toast(error.message); }
    finally { if (form.elements.password) form.elements.password.value = ''; button.disabled = false; }
  }

  async click(event) {
    const button = event.target.closest('[data-reader-link],[data-reader-credentials],[data-reader-create],[data-reader-reveal],[data-reader-policy-retry]');
    if (!button) return;
    if(button.hasAttribute('data-reader-policy-retry')){this.policy(button.closest('form'),Number(button.dataset.readerPolicyRetry));return;}
    const content = document.querySelector('#detail-content'), dialog = document.querySelector('#detail-dialog'), e = this.escape;
    if (button.hasAttribute('data-reader-reveal')) {
      const input = content.querySelector('[data-reader-password]');
      if (input) { input.type = input.type === 'password' ? 'text' : 'password'; button.textContent = input.type === 'password' ? 'Show password' : 'Hide password'; }
      return;
    }
    const provider = button.dataset.readerLink || button.dataset.readerCredentials || button.dataset.readerCreate;
    if (!Object.hasOwn(this.names, provider)) return;
    if (button.hasAttribute('data-reader-link')) {
      content.innerHTML = `<section class="connection-editor"><button class="close-dialog" data-close aria-label="Close reader account">×</button><h2>Link ${e(this.names[provider])}</h2><p class="subtle">Prove ownership with your existing reader sign-in. Your password will be kept.</p><form id="reader-link-form" data-provider="${e(provider)}"><label>Reader username<input name="username" required maxlength="150" autocomplete="off"></label><label>Reader password<input name="password" type="password" required maxlength="1024" autocomplete="off"></label><button class="primary" type="submit">Link my account</button></form></section>`;
      if(button.dataset.readerAccountId)content.querySelector('#reader-link-form').dataset.accountId=button.dataset.readerAccountId;
      if (!dialog.open) dialog.showModal();
      return;
    }
    button.disabled = true;
    try {
      if (button.hasAttribute('data-reader-create')) {
        const result = await this.api('/api/account/readers/' + provider + '/create', {method: 'POST', body: {}});
        this.toast(result.message); this.refresh();
      } else {
        const body=button.dataset.readerAccountId?{accountId:Number(button.dataset.readerAccountId)}:{};
        const result = await this.api('/api/account/readers/' + provider + '/credentials', {method: 'POST', body});
        if (!button.isConnected) return;
        content.innerHTML = `<section class="connection-editor"><button class="close-dialog" data-close aria-label="Close reader sign-in">×</button><h2>Your ${e(this.names[provider])} sign-in</h2><p class="subtle">Use this account in the reader. Only your own sign-in is shown.</p><label>Username<input data-reader-username readonly autocomplete="off"></label><label>Password<input data-reader-password type="password" readonly autocomplete="off" spellcheck="false"></label><button type="button" class="secondary" data-reader-reveal>Show password</button></section>`;
        content.querySelector('[data-reader-username]').value = result.username;
        content.querySelector('[data-reader-password]').value = result.password;
        if (!dialog.open) dialog.showModal();
      }
    } catch (error) { this.toast(error.message); }
    finally { button.disabled = false; }
  }
}
