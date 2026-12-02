'use strict';
window.mountReadingAccess = async function(container) {
  if (!container || container.querySelector('[data-reading-access]') || state.demo) return;
  const holder = document.createElement('section');
  holder.className = 'setup-panel';
  holder.dataset.readingAccess = 'true';
  holder.innerHTML = '<div class="panel-heading"><div><h2>Shared reading access</h2><p>Let a member read a folder, or allow or deny one title. Age limits still apply.</p></div></div><div class="panel-body" role="status">Loading reading access…</div>';
  const anchor = container.querySelector('#naming-content');
  if (anchor) anchor.before(holder);
  else container.append(holder);
  const epoch = state.authEpoch;
  const current = () => holder.isConnected && epoch === state.authEpoch;
  try {
    const data = await api('/api/admin/reading-access');
    if (!current()) return;
    const kind = id => labels[id] || id;
    const name = id => {
      const user = data.users.find(row => row.id === id);
      return user ? user.displayName : 'Member ' + id;
    };
    const folder = id => data.folders.find(row => row.id === id);
    const userOptions = data.users.map(user => `<option value="${Number(user.id)}">${escape(user.displayName)}</option>`).join('');
    const folderOptions = data.folders.map(row => `<option value="${Number(row.id)}">${escape(row.name)} · ${escape(kind(row.kind))}</option>`).join('');
    holder.querySelector('.panel-body').innerHTML = `
      <p class="subtle">A folder grant or a title allow never overrides an age limit, a category limit, or a title deny. Removing a grant or an allow signs that member’s phone reading apps out.</p>
      ${data.folders.length ? `<form data-grant-form class="folder-form"><label>Member<select name="userId" required>${userOptions}</select></label><label>Reading folder<select name="folderId" required>${folderOptions}</select></label><div><button class="secondary" type="submit">Grant folder</button></div></form>` : '<p class="subtle">Add a book, audiobook, or illustrated folder before granting access.</p>'}
      <div data-grant-list>${data.grants.length ? data.grants.map(row => `<div class="provider-row"><div><strong>${escape(name(row.userId))}</strong><small>${escape(folder(row.folderId)?.name || 'Folder')} · ${escape(folder(row.folderId)?.path || '')}</small></div><button class="secondary" type="button" data-revoke-grant="${Number(row.id)}">Remove</button></div>`).join('') : '<p class="subtle">No folder grants yet.</p>'}</div>
      <form data-exception-form class="folder-form"><label>Member<select name="userId" required>${userOptions}</select></label><label>Catalog number<input name="catalogId" type="number" min="1" step="1" required></label><label>Exception<select name="effect"><option value="allow">Allow this title</option><option value="deny">Deny this title</option></select></label><div><button class="secondary" type="submit">Save title exception</button></div></form>
      <div data-exception-list>${data.exceptions.length ? data.exceptions.map(row => `<div class="provider-row"><div><strong>${escape(name(row.userId))}</strong><small>${escape(row.title)} · ${row.effect === 'deny' ? 'Deny' : 'Allow'}</small></div><button class="secondary" type="button" data-revoke-exception="${Number(row.id)}">Remove</button></div>`).join('') : '<p class="subtle">No per-title exceptions yet.</p>'}</div>
      <p data-reading-access-status class="subtle" role="status"></p>`;
    const status = holder.querySelector('[data-reading-access-status]');
    const refresh = async message => {
      toast(message);
      holder.remove();
      await window.mountReadingAccess(container);
    };
    holder.addEventListener('submit', async event => {
      const form = event.target;
      if (!current()) return;
      event.preventDefault();
      const button = form.querySelector('button');
      button.disabled = true;
      try {
        if (form.hasAttribute('data-grant-form')) {
          const result = await api('/api/admin/reading-access/grants', {method: 'POST', body: {
            userId: Number(form.elements.userId.value), folderId: Number(form.elements.folderId.value)}});
          if (current()) await refresh(result.message);
        } else if (form.hasAttribute('data-exception-form')) {
          const result = await api('/api/admin/reading-access/exceptions', {method: 'POST', body: {
            userId: Number(form.elements.userId.value),
            catalogId: Number(form.elements.catalogId.value),
            effect: form.elements.effect.value}});
          if (current()) await refresh(result.message);
        }
      } catch (error) {
        if (current()) { status.textContent = error.message; button.disabled = false; }
      }
    });
    holder.addEventListener('click', async event => {
      const grant = event.target.closest('[data-revoke-grant]');
      const exception = event.target.closest('[data-revoke-exception]');
      if ((!grant && !exception) || !current()) return;
      event.target.disabled = true;
      try {
        const path = grant
          ? '/api/admin/reading-access/grants/' + grant.dataset.revokeGrant
          : '/api/admin/reading-access/exceptions/' + exception.dataset.revokeException;
        const result = await api(path, {method: 'DELETE', body: {}});
        if (current()) await refresh(result.message);
      } catch (error) {
        if (current()) { status.textContent = error.message; event.target.disabled = false; }
      }
    });
  } catch (error) {
    if (current()) holder.querySelector('.panel-body').textContent = error.message;
  }
};
