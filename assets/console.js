'use strict';
/* ==========================================================================
   Stories on Hand — Admin console pages
   Surfaces every administration capability that previously existed only in
   the API: metadata profiles, inbound webhooks, indexer health, subtitle
   processing/providers, metadata & sidecar tools, library maintenance and
   automation controls. Uses the shared table/form/dialog component kit from
   console.css so every screen sorts, filters, paginates and acts the same way.
   ========================================================================== */
(() => {
  const isAdmin = () => !!state.user?.admin;
  const txt = (value) => (value === null || value === undefined || value === '' ? '—' : String(value));
  const fmtTime = (value) => {
    if (value === null || value === undefined || value === '') return '—';
    const n = Number(value);
    if (!Number.isFinite(n)) return escape(String(value));
    const ms = n > 1e12 ? n : n * 1000;
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? escape(String(value)) : d.toLocaleString();
  };
  const fmtBytes = (value) => {
    const n = Number(value || 0);
    if (n < 1024) return n + ' B';
    if (n < 1048576) return (n / 1024).toFixed(1) + ' KiB';
    if (n < 1073741824) return (n / 1048576).toFixed(1) + ' MiB';
    return (n / 1073741824).toFixed(2) + ' GiB';
  };
  const csvList = (value) => String(value || '').split(',').map((item) => item.trim()).filter(Boolean);
  const badge = (tone, label) => `<span class="soh-badge soh-badge-${tone}">${escape(label)}</span>`;
  const searchIcon = '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/></svg>';

  /* ---- Shared interaction kit ------------------------------------------- */
  function openConsoleDialog(options) {
    const dialog = document.createElement('dialog');
    dialog.className = 'soh-modal' + (options.wide ? ' soh-modal-wide' : '');
    dialog.innerHTML = `<div class="soh-modal-card"><header class="soh-modal-head"><div><h2>${escape(options.title)}</h2>${options.description ? `<p>${escape(options.description)}</p>` : ''}</div><button type="button" class="soh-icon-btn" data-modal-close aria-label="Close">×</button></header><form class="soh-modal-body" novalidate>${options.body || ''}<p class="soh-form-error" role="alert" hidden></p><div class="soh-modal-foot"><button type="button" class="secondary" data-modal-close>${escape(options.cancelLabel || 'Cancel')}</button>${options.submitLabel ? `<button type="submit" class="${options.danger ? 'danger' : 'primary'}">${escape(options.submitLabel)}</button>` : ''}</div></form></div>`;
    document.body.append(dialog);
    dialog.addEventListener('click', (event) => {
      if (event.target === dialog || event.target.closest('[data-modal-close]')) dialog.close();
    });
    dialog.addEventListener('close', () => dialog.remove());
    const form = dialog.querySelector('form');
    const showError = (message) => {
      const node = form.querySelector('.soh-form-error');
      node.textContent = message;
      node.hidden = false;
    };
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (!options.onSubmit) { dialog.close(); return; }
      const errorNode = form.querySelector('.soh-form-error');
      errorNode.hidden = true;
      const button = form.querySelector('button[type=submit]');
      if (button) button.disabled = true;
      try {
        await options.onSubmit({form, dialog, showError});
      } catch (error) {
        showError(error.message || String(error));
        if (button) button.disabled = false;
      }
    });
    dialog.showModal();
    const first = form.querySelector('input:not([type=hidden]), select, textarea');
    if (first) first.focus();
    return {dialog, form};
  }

  function confirmConsole(options) {
    openConsoleDialog({
      title: options.title,
      description: options.description || '',
      submitLabel: options.confirmLabel || 'Confirm',
      cancelLabel: options.cancelLabel || 'Keep',
      danger: options.danger,
      body: options.body || '',
      onSubmit: async ({dialog}) => { await options.run(); dialog.close(); }
    });
  }

  let secretCopyHandler = null;
  function showSecret(host, title, secret, note) {
    const box = document.createElement('div');
    box.className = 'soh-secret-box';
    box.innerHTML = `<strong>${escape(title)}</strong><span>${escape(note)}</span><code>${escape(secret)}</code><button type="button" class="secondary">Copy secret</button>`;
    host.prepend(box);
    box.querySelector('button').addEventListener('click', async () => {
      try { await navigator.clipboard.writeText(secret); box.querySelector('button').textContent = 'Copied'; }
      catch { box.querySelector('button').textContent = 'Select and copy the value above'; }
    });
  }

  /* ---- Reusable data table: sort, filter, search, paginate, bulk -------- */
  function dataTable(host, options) {
    const tableState = {page: 1, pageSize: options.pageSize || 10, sort: options.sort || null, dir: options.dir || 'asc', query: '', filter: options.filterDefault || '', selected: new Set()};
    let rows = [];
    const keyOf = (row) => String(options.rowKey(row));
    host.classList.add('soh-card');
    host.innerHTML = `<div class="soh-bulkbar" data-bulk hidden></div><div class="soh-table-wrap"><table class="soh-table"><thead></thead><tbody></tbody></table></div><div class="soh-table-foot"></div>`;
    const thead = host.querySelector('thead'), tbody = host.querySelector('tbody'), foot = host.querySelector('.soh-table-foot'), bulk = host.querySelector('[data-bulk]');
    const cellValue = (column, row) => (column.value ? column.value(row) : row[column.key]);
    function visibleRows() {
      let out = rows.filter((row) => !options.search || String(options.search(row)).toLowerCase().includes(tableState.query.trim().toLowerCase()));
      if (options.filters && tableState.filter) {
        const chosen = options.filters.find((filter) => filter.value === tableState.filter);
        if (chosen && chosen.test) out = out.filter(chosen.test);
      }
      if (tableState.sort) {
        const column = options.columns.find((item) => item.key === tableState.sort);
        if (column) {
          const direction = tableState.dir === 'desc' ? -1 : 1;
          out = [...out].sort((a, b) => {
            const av = column.sortValue ? column.sortValue(a) : cellValue(column, a);
            const bv = column.sortValue ? column.sortValue(b) : cellValue(column, b);
            if (typeof av === 'number' && typeof bv === 'number') return (av - bv) * direction;
            return String(av ?? '').localeCompare(String(bv ?? ''), undefined, {numeric: true, sensitivity: 'base'}) * direction;
          });
        }
      }
      return out;
    }
    function renderBulk() {
      if (!options.selectable) return;
      const count = tableState.selected.size;
      bulk.hidden = !count;
      if (!count) return;
      bulk.innerHTML = `<span><strong>${count}</strong> selected</span><span class="soh-spacer"></span>${(options.bulkActions || []).map((action, index) => `<button type="button" class="${action.className || 'secondary'}" data-bulk-action="${index}">${escape(action.label)}</button>`).join('')}<button type="button" class="text-button" data-bulk-clear>Clear selection</button>`;
    }
    function render() {
      const matching = visibleRows();
      const pages = Math.max(1, Math.ceil(matching.length / tableState.pageSize));
      if (tableState.page > pages) tableState.page = pages;
      const slice = matching.slice((tableState.page - 1) * tableState.pageSize, tableState.page * tableState.pageSize);
      const columnCount = options.columns.length + (options.selectable ? 1 : 0);
      thead.innerHTML = `<tr>${options.selectable ? `<th class="soh-check"><input type="checkbox" data-select-all aria-label="Select every row on this page" ${slice.length && slice.every((row) => tableState.selected.has(keyOf(row))) ? 'checked' : ''}></th>` : ''}${options.columns.map((column) => {
        const sortable = column.sortable !== false;
        const active = tableState.sort === column.key;
        return `<th class="${escape(column.className || '')}" ${sortable ? `data-sort="${escape(column.key)}" aria-sort="${active ? (tableState.dir === 'asc' ? 'ascending' : 'descending') : 'none'}"` : ''}>${escape(column.label)}${sortable ? `<span class="soh-sort">${active ? (tableState.dir === 'asc' ? '▲' : '▼') : '↕'}</span>` : ''}</th>`;
      }).join('')}</tr>`;
      tbody.innerHTML = slice.length
        ? slice.map((row) => `<tr data-row-key="${escape(keyOf(row))}">${options.selectable ? `<td class="soh-check"><input type="checkbox" data-select-row="${escape(keyOf(row))}" aria-label="Select row" ${tableState.selected.has(keyOf(row)) ? 'checked' : ''}></td>` : ''}${options.columns.map((column) => `<td class="${escape(column.className || '')}">${column.html ? column.html(row) : escape(txt(cellValue(column, row)))}</td>`).join('')}</tr>`).join('')
        : `<tr><td colspan="${columnCount}"><div class="soh-empty"><strong>${escape(options.emptyTitle || 'Nothing here yet')}</strong><p>${escape(options.emptyText || '')}</p>${options.emptyAction || ''}</div></td></tr>`;
      foot.innerHTML = `<span>${matching.length} ${matching.length === 1 ? 'entry' : 'entries'}${tableState.query || tableState.filter ? ' matching' : ''}</span><span class="soh-spacer"></span>${pages > 1 ? `<span class="soh-page-buttons"><button type="button" class="secondary" data-page="prev" ${tableState.page <= 1 ? 'disabled' : ''}>Previous</button><span>Page ${tableState.page} of ${pages}</span><button type="button" class="secondary" data-page="next" ${tableState.page >= pages ? 'disabled' : ''}>Next</button></span>` : ''}`;
      renderBulk();
    }
    host.addEventListener('click', (event) => {
      const header = event.target.closest('th[data-sort]');
      if (header) {
        const key = header.dataset.sort;
        if (tableState.sort === key) tableState.dir = tableState.dir === 'asc' ? 'desc' : 'asc';
        else { tableState.sort = key; tableState.dir = 'asc'; }
        render();
        return;
      }
      const pager = event.target.closest('[data-page]');
      if (pager && !pager.disabled) { tableState.page += pager.dataset.page === 'next' ? 1 : -1; render(); return; }
      const bulkButton = event.target.closest('[data-bulk-action]');
      if (bulkButton) {
        const action = options.bulkActions[Number(bulkButton.dataset.bulkAction)];
        const chosen = rows.filter((row) => tableState.selected.has(keyOf(row)));
        bulkButton.disabled = true;
        Promise.resolve(action.run(chosen, tableState.selected)).then(() => { tableState.selected.clear(); render(); }).catch((error) => { toast(error.message || String(error)); bulkButton.disabled = false; });
        return;
      }
      if (event.target.closest('[data-bulk-clear]')) { tableState.selected.clear(); render(); }
    });
    host.addEventListener('change', (event) => {
      const target = event.target;
      if (target.matches('[data-select-all]')) {
        const slice = visibleRows().slice((tableState.page - 1) * tableState.pageSize, tableState.page * tableState.pageSize);
        for (const row of slice) target.checked ? tableState.selected.add(keyOf(row)) : tableState.selected.delete(keyOf(row));
        render();
      } else if (target.matches('[data-select-row]')) {
        target.checked ? tableState.selected.add(target.dataset.selectRow) : tableState.selected.delete(target.dataset.selectRow);
        render();
      }
    });
    return {
      setRows(next) { rows = Array.isArray(next) ? next : []; tableState.page = 1; render(); },
      setQuery(value) { tableState.query = String(value || ''); tableState.page = 1; render(); },
      setFilter(value) { tableState.filter = String(value || ''); tableState.page = 1; render(); },
      render,
      count: () => rows.length
    };
  }

  function consoleToolbar(inputs) {
    return `<div class="soh-toolbar">${inputs}</div>`;
  }
  function searchBox(id, placeholder) {
    return `<label class="soh-search">${searchIcon}<input type="search" id="${id}" placeholder="${escape(placeholder)}" autocomplete="off" aria-label="${escape(placeholder)}"></label>`;
  }
  function filterSelect(id, filters) {
    return `<select id="${id}" aria-label="Filter">${filters.map((item) => `<option value="${escape(item.value)}">${escape(item.label)}</option>`).join('')}</select>`;
  }
  function wireToolbar(root, table, ids) {
    for (const id of ids.search || []) {
      const input = root.querySelector('#' + id);
      if (input) input.addEventListener('input', () => table.setQuery(input.value));
    }
    for (const id of ids.filter || []) {
      const select = root.querySelector('#' + id);
      if (select) select.addEventListener('change', () => table.setFilter(select.value));
    }
  }
  function errorCard(message, retrySelector) {
    return `<div class="soh-card"><div class="soh-empty"><strong>Could not load this page</strong><p>${escape(message)}</p>${retrySelector ? `<button type="button" class="secondary" ${retrySelector}>Try again</button>` : ''}</div></div>`;
  }

  /* ======================================================================
     1. Metadata profiles
     ====================================================================== */
  function ruleSummary(rules) {
    const r = rules || {};
    const parts = [];
    if (r.minYear !== null && r.minYear !== undefined) parts.push('Year ≥ ' + r.minYear);
    if (r.minPages !== null && r.minPages !== undefined) parts.push('≥ ' + r.minPages + ' pages');
    if (r.minPopularity !== null && r.minPopularity !== undefined) parts.push('Popularity ≥ ' + r.minPopularity);
    if (r.requireIsbn || r.skipMissingIsbn) parts.push('Requires ISBN');
    if (r.requireAsin || r.skipMissingAsin) parts.push('Requires ASIN');
    if ((r.allowedStatuses || []).length) parts.push('Status: ' + r.allowedStatuses.join(', '));
    if ((r.allowedReleaseTypes || []).length) parts.push('Release type: ' + r.allowedReleaseTypes.join(', '));
    return parts;
  }
  function metadataProfileForm(profile) {
    const rules = profile?.rules || {};
    return `<div class="soh-form">
      <label class="soh-field"><span><strong>Profile name</strong></span><input name="name" maxlength="80" required value="${escape(profile?.name || '')}" placeholder="e.g. Books only, English, complete"></label>
      <div class="soh-form-grid">
        <label class="soh-field"><span>Minimum release year</span><input name="minYear" type="number" min="0" max="3000" step="1" value="${rules.minYear ?? ''}" placeholder="Any"></label>
        <label class="soh-field"><span>Minimum pages</span><input name="minPages" type="number" min="0" max="100000" step="1" value="${rules.minPages ?? ''}" placeholder="Any"></label>
        <label class="soh-field"><span>Minimum popularity</span><input name="minPopularity" type="number" min="0" max="1000000000" step="0.1" value="${rules.minPopularity ?? ''}" placeholder="Any"></label>
      </div>
      <div class="soh-check-grid">
        <label class="soh-check"><input type="checkbox" name="requireIsbn" ${rules.requireIsbn || rules.skipMissingIsbn ? 'checked' : ''}><span>Require ISBN<small>Items without an ISBN will be refused.</small></span></label>
        <label class="soh-check"><input type="checkbox" name="requireAsin" ${rules.requireAsin || rules.skipMissingAsin ? 'checked' : ''}><span>Require ASIN<small>Items without an ASIN will be refused.</small></span></label>
      </div>
      <div class="soh-form-grid">
        <label class="soh-field"><span>Allowed publication statuses</span><input name="allowedStatuses" value="${escape((rules.allowedStatuses || []).join(', '))}" placeholder="ongoing, completed"><small>Comma separated. Leave empty to allow all statuses.</small></label>
        <label class="soh-field"><span>Allowed release types</span><input name="allowedReleaseTypes" value="${escape((rules.allowedReleaseTypes || []).join(', '))}" placeholder="ebook, audiobook"><small>Comma separated. Leave empty to allow all types.</small></label>
      </div>
    </div>`;
  }
  function readMetadataProfileForm(form) {
    const integer = (name) => { const raw = form.elements[name].value.trim(); return raw === '' ? null : Number(raw); };
    const requireIsbn = form.elements.requireIsbn.checked;
    const requireAsin = form.elements.requireAsin.checked;
    const body = {
      name: form.elements.name.value.trim(),
      rules: {
        minYear: integer('minYear'),
        minPages: integer('minPages'),
        minPopularity: form.elements.minPopularity.value.trim() === '' ? null : Number(form.elements.minPopularity.value),
        requireIsbn,
        requireAsin,
        skipMissingIsbn: requireIsbn,
        skipMissingAsin: requireAsin,
        allowedStatuses: csvList(form.elements.allowedStatuses.value),
        allowedReleaseTypes: csvList(form.elements.allowedReleaseTypes.value)
      }
    };
    if (!body.name) throw new Error('Enter a profile name.');
    return body;
  }

  async function metadataProfilesView(main, id) {
    main.innerHTML = settingsPage('Metadata profiles', 'Gate which titles can be requested or added with rules on year, pages, popularity and identifiers.', `<div class="soh-console" id="mp-root"><div class="soh-loading-row">Loading metadata profiles…</div></div>`);
    const root = $('#mp-root');
    let profiles = [];
    async function load() {
      try {
        const data = await api('/api/admin/metadata-profiles');
        if (id !== state.renderId) return;
        profiles = data.profiles || [];
        root.innerHTML = consoleToolbar(`${searchBox('mp-search', 'Search profiles')}<span class="soh-spacer"></span><button type="button" class="primary" id="mp-new">New metadata profile</button>`) + '<div id="mp-table"></div>';
        const table = dataTable(root.querySelector('#mp-table'), {
          columns: [
            {key: 'name', label: 'Name', html: (row) => `<span class="soh-main">${escape(row.name)}</span>`},
            {key: 'rules', label: 'Rules', sortValue: (row) => ruleSummary(row.rules).join(' '), html: (row) => { const parts = ruleSummary(row.rules); return parts.length ? `<div class="soh-tag-list">${parts.map((part) => `<span class="soh-badge soh-badge-plain soh-badge-muted">${escape(part)}</span>`).join('')}</div>` : '<span class="soh-badge soh-badge-plain soh-badge-muted">No rules</span>'; }},
            {key: 'updated', label: 'Updated', value: (row) => fmtTime(row.updated)},
            {key: 'actions', label: '', sortable: false, className: 'soh-actions', html: (row) => `<button type="button" class="secondary" data-mp-edit="${Number(row.id)}">Edit</button><button type="button" class="danger" data-mp-delete="${Number(row.id)}">Delete</button>`}
          ],
          rowKey: (row) => row.id,
          search: (row) => `${row.name} ${ruleSummary(row.rules).join(' ')}`,
          emptyTitle: 'No metadata profiles yet',
          emptyText: 'Create a profile to require identifiers or reject low-popularity titles for requests that use it.'
        });
        table.setRows(profiles);
        wireToolbar(root, table, {search: ['mp-search']});
        root.querySelector('#mp-new').addEventListener('click', () => editProfile(null));
        root.querySelector('#mp-table').addEventListener('click', (event) => {
          const edit = event.target.closest('[data-mp-edit]');
          if (edit) { editProfile(profiles.find((row) => Number(row.id) === Number(edit.dataset.mpEdit))); return; }
          const del = event.target.closest('[data-mp-delete]');
          if (del) {
            const profile = profiles.find((row) => Number(row.id) === Number(del.dataset.mpDelete));
            if (!profile) return;
            confirmConsole({
              title: 'Delete metadata profile?',
              description: `“${profile.name}” will stop being available to new requests. Titles already added are kept.`,
              confirmLabel: 'Delete profile',
              danger: true,
              run: async () => { const result = await api('/api/admin/metadata-profiles/' + profile.id, {method: 'DELETE', body: {}}); toast(result.message); await load(); }
            });
          }
        });
        function editProfile(profile) {
          openConsoleDialog({
            title: profile ? 'Edit metadata profile' : 'New metadata profile',
            description: 'Every rule is optional. Empty numeric fields mean no limit.',
            submitLabel: profile ? 'Save changes' : 'Create profile',
            body: metadataProfileForm(profile),
            onSubmit: async ({form, dialog}) => {
              const body = readMetadataProfileForm(form);
              const result = profile
                ? await api('/api/admin/metadata-profiles/' + profile.id, {method: 'PUT', body})
                : await api('/api/admin/metadata-profiles', {method: 'POST', body});
              dialog.close();
              toast(result.message || 'Metadata profile saved.');
              await load();
            }
          });
        }
      } catch (error) {
        if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-mp-retry');
      }
    }
    root.addEventListener('click', (event) => { if (event.target.closest('[data-mp-retry]')) load(); });
    await load();
  }

  /* ======================================================================
     2. Inbound webhooks
     ====================================================================== */
  async function webhooksView(main, id) {
    main.innerHTML = settingsPage('Inbound webhooks', 'Let other services trigger Stories on Hand actions with a signed URL and one-time secret.', `<div class="soh-console" id="wh-root"><div class="soh-loading-row">Loading webhooks…</div></div>`);
    const root = $('#wh-root');
    let data = {webhooks: [], actions: []};
    async function load() {
      try {
        data = await api('/api/admin/webhooks');
        if (id !== state.renderId) return;
        root.innerHTML = `<div class="soh-notice">Send a <code>POST</code> to <code>/api/webhooks/inbound/&lt;id&gt;</code> with the header <code>${escape(data.secretHeader || 'X-SOH-Webhook-Secret')}</code> and a JSON body containing the action inputs. Secrets are shown once, when created or rotated.</div><div id="wh-secret-slot"></div>` +
          consoleToolbar(`${searchBox('wh-search', 'Search webhooks')}<span class="soh-spacer"></span><button type="button" class="primary" id="wh-new">New webhook</button>`) + '<div id="wh-table"></div>';
        const table = dataTable(root.querySelector('#wh-table'), {
          columns: [
            {key: 'name', label: 'Name', html: (row) => `<span class="soh-main">${escape(row.name)}</span><span class="soh-sub">Inbound ID ${Number(row.id)}</span>`},
            {key: 'prefix', label: 'Secret prefix', html: (row) => `<code>${escape(row.prefix || '')}…</code>`},
            {key: 'actions', label: 'Actions', sortValue: (row) => (row.actions || []).join(' '), html: (row) => `<div class="soh-tag-list">${(row.actions || []).map((action) => `<span class="soh-badge soh-badge-plain soh-badge-info">${escape(action)}</span>`).join('')}</div>`},
            {key: 'catalogId', label: 'Scope', value: (row) => (row.catalogId ? 'Title #' + row.catalogId : 'All titles')},
            {key: 'enabled', label: 'Status', sortValue: (row) => (row.enabled ? 0 : 1), html: (row) => row.enabled ? badge('ok', 'Enabled') : badge('muted', 'Disabled')},
            {key: 'recent', label: 'Recent calls', sortValue: (row) => (row.recent || []).length, html: (row) => { const recent = row.recent || []; return recent.length ? `<span>${recent.length} recent</span><span class="soh-sub">${escape(fmtTime(recent[0].received))}</span>` : '<span class="soh-sub">No calls yet</span>'; }},
            {key: 'actions', label: '', sortable: false, className: 'soh-actions', html: (row) => `<button type="button" class="secondary" data-wh-events="${Number(row.id)}">Events</button><button type="button" class="secondary" data-wh-rotate="${Number(row.id)}">Rotate secret</button><button type="button" class="danger" data-wh-delete="${Number(row.id)}">Delete</button>`}
          ],
          rowKey: (row) => row.id,
          search: (row) => `${row.name} ${(row.actions || []).join(' ')} ${row.catalogId || ''}`,
          emptyTitle: 'No inbound webhooks yet',
          emptyText: 'Create a webhook for Plex, a script or an automation tool to trigger a rescan or search.'
        });
        table.setRows(data.webhooks || []);
        wireToolbar(root, table, {search: ['wh-search']});
        root.querySelector('#wh-new').addEventListener('click', createWebhook);
        root.querySelector('#wh-table').addEventListener('click', (event) => {
          const events = event.target.closest('[data-wh-events]');
          if (events) { showEvents(Number(events.dataset.whEvents), (data.webhooks || []).find((row) => Number(row.id) === Number(events.dataset.whEvents))); return; }
          const rotate = event.target.closest('[data-wh-rotate]');
          if (rotate) {
            const webhook = (data.webhooks || []).find((row) => Number(row.id) === Number(rotate.dataset.whRotate));
            confirmConsole({
              title: 'Rotate webhook secret?',
              description: `The current secret for “${webhook?.name || 'this webhook'}” stops working immediately.`,
              confirmLabel: 'Rotate secret',
              danger: true,
              run: async () => {
                const result = await api('/api/admin/webhooks/' + webhook.id + '/rotate', {method: 'POST', body: {}});
                toast(result.message);
                await load();
                const slot = $('#wh-secret-slot');
                if (slot) showSecret(slot, 'New secret — copy it now', result.secret, 'This is the only time the new secret is shown.');
              }
            });
            return;
          }
          const del = event.target.closest('[data-wh-delete]');
          if (del) {
            const webhook = (data.webhooks || []).find((row) => Number(row.id) === Number(del.dataset.whDelete));
            if (!webhook) return;
            confirmConsole({
              title: 'Delete inbound webhook?',
              description: `“${webhook.name}” will stop accepting calls. Its recorded call history is kept.`,
              confirmLabel: 'Delete webhook',
              danger: true,
              run: async () => { const result = await api('/api/admin/webhooks/' + webhook.id, {method: 'DELETE', body: {}}); toast(result.message); await load(); }
            });
          }
        });
        function createWebhook() {
          openConsoleDialog({
            title: 'New inbound webhook',
            description: 'Choose which actions callers may trigger. A secret is generated and shown once.',
            submitLabel: 'Create webhook',
            body: `<div class="soh-form">
              <label class="soh-field"><span><strong>Name</strong></span><input name="name" maxlength="80" required placeholder="e.g. Plex movie added"></label>
              <div class="soh-field"><span><strong>Allowed actions</strong></span><div class="soh-check-grid">${(data.actions || []).map((action) => `<label class="soh-check"><input type="checkbox" name="action" value="${escape(action)}" ${action === 'audit' || action === 'rescan' ? 'checked' : ''}><span>${escape(action === 'searchMissing' ? 'Search missing (searchMissing)' : action === 'subtitleSearch' ? 'Search subtitles (subtitleSearch)' : action[0].toUpperCase() + action.slice(1))}<small>${escape(action === 'audit' ? 'Record the call in the audit log.' : action === 'rescan' ? 'Refresh library inventory and matches.' : action === 'subtitleSearch' ? 'Queue subtitle searches for the imported videos named in the payload (catalogId, tmdbId, tvdbId, imdbId or title).' : 'Queue searches for wanted titles.')}</small></span></label>`).join('')}</div></div>
              <div class="soh-form-grid">
                <label class="soh-field"><span>Limit to title ID (optional)</span><input name="catalogId" type="number" min="1" step="1" placeholder="All titles"></label>
              </div>
              <label class="soh-check"><input type="checkbox" name="enabled" checked><span>Enabled<small>Disabled webhooks reject calls without running actions.</small></span></label>
            </div>`,
            onSubmit: async ({form, dialog, showError}) => {
              const actions = [...form.querySelectorAll('input[name=action]:checked')].map((input) => input.value);
              if (!actions.length) { showError('Choose at least one action.'); return; }
              const catalogRaw = form.elements.catalogId.value.trim();
              const body = {name: form.elements.name.value.trim(), actions, enabled: form.elements.enabled.checked};
              if (catalogRaw) body.catalogId = Number(catalogRaw);
              if (!body.name) { showError('Enter a name for this webhook.'); return; }
              const result = await api('/api/admin/webhooks', {method: 'POST', body});
              dialog.close();
              toast(result.message || 'Webhook created.');
              await load();
              const slot = $('#wh-secret-slot');
              if (slot) showSecret(slot, 'Webhook secret — copy it now', result.secret, 'This is the only time the new secret is shown.');
            }
          });
        }
        async function showEvents(webhookId, webhook) {
          const dialog = document.createElement('dialog');
          dialog.className = 'soh-modal soh-modal-wide';
          dialog.innerHTML = `<div class="soh-modal-card"><header class="soh-modal-head"><div><h2>${escape(webhook?.name || 'Webhook')} — call history</h2><p>Most recent calls received on this webhook.</p></div><button type="button" class="soh-icon-btn" data-modal-close aria-label="Close">×</button></header><div class="soh-modal-body"><div class="soh-loading-row">Loading events…</div></div></div>`;
          document.body.append(dialog);
          dialog.addEventListener('click', (event) => { if (event.target === dialog || event.target.closest('[data-modal-close]')) dialog.close(); });
          dialog.addEventListener('close', () => dialog.remove());
          dialog.showModal();
          const body = dialog.querySelector('.soh-modal-body');
          try {
            const result = await api('/api/admin/webhooks/' + webhookId + '/events?limit=50');
            const events = result.events || [];
            body.innerHTML = events.length ? `<div class="soh-table-wrap"><table class="soh-table"><thead><tr><th>Received</th><th>Event</th><th>Status</th><th>Message</th></tr></thead><tbody>${events.map((row) => `<tr><td>${escape(fmtTime(row.received))}</td><td><code>${escape(row.event || '')}</code></td><td>${badge(row.status === 'ok' || row.status === 'accepted' || row.status === 'success' ? 'ok' : 'warn', row.status || 'recorded')}</td><td>${escape(row.message || '')}</td></tr>`).join('')}</tbody></table></div>` : '<div class="soh-empty"><strong>No calls recorded</strong><p>Send a POST request with the secret header to see it appear here.</p></div>';
          } catch (error) {
            body.innerHTML = `<div class="soh-empty"><strong>Could not load events</strong><p>${escape(error.message)}</p></div>`;
          }
        }
      } catch (error) {
        if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-wh-retry');
      }
    }
    root.addEventListener('click', (event) => { if (event.target.closest('[data-wh-retry]')) load(); });
    await load();
  }

  /* ======================================================================
     3. Indexer health
     ====================================================================== */
  async function indexersView(main, id) {
    main.innerHTML = settingsPage('Indexers', 'Add and manage Newznab (Usenet) and Torznab (torrent) indexers directly in Stories on Hand. Prowlarr stays supported as an optional extra connector.', `<div class="soh-console" id="ix-root"><div class="soh-loading-row">Loading indexers…</div></div>`);
    const root = $('#ix-root');
    let data = {items: [], prowlarrConfigured: false};
    let editing = null;
    const esc = (value) => escape(String(value ?? ''));
    const formMarkup = (item) => {
      const row = item || {name: '', kind: 'newznab', url: '', categories: '', priority: 50, enabled: true, apiKeySet: false};
      return `<div class="soh-card"><div class="soh-card-head"><div><h2>${item ? 'Edit indexer' : 'Add an indexer'}</h2><p>Use the Newznab or Torznab endpoint URL and API key from your indexer account.</p></div></div><div class="soh-card-body"><form class="soh-form" id="ix-form">
        <input type="hidden" name="id" value="${item ? Number(item.id) : ''}">
        <div class="soh-form-grid">
          <label class="soh-field"><span><strong>Name</strong></span><input name="name" required maxlength="80" value="${esc(row.name)}" placeholder="NZBgeek"></label>
          <label class="soh-field"><span><strong>Type</strong></span><select name="kind"><option value="newznab" ${row.kind === 'newznab' ? 'selected' : ''}>Newznab · Usenet</option><option value="torznab" ${row.kind === 'torznab' ? 'selected' : ''}>Torznab · Torrents</option></select></label>
          <label class="soh-field"><span><strong>URL</strong></span><input name="url" type="url" required value="${esc(row.url)}" placeholder="https://api.example.com/api"></label>
          <label class="soh-field"><span><strong>API key</strong></span><input name="apiKey" type="password" autocomplete="off" ${item ? '' : 'required'} placeholder="${item && row.apiKeySet ? 'Saved — leave blank to keep' : 'Paste the API key'}"></label>
          <label class="soh-field"><span><strong>Categories (optional)</strong></span><input name="categories" value="${esc(row.categories)}" placeholder="2000,5000"></label>
          <label class="soh-field"><span><strong>Priority (0–100)</strong></span><input name="priority" type="number" min="0" max="100" step="1" value="${Number(row.priority ?? 50)}"></label>
        </div>
        <label class="soh-check"><input type="checkbox" name="enabled" ${row.enabled !== false ? 'checked' : ''}><span>Enabled for searches<small>Disabled indexers are kept but skipped.</small></span></label>
        <p class="soh-notice" id="ix-form-status" hidden></p>
        <div class="soh-form-actions"><button type="submit" class="primary">Save indexer</button><button type="button" class="secondary" id="ix-test-form">Test connection</button>${item ? '<button type="button" class="secondary" id="ix-cancel-edit">Cancel</button>' : ''}</div>
      </form></div></div>`;
    };
    const render = () => {
      const items = data.items || [];
      root.innerHTML = `<div class="soh-stack">
        <div class="soh-stat-row"><div class="soh-stat"><b>${items.length}</b><span>Indexers</span></div><div class="soh-stat"><b>${items.filter((row) => row.enabled !== false).length}</b><span>Enabled</span></div><div class="soh-stat"><b>${items.filter((row) => row.kind === 'torznab').length}</b><span>Torrent indexers</span></div><div class="soh-stat"><b>${items.filter((row) => row.kind !== 'torznab').length}</b><span>Usenet indexers</span></div></div>
        <div class="soh-card"><div class="soh-card-head"><div><h2>Your indexers</h2><p>${data.prowlarrConfigured ? 'Prowlarr is also connected and searched alongside these indexers.' : 'No Prowlarr is required — these indexers power searches and grabs directly.'}</p></div></div><div class="soh-card-body soh-stack">
          ${items.length ? items.map((row) => `<div class="soh-inline" style="justify-content:space-between;border-bottom:1px solid var(--soh-border,#2a2f3a);padding:10px 0"><div><strong>${esc(row.name)}</strong> ${row.enabled !== false ? badge('ok', 'Enabled') : badge('muted', 'Disabled')} ${badge('info', row.kind === 'torznab' ? 'Torznab' : 'Newznab')}<div class="soh-sub">${esc(row.url)}${row.categories ? ' · categories ' + esc(row.categories) : ''} · priority ${Number(row.priority ?? 50)} · API key ${row.apiKeySet ? 'saved' : 'missing'}</div></div><div class="soh-inline"><button type="button" class="secondary" data-ix-edit="${Number(row.id)}">Edit</button><button type="button" class="secondary" data-ix-test="${Number(row.id)}">Test</button><button type="button" class="secondary" data-ix-delete="${Number(row.id)}">Delete</button></div></div>`).join('') : '<div class="soh-empty"><strong>No indexers yet</strong><p>Add your first Newznab or Torznab indexer to search and grab releases without Prowlarr.</p></div>'}
        </div></div>
        <div id="ix-editor">${formMarkup(editing)}</div>
      </div>`;
      wireForm();
    };
    const wireForm = () => {
      const form = root.querySelector('#ix-form');
      if (!form) return;
      const status = root.querySelector('#ix-form-status');
      const setStatus = (message, ok) => { if (!status) return; status.hidden = false; status.textContent = message; status.dataset.ok = ok ? 'true' : 'false'; };
      const payload = () => {
        const body = {name: form.elements.name.value.trim(), kind: form.elements.kind.value, url: form.elements.url.value.trim(), categories: form.elements.categories.value.trim(), priority: Number(form.elements.priority.value || 50), enabled: !!form.elements.enabled.checked};
        if (form.elements.id.value) body.id = Number(form.elements.id.value);
        if (form.elements.apiKey.value.trim()) body.apiKey = form.elements.apiKey.value.trim();
        return body;
      };
      form.addEventListener('submit', async (event) => {
        event.preventDefault();
        const button = form.querySelector('[type="submit"]');
        button.disabled = true;
        try {
          const result = await api('/api/admin/indexers', {method: 'POST', body: payload()});
          toast(result.message);
          editing = null;
          await load();
        } catch (error) { setStatus(error.message, false); button.disabled = false; }
      });
      root.querySelector('#ix-test-form')?.addEventListener('click', async (event) => {
        const button = event.currentTarget;
        button.disabled = true;
        setStatus('Testing connection…', true);
        try {
          const body = payload();
          if (!body.apiKey && form.elements.id.value) body.id = Number(form.elements.id.value);
          const result = await api('/api/admin/indexers/test', {method: 'POST', body});
          setStatus(result.message || 'Connection verified.', true);
        } catch (error) { setStatus(error.message, false); }
        finally { button.disabled = false; }
      });
      root.querySelector('#ix-cancel-edit')?.addEventListener('click', () => { editing = null; render(); });
    };
    async function load() {
      try {
        const result = await api('/api/admin/indexers');
        if (id !== state.renderId) return;
        data = {items: result.items || [], prowlarrConfigured: !!result.prowlarrConfigured};
        render();
      } catch (error) {
        if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-ix-retry');
      }
    }
    root.addEventListener('click', async (event) => {
      if (event.target.closest('[data-ix-retry]')) { load(); return; }
      const edit = event.target.closest('[data-ix-edit]');
      if (edit) { editing = data.items.find((row) => Number(row.id) === Number(edit.dataset.ixEdit)) || null; render(); root.querySelector('#ix-form')?.scrollIntoView({block: 'start'}); return; }
      const remove = event.target.closest('[data-ix-delete]');
      if (remove) {
        if (!window.confirm('Delete this indexer? Existing requests and files are kept.')) return;
        remove.disabled = true;
        try { const result = await api('/api/admin/indexers/' + Number(remove.dataset.ixDelete), {method: 'DELETE', body: {}}); toast(result.message); await load(); }
        catch (error) { toast(error.message); remove.disabled = false; }
        return;
      }
      const test = event.target.closest('[data-ix-test]');
      if (test) {
        test.disabled = true;
        try { const result = await api('/api/admin/indexers/test', {method: 'POST', body: {id: Number(test.dataset.ixTest)}}); toast(result.message || 'Connection verified.'); }
        catch (error) { toast(error.message); }
        finally { test.disabled = false; }
      }
    });
    await load();
  }

  /* ======================================================================
     4. Subtitle processing & providers
     ====================================================================== */
  async function subtitleToolsView(main, id) {
    main.innerHTML = settingsPage('Subtitle processing & providers', 'File output, provider code mappings, tag-assigned languages, captcha, post-download hooks and translation services.', '<div class="soh-console" id="st-root"></div>');
    const root = $('#st-root');
    const tabs = [['output', 'File output'], ['mappings', 'Language mappings'], ['tags', 'Tag profiles'], ['captcha', 'Captcha services'], ['hook', 'Post-download hook'], ['wanted', 'Wanted subtitles'], ['translation', 'Translation providers']];
    let tab = 'output';
    let languages = {};
    root.innerHTML = `<div class="soh-tabs" role="tablist" aria-label="Subtitle settings">${tabs.map(([key, label]) => `<button type="button" role="tab" data-st-tab="${key}" aria-selected="${key === tab}">${escape(label)}</button>`).join('')}</div><div id="st-panel-host"></div>`;
    const host = root.querySelector('#st-panel-host');
    let panel = null;
    const statusLine = (node, message, ok = true) => { const el = node.querySelector('[data-st-status]'); if (el) { el.textContent = message; el.className = 'soh-notice' + (ok ? '' : ' soh-notice-warn'); el.hidden = !message; } };

    async function show(next) {
      tab = next;
      root.querySelectorAll('[data-st-tab]').forEach((button) => button.setAttribute('aria-selected', String(button.dataset.stTab === tab)));
      host.innerHTML = '<div id="st-panel"><div class="soh-card"><div class="soh-loading-row">Loading…</div></div></div>';
      panel = host.querySelector('#st-panel');
      try {
        if (tab === 'mappings' && !Object.keys(languages).length) {
          const settings = await api('/api/admin/subtitles/settings');
          languages = settings.languagesAvailable || {};
        }
        if (!document.contains(panel) || id !== state.renderId) return;
        await ({output: renderOutput, mappings: renderMappings, tags: renderTags, captcha: renderCaptcha, hook: renderHook, wanted: renderWanted, translation: renderTranslation}[tab])();
      } catch (error) {
        if (id === state.renderId && panel) panel.innerHTML = errorCard(error.message, 'data-st-retry');
      }
    }
    root.addEventListener('click', (event) => {
      const tabButton = event.target.closest('[data-st-tab]');
      if (tabButton) { show(tabButton.dataset.stTab); return; }
      if (event.target.closest('[data-st-retry]')) show(tab);
    });

    async function renderOutput() {
      const data = await api('/api/admin/subtitles/processing');
      if (tab !== 'output') return;
      const p = data.processing || {};
      panel.innerHTML = `<div class="soh-card"><div class="soh-card-head"><div><h2>Subtitle file output</h2><p>Applied to every subtitle saved by Stories on Hand. Existing files are not changed.</p></div></div><div class="soh-card-body"><form class="soh-form" id="st-output-form">
        <div class="soh-form-grid">
          <label class="soh-field"><span><strong>Hearing-impaired suffix</strong></span><select name="hearingSuffix">${[['sdh', '.sdh'], ['hi', '.hi'], ['cc', '.cc']].map(([value, label]) => `<option value="${value}" ${p.hearingSuffix === value ? 'selected' : ''}>${label}</option>`).join('')}</select></label>
          <label class="soh-field"><span><strong>File permissions (octal)</strong></span><input name="chmod" value="${p.chmod ? Number(p.chmod).toString(8).padStart(4, '0') : ''}" placeholder="e.g. 0644 — leave blank to keep the default"></label>
          <label class="soh-field"><span><strong>Audio sync command</strong></span><input name="audioSyncCommand" maxlength="1000" value="${escape(p.audioSyncCommand || '')}" placeholder="ffsubsync"></label>
        </div>
        <div class="soh-check-grid">
          <label class="soh-check"><input type="checkbox" name="reencodeUtf8" ${p.reencodeUtf8 !== false ? 'checked' : ''}><span>Re-encode as UTF-8<small>Decode UTF-16 and legacy encodings before saving.</small></span></label>
          <label class="soh-check"><input type="checkbox" name="stripHiTags" ${p.stripHiTags !== false ? 'checked' : ''}><span>Strip hearing-impaired tags<small>Remove styling and bracketed sound labels.</small></span></label>
          <label class="soh-check"><input type="checkbox" name="fixCasing" ${p.fixCasing ? 'checked' : ''}><span>Fix ALL-CAPS caption casing</span></label>
          <label class="soh-check"><input type="checkbox" name="audioSync" ${p.audioSync ? 'checked' : ''}><span>Sync timing with audio<small>Runs the audio sync command after saving when available.</small></span></label>
          <label class="soh-check"><input type="checkbox" name="refreshMediaServer" ${p.refreshMediaServer ? 'checked' : ''}><span>Refresh Plex / Jellyfin after saving</span></label>
        </div>
        <details class="soh-details" data-st-libraries><summary>Choose which libraries to refresh (optional)</summary><div data-st-libraries-body><p class="soh-hint">Loading media servers…</p></div></details>
        <p class="soh-notice" data-st-status hidden></p>
        <div class="soh-form-actions"><button type="submit" class="primary">Save output settings</button></div>
      </form></div></div>`;
      const form = panel.querySelector('#st-output-form');
      (async () => {
        const host = form.querySelector('[data-st-libraries-body]');
        try {
          const data = await api('/api/admin/media-servers/libraries');
          if (!host.isConnected) return;
          const chosen = p.refreshLibraries || {};
          const servers = data.servers || [];
          if (!servers.some((server) => server.configured)) { host.innerHTML = '<p class="soh-hint">Connect Plex, Jellyfin or Emby under Connections to pick libraries. With none chosen the whole server refreshes.</p>'; return; }
          host.innerHTML = servers.map((server) => `<div class="soh-library-group" data-library-server="${escape(server.kind)}"><strong>${escape(server.kind === 'plex' ? 'Plex' : server.kind === 'jellyfin' ? 'Jellyfin' : 'Emby')}</strong>${server.online ? `<div class="soh-check-grid">${server.libraries.map((lib) => `<label class="soh-check"><input type="checkbox" data-library-id value="${escape(lib.id)}" ${(chosen[server.kind] || []).includes(lib.id) ? 'checked' : ''}><span>${escape(lib.name)}<small>Library ${escape(lib.id)}</small></span></label>`).join('') || '<p class="soh-hint">This server lists no libraries.</p>'}</div>` : `<p class="soh-hint">${escape(server.message || 'Not connected.')}</p>`}</div>`).join('');
        } catch (error) {
          if (host.isConnected) host.innerHTML = `<p class="soh-hint">${escape(error.message)}</p>`;
        }
      })();
      form.addEventListener('submit', async (event) => {
        event.preventDefault();
        const rawBits = form.elements.chmod.value.trim().replace(/^0o/i, '');
        if (rawBits && !/^[0-7]{3,4}$/.test(rawBits)) { statusLine(panel, 'Enter permissions as octal digits such as 0644, or leave the field blank.', false); return; }
        const body = {
          hearingSuffix: form.elements.hearingSuffix.value,
          chmod: rawBits ? parseInt(rawBits, 8) : 0,
          reencodeUtf8: form.elements.reencodeUtf8.checked,
          stripHiTags: form.elements.stripHiTags.checked,
          fixCasing: form.elements.fixCasing.checked,
          audioSync: form.elements.audioSync.checked,
          audioSyncCommand: form.elements.audioSyncCommand.value.trim(),
          refreshMediaServer: form.elements.refreshMediaServer.checked,
          refreshLibraries: (() => { const out = {}; form.querySelectorAll('[data-library-server]').forEach((group) => { const ids = [...group.querySelectorAll('input[data-library-id]:checked')].map((input) => input.value); if (ids.length) out[group.dataset.libraryServer] = ids; }); return out; })()
        };
        const button = form.querySelector('button[type=submit]'); button.disabled = true;
        try { const result = await api('/api/admin/subtitles/processing', {method: 'POST', body}); statusLine(panel, result.message || 'Saved.'); toast(result.message || 'Subtitle processing saved.'); }
        catch (error) { statusLine(panel, error.message, false); }
        finally { button.disabled = false; }
      });
    }

    async function renderMappings() {
      const data = await api('/api/admin/subtitles/language-mappings');
      if (tab !== 'mappings') return;
      let pairs = Object.entries(data.languageMappings || {}).map(([code, language]) => ({code, language}));
      const options = (selected) => Object.entries(languages).sort((a, b) => a[1].localeCompare(b[1])).map(([code, name]) => `<option value="${escape(code)}" ${code === selected ? 'selected' : ''}>${escape(name)} (${escape(code)})</option>`).join('');
      function paint() {
        panel.innerHTML = `<div class="soh-card"><div class="soh-card-head"><div><h2>Provider language code mappings</h2><p>Override which canonical language a provider code like <code>pob</code> or <code>pt-BR</code> should be treated as. Changes apply to the next search.</p></div></div><div class="soh-card-body soh-stack">
          <div class="soh-table-wrap"><table class="soh-table"><thead><tr><th>Provider code</th><th>Language</th><th></th></tr></thead><tbody>${pairs.length ? pairs.map((pair, index) => `<tr><td><code>${escape(pair.code)}</code></td><td><select data-map-language="${index}">${options(pair.language)}</select></td><td class="soh-actions"><button type="button" class="text-button" data-map-remove="${index}">Remove</button></td></tr>`).join('') : '<tr><td colspan="3"><div class="soh-empty"><strong>No mappings</strong><p>Provider codes are matched to languages automatically.</p></div></td></tr>'}</tbody></table></div>
          <form class="soh-form" id="st-map-add"><div class="soh-form-grid"><label class="soh-field"><span><strong>Provider code</strong></span><input name="code" maxlength="32" placeholder="e.g. pob" required></label><label class="soh-field"><span><strong>Canonical language</strong></span><select name="language">${options('')}</select></label></div><div class="soh-form-actions"><button type="submit" class="secondary">Add mapping</button><button type="button" class="primary" id="st-map-save">Save mappings</button></div></form>
          <p class="soh-notice" data-st-status hidden></p></div></div>`;
      }
      paint();
      panel.onclick = async (event) => {
        if (tab !== 'mappings') return;
        const remove = event.target.closest('[data-map-remove]');
        if (remove) { pairs.splice(Number(remove.dataset.mapRemove), 1); paint(); return; }
        if (event.target.id === 'st-map-save') {
          event.target.disabled = true;
          const payload = Object.fromEntries(pairs.map((pair) => [pair.code, pair.language]));
          try { const result = await api('/api/admin/subtitles/language-mappings', {method: 'POST', body: {languageMappings: payload}}); toast(result.message); pairs = Object.entries(result.languageMappings || payload).map(([code, language]) => ({code, language})); paint(); statusLine(panel, result.message); }
          catch (error) { statusLine(panel, error.message, false); if (event.target.isConnected) event.target.disabled = false; }
        }
      };
      panel.onchange = (event) => {
        if (tab !== 'mappings') return;
        const select = event.target.closest('[data-map-language]');
        if (select) pairs[Number(select.dataset.mapLanguage)].language = select.value;
      };
      panel.onsubmit = (event) => {
        if (event.target.id !== 'st-map-add') return;
        event.preventDefault();
        const code = event.target.elements.code.value.trim().toLowerCase();
        if (!code) return;
        if (pairs.some((pair) => pair.code === code)) { statusLine(panel, 'That provider code already has a mapping.', false); return; }
        pairs.push({code, language: event.target.elements.language.value});
        paint();
      };
    }

    async function renderTags() {
      const [data, tagsData] = await Promise.all([api('/api/admin/subtitles/tag-profiles'), api('/api/admin/tags')]);
      if (tab !== 'tags') return;
      const profiles = data.tagProfiles || [];
      const tags = tagsData.tags || [];
      if (!Object.keys(languages).length) { const settings = await api('/api/admin/subtitles/settings'); languages = settings.languagesAvailable || {}; }
      const languageOptions = Object.entries(languages).sort((a, b) => a[1].localeCompare(b[1])).map(([code, name]) => `<option value="${escape(code)}">${escape(name)} (${escape(code)})</option>`).join('');
      panel.innerHTML = `<div class="soh-card"><div class="soh-card-head"><div><h2>Tag subtitle profiles</h2><p>Requests with a tag can use their own subtitle languages. Choose up to five languages per tag.</p></div></div><div class="soh-card-body soh-stack">
        <div class="soh-table-wrap"><table class="soh-table"><thead><tr><th>Tag</th><th>Languages</th><th></th></tr></thead><tbody>${profiles.length ? profiles.map((row) => `<tr><td><span class="soh-main">${escape(row.tag || 'Tag #' + row.tagId)}</span></td><td><div class="soh-tag-list">${(row.languages || []).map((code) => `<span class="soh-badge soh-badge-plain soh-badge-info">${escape(languages[code] || code)}</span>`).join('')}</div></td><td class="soh-actions"><button type="button" class="danger" data-tp-delete="${Number(row.tagId)}">Remove</button></td></tr>`).join('') : '<tr><td colspan="3"><div class="soh-empty"><strong>No tag subtitle profiles</strong><p>Add one below to give tagged requests their own subtitle languages.</p></div></td></tr>'}</tbody></table></div>
        <form class="soh-form" id="st-tag-form">${tags.length ? `<div class="soh-form-grid"><label class="soh-field"><span><strong>Tag</strong></span><select name="tagId">${tags.map((tag) => `<option value="${Number(tag.id)}">${escape(tag.name)}</option>`).join('')}</select></label><label class="soh-field"><span><strong>Languages (max 5)</strong></span><select name="languages" multiple size="5">${languageOptions}</select><small>Hold Ctrl or ⌘ to choose several languages.</small></label></div><div class="soh-form-actions"><button type="submit" class="primary">Save tag profile</button></div>` : '<div class="soh-empty"><strong>No tags exist yet</strong><p>Create tags under Settings → Tags first.</p></div>'}</form>
        <p class="soh-notice" data-st-status hidden></p></div></div>`;
      panel.onclick = async (event) => {
        if (tab !== 'tags') return;
        const del = event.target.closest('[data-tp-delete]');
        if (!del) return;
        del.disabled = true;
        try { const result = await api('/api/admin/subtitles/tag-profiles/' + del.dataset.tpDelete, {method: 'DELETE', body: {}}); toast(result.message); await renderTags(); }
        catch (error) { statusLine(panel, error.message, false); del.disabled = false; }
      };
      panel.onsubmit = async (event) => {
        if (event.target.id !== 'st-tag-form') return;
        event.preventDefault();
        const form = event.target;
        const chosen = [...form.elements.languages.selectedOptions].map((option) => option.value);
        if (!chosen.length || chosen.length > 5) { statusLine(panel, 'Choose between one and five subtitle languages.', false); return; }
        try { const result = await api('/api/admin/subtitles/tag-profiles', {method: 'POST', body: {tagId: Number(form.elements.tagId.value), languages: chosen}}); toast(result.message); await renderTags(); statusLine(panel, result.message); }
        catch (error) { statusLine(panel, error.message, false); }
      };
    }

    async function renderCaptcha() {
      const data = await api('/api/admin/subtitles/anti-captcha');
      if (tab !== 'captcha') return;
      const value = data.antiCaptcha || {};
      panel.innerHTML = `<div class="soh-card"><div class="soh-card-head"><div><h2>Anti-captcha service</h2><p>Optional solver used by providers that present captchas. The API key is read from a server environment variable, never stored in the database.</p></div><div>${value.configured ? badge('ok', 'Configured') : badge('muted', 'Not configured')}</div></div><div class="soh-card-body"><form class="soh-form" id="st-captcha-form">
        <div class="soh-form-grid">
          <label class="soh-field"><span><strong>Provider</strong></span><select name="provider">${[['', 'None'], ['2captcha', '2Captcha'], ['anticaptcha', 'Anti-Captcha'], ['capsolver', 'CapSolver']].map(([key, label]) => `<option value="${key}" ${(value.provider || '') === key ? 'selected' : ''}>${label}</option>`).join('')}</select></label>
          <label class="soh-field"><span><strong>Endpoint URL</strong></span><input name="endpoint" value="${escape(value.endpoint || '')}" placeholder="https://api.2captcha.com"></label>
          <label class="soh-field"><span><strong>API key environment variable</strong></span><input name="apiKeyEnv" value="${escape(value.apiKeyEnv || '')}" placeholder="e.g. ANTICAPTCHA_API_KEY"><small>The variable must be set in the container environment.</small></label>
        </div>
        <p class="soh-notice" data-st-status hidden></p>
        <div class="soh-form-actions"><button type="submit" class="secondary">Save captcha settings</button></div></form></div></div>`;
      panel.querySelector('#st-captcha-form').addEventListener('submit', async (event) => {
        event.preventDefault();
        const form = event.target;
        const body = {provider: form.elements.provider.value, endpoint: form.elements.endpoint.value.trim(), apiKeyEnv: form.elements.apiKeyEnv.value.trim()};
        try { const result = await api('/api/admin/subtitles/anti-captcha', {method: 'POST', body}); toast(result.message); await renderCaptcha(); statusLine(panel, result.message); }
        catch (error) { statusLine(panel, error.message, false); }
      });
    }

    async function renderHook() {
      const data = await api('/api/admin/subtitles/hook');
      if (tab !== 'hook') return;
      const hook = data.hook || {};
      const attempts = data.attempts || [];
      panel.innerHTML = `<div class="soh-stack"><div class="soh-card"><div class="soh-card-head"><div><h2>Post-download subtitle hook</h2><p>Run a command after a subtitle is saved. The subtitle path, language and media path are passed as arguments.</p></div></div><div class="soh-card-body"><form class="soh-form" id="st-hook-form">
        <div class="soh-form-grid"><label class="soh-field"><span><strong>Command</strong></span><input name="command" maxlength="1000" value="${escape(hook.command || '')}" placeholder="e.g. /usr/local/bin/fix-subtitles"></label><label class="soh-field"><span><strong>Timeout (seconds)</strong></span><input name="timeoutSeconds" type="number" min="1" max="3600" value="${hook.timeoutSeconds ?? ''}" placeholder="Default"></label></div>
        <p class="soh-notice" data-st-status hidden></p>
        <div class="soh-form-actions"><button type="submit" class="primary">Save hook</button><button type="button" class="secondary" id="st-hook-clear" ${hook.command ? '' : 'disabled'}>Clear hook</button></div></form></div></div>
        <div class="soh-card"><div class="soh-card-head"><div><h2>Recent hook attempts</h2><p>Last 20 runs recorded on this server.</p></div></div><div id="st-hook-attempts"></div></div></div>`;
      const table = dataTable(panel.querySelector('#st-hook-attempts'), {
        columns: [
          {key: 'created', label: 'When', value: (row) => fmtTime(row.created)},
          {key: 'subtitlePath', label: 'Subtitle', html: (row) => `<code>${escape(row.subtitlePath || '')}</code><span class="soh-sub">${escape(row.language || '')}</span>`},
          {key: 'exitCode', label: 'Result', sortValue: (row) => row.exitCode ?? -1, html: (row) => row.timedOut ? badge('warn', 'Timed out') : (row.exitCode === 0 ? badge('ok', 'Exit 0') : badge('danger', 'Exit ' + (row.exitCode ?? '?')))},
          {key: 'output', label: 'Output', html: (row) => `<span class="soh-sub" style="margin:0">${escape(String(row.output || '').slice(0, 280) || '—')}</span>`}
        ],
        rowKey: (row) => row.id,
        search: (row) => `${row.subtitlePath} ${row.language} ${row.output} ${row.command}`,
        pageSize: 8,
        emptyTitle: 'No hook attempts yet',
        emptyText: 'Attempts appear after a subtitle is saved while a hook is configured.'
      });
      table.setRows(attempts);
      panel.querySelector('#st-hook-form').addEventListener('submit', async (event) => {
        event.preventDefault();
        const form = event.target;
        const body = {command: form.elements.command.value.trim()};
        if (form.elements.timeoutSeconds.value.trim()) body.timeoutSeconds = Number(form.elements.timeoutSeconds.value);
        try { const result = await api('/api/admin/subtitles/hook', {method: 'POST', body}); toast(result.message); await renderHook(); statusLine(panel, result.message); }
        catch (error) { statusLine(panel, error.message, false); }
      });
      const clear = panel.querySelector('#st-hook-clear');
      if (clear) clear.addEventListener('click', async () => {
        try { const result = await api('/api/admin/subtitles/hook', {method: 'POST', body: {command: ''}}); toast(result.message); await renderHook(); }
        catch (error) { statusLine(panel, error.message, false); }
      });
    }

    async function renderWanted() {
      const data = await api('/api/admin/subtitles/wanted');
      if (tab !== 'wanted') return;
      panel.innerHTML = `<div class="soh-stack"><div class="soh-toolbar">${searchBox('st-wanted-search', 'Search wanted subtitles')}<span class="soh-spacer"></span><span class="soh-badge soh-badge-muted soh-badge-plain">${Number(data.total || 0)} awaiting a file</span><button type="button" class="secondary" id="st-wanted-refresh">Refresh</button></div><div id="st-wanted-table"></div></div>`;
      const table = dataTable(panel.querySelector('#st-wanted-table'), {
        columns: [
          {key: 'title', label: 'Title', html: (row) => `<span class="soh-main">${escape(row.title || 'Unknown title')}</span><span class="soh-sub">${escape(row.filename || '')}</span>`},
          {key: 'state', label: 'State', html: (row) => badge(['failed', 'blocked'].includes(row.state) ? 'danger' : ['missing', 'review'].includes(row.state) ? 'warn' : 'info', row.state || 'queued')},
          {key: 'language', label: 'Language', value: (row) => (languages[row.language] || row.language || '—') + (row.forced ? ' · forced' : '')},
          {key: 'message', label: 'Message', html: (row) => `<span class="soh-sub" style="margin:0">${escape(row.message || '—')}</span>`},
          {key: 'updated', label: 'Updated', value: (row) => fmtTime(row.updated)}
        ],
        rowKey: (row) => row.id,
        search: (row) => `${row.title} ${row.filename} ${row.state} ${row.message}`,
        pageSize: 15,
        emptyTitle: 'No wanted subtitles',
        emptyText: 'Every tracked subtitle job has a saved file, or nothing has been requested yet.'
      });
      table.setRows(data.items || []);
      wireToolbar(panel, table, {search: ['st-wanted-search']});
      panel.querySelector('#st-wanted-refresh').addEventListener('click', renderWanted);
    }

    async function renderTranslation() {
      panel.innerHTML = `<div class="soh-card"><div class="soh-card-head"><div><h2>Translation providers</h2><p>Configure an optional machine-translation service for text subtitles. Keys are stored encrypted and verified on save.</p></div></div><div class="soh-card-body"><div id="st-translation-list"><div class="soh-loading-row">Checking providers…</div></div></div></div>`;
      const list = panel.querySelector('#st-translation-list');
      const definitions = [
        {id: 'libretranslate', name: 'LibreTranslate', needsKey: false, fields: ['url']},
        {id: 'openai', name: 'OpenAI-compatible', needsKey: true, fields: ['url', 'api_key', 'model']},
        {id: 'gemini', name: 'Gemini', needsKey: true, fields: ['url', 'api_key', 'model']},
        {id: 'google', name: 'Google Translate', needsKey: true, fields: ['url', 'api_key']}
      ];
      let states = {};
      try {
        const entries = await Promise.all(definitions.map((definition) => api('/api/admin/subtitles/translation?provider=' + definition.id).catch(() => ({configured: false}))));
        states = Object.fromEntries(definitions.map((definition, index) => [definition.id, entries[index]]));
      } catch (error) { list.innerHTML = errorCard(error.message); return; }
      if (tab !== 'translation') return;
      list.innerHTML = `<div class="soh-stack">${definitions.map((definition) => {
        const info = states[definition.id] || {};
        return `<form class="soh-card" data-tr-form="${definition.id}"><div class="soh-card-head"><div><h3>${escape(definition.name)}</h3></div><div>${info.configured ? badge('ok', 'Configured') : badge('muted', 'Not configured')}</div></div><div class="soh-card-body soh-stack"><div class="soh-form-grid">
          <label class="soh-field"><span>${definition.id === 'libretranslate' ? 'Server URL' : 'Base URL'}</span><input name="url" placeholder="${definition.id === 'libretranslate' ? 'http://libretranslate:5000' : 'https://api vendor endpoint'}" autocomplete="off"></label>
          ${definition.fields.includes('api_key') ? `<label class="soh-field"><span>API key</span><input name="api_key" type="password" autocomplete="off" placeholder="${info.configured ? 'Saved — enter a new key to replace' : 'Paste API key'}"></label>` : ''}
          ${definition.fields.includes('model') ? `<label class="soh-field"><span>Model</span><input name="model" placeholder="${definition.id === 'gemini' ? 'gemini-2.5-flash' : 'gpt-4o-mini'}"></label>` : ''}
        </div><p class="soh-notice" data-st-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Save and verify</button>${info.configured ? `<button type="button" class="text-button" data-tr-clear="${definition.id}">Remove provider</button>` : ''}</div></div></form>`;
      }).join('')}</div>`;
      list.addEventListener('submit', async (event) => {
        const form = event.target.closest('[data-tr-form]');
        if (!form) return;
        event.preventDefault();
        const id = form.dataset.trForm, body = {};
        for (const field of ['url', 'api_key', 'model']) { const input = form.elements[field]; if (input && input.value.trim()) body[field] = input.value.trim(); }
        if (!body.url) { statusLine(form, 'Enter the provider URL first.', false); return; }
        const button = form.querySelector('button[type=submit]'); button.disabled = true;
        try { const result = await api('/api/admin/subtitles/translation/provider/' + id, {method: 'POST', body}); toast(result.message); await renderTranslation(); }
        catch (error) { statusLine(form, error.message, false); button.disabled = false; }
      });
      list.addEventListener('click', async (event) => {
        const clear = event.target.closest('[data-tr-clear]');
        if (!clear) return;
        clear.disabled = true;
        try { const result = await api('/api/admin/subtitles/translation/provider/' + clear.dataset.trClear, {method: 'POST', body: {clear: true}}); toast(result.message); await renderTranslation(); }
        catch (error) { const form = clear.closest('form'); if (form) statusLine(form, error.message, false); clear.disabled = false; }
      });
    }

    root.addEventListener('click', (event) => { if (event.target.closest('[data-st-tab]')) return; }, true);
    await show(tab);
  }

  /* ======================================================================
     5. Metadata & sidecar tools
     ====================================================================== */
  async function metadataToolsView(main, id) {
    main.innerHTML = settingsPage('Metadata & sidecars', 'Automatic import-time metadata, upstream change history, and one-off writes for Calibre, sidecars and EPUB files.', '<div class="soh-console" id="mt-root"><div class="soh-loading-row">Loading metadata tools…</div></div>');
    const root = $('#mt-root');
    let importData = null;
    async function load() {
      try {
        const [meta, refresh] = await Promise.all([api('/api/admin/import-metadata'), api('/api/admin/metadata-refresh')]);
        if (id !== state.renderId) return;
        importData = meta;
        const settings = meta.settings || {};
        const players = meta.players || ['plex', 'emby', 'jellyfin', 'kodi'];
        const sidecarKinds = meta.sidecarKinds || ['nfo', 'plexmatch', 'artwork'];
        const linkModes = meta.linkModes || ['copy', 'hardlink'];
        const changes = refresh.changes || [];
        root.innerHTML = `<div class="soh-stack">
          <div class="soh-card"><div class="soh-card-head"><div><h2>Automatic import metadata</h2><p>What Stories on Hand writes when it imports a new file. Existing files are never changed until you run a tool below.</p></div></div><div class="soh-card-body"><form class="soh-form" id="mt-import-form">
            <div class="soh-check-grid">
              <label class="soh-check"><input type="checkbox" name="ebookTagging" ${settings.ebookTagging ? 'checked' : ''}><span>Write EPUB metadata tags<small>Update title, author and identifiers inside new EPUB files.</small></span></label>
              <label class="soh-check"><input type="checkbox" name="ebookSidecar" ${settings.ebookSidecar !== false ? 'checked' : ''}><span>Write OPF sidecar for books</span></label>
              <label class="soh-check"><input type="checkbox" name="mediaSidecars" ${settings.mediaSidecars ? 'checked' : ''}><span>Write media sidecars<small>NFO, .plexmatch and artwork next to video files.</small></span></label>
              <label class="soh-check"><input type="checkbox" name="artworkDownload" ${settings.artworkDownload ? 'checked' : ''}><span>Download poster and fanart artwork</span></label>
              <label class="soh-check"><input type="checkbox" name="calibreRetag" ${settings.calibreRetag ? 'checked' : ''}><span>Retag existing books through Calibre</span></label>
            </div>
            <div class="soh-field"><span><strong>Media players to notify</strong></span><div class="soh-check-grid">${players.map((player) => `<label class="soh-check"><input type="checkbox" name="player" value="${escape(player)}" ${(settings.players || []).includes(player) ? 'checked' : ''}><span>${escape(player[0].toUpperCase() + player.slice(1))}</span></label>`).join('')}</div></div>
            <div class="soh-field"><span><strong>Sidecar kinds</strong></span><div class="soh-check-grid">${sidecarKinds.map((kind) => `<label class="soh-check"><input type="checkbox" name="sidecarKind" value="${escape(kind)}" ${(settings.sidecarKinds || []).includes(kind) ? 'checked' : ''}><span>${escape(kind)}</span></label>`).join('')}</div></div>
            <div class="soh-form-grid">
              <label class="soh-field"><span><strong>Link mode</strong></span><select name="linkMode">${linkModes.map((mode) => `<option value="${escape(mode)}" ${settings.linkMode === mode ? 'selected' : ''}>${escape(mode)}</option>`).join('')}</select></label>
              <label class="soh-field"><span><strong>File permissions</strong></span><input name="filePermissions" maxlength="8" value="${escape(settings.filePermissions || '')}" placeholder="e.g. 0640"></label>
              <label class="soh-field"><span><strong>File owner UID</strong></span><input name="fileUid" maxlength="12" value="${escape(settings.fileUid || '')}"></label>
              <label class="soh-field"><span><strong>File owner GID</strong></span><input name="fileGid" maxlength="12" value="${escape(settings.fileGid || '')}"></label>
              <label class="soh-field"><span><strong>Calibre server URL</strong></span><input name="calibreServerUrl" value="${escape(settings.calibreServerUrl || '')}" placeholder="http://calibre:8080"></label>
              <label class="soh-field"><span><strong>Calibre token</strong></span><input name="calibreToken" type="password" autocomplete="off" placeholder="${settings.calibreTokenConfigured ? 'Saved — leave blank to keep' : 'Optional'}"></label>
            </div>
            <p class="soh-notice" data-mt-status hidden></p>
            <div class="soh-form-actions"><button type="submit" class="primary">Save import metadata settings</button></div></form></div></div>

          <div class="soh-card"><div class="soh-card-head"><div><h2>Upstream metadata changes</h2><p>Recent title metadata differences detected when refreshing from catalogs.</p></div><div>${refresh.status ? badge('info', typeof refresh.status === 'string' ? refresh.status : (refresh.status.message || refresh.status.state || 'Checked')) : badge('muted', 'No run recorded')}</div></div><div id="mt-changes"></div></div>

          <div class="soh-card"><div class="soh-card-head"><div><h2>Write tools</h2><p>Run a one-off metadata or sidecar write for a stored title. Files are backed up or refused before overwriting.</p></div></div><div class="soh-card-body soh-grid-2">
            <form class="soh-form" id="mt-sidecar-form"><h3>Media sidecars</h3><div class="soh-form-grid"><label class="soh-field"><span><strong>Title ID</strong></span><input name="catalogId" type="number" min="1" required></label><label class="soh-field"><span><strong>Media file path</strong></span><input name="path" required placeholder="/library/video/..."></label></div><div class="soh-field"><span><strong>Kinds</strong></span><div class="soh-tag-list">${['nfo', 'plexmatch', 'artwork'].map((kind) => `<label class="soh-check"><input type="checkbox" name="kind" value="${kind}" ${kind !== 'artwork' ? 'checked' : ''}><span>${kind}</span></label>`).join('')}</div></div><p class="soh-notice" data-mt-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Write sidecars</button></div></form>
            <form class="soh-form" id="mt-ebook-form"><h3>EPUB metadata</h3><div class="soh-form-grid"><label class="soh-field"><span><strong>Title ID</strong></span><input name="catalogId" type="number" min="1" required></label><label class="soh-field"><span><strong>EPUB path</strong></span><input name="path" required placeholder="/library/reading/..."></label></div><label class="soh-check"><input type="checkbox" name="writeSidecar" checked><span>Write an OPF sidecar next to the EPUB</span></label><p class="soh-notice" data-mt-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Write EPUB metadata</button></div></form>
            <form class="soh-form" id="mt-calibre-form" style="grid-column:1/-1"><h3>Calibre write-back</h3><div class="soh-form-grid"><label class="soh-field"><span><strong>Title ID</strong></span><input name="catalogId" type="number" min="1" required></label><label class="soh-field"><span><strong>Calibre book ID</strong></span><input name="calibreId" type="number" min="1" required></label><label class="soh-field"><span><strong>Calibre server URL</strong></span><input name="serverUrl" value="${escape(settings.calibreServerUrl || '')}" placeholder="http://calibre:8080" required></label><label class="soh-field"><span><strong>Calibre token</strong></span><input name="token" type="password" autocomplete="off" placeholder="Optional — uses the saved token when blank"></label></div><p class="soh-notice" data-mt-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Push metadata to Calibre</button></div></form>
          </div></div>
        </div>`;

        const changesTable = dataTable(root.querySelector('#mt-changes'), {
          columns: [
            {key: 'detectedAt', label: 'Detected', value: (row) => fmtTime(row.detectedAt)},
            {key: 'title', label: 'Title', html: (row) => `<span class="soh-main">${escape(row.title || 'Title #' + row.catalogId)}</span><span class="soh-sub">${escape(row.provider || '')} · ${escape(row.kind || '')}</span>`},
            {key: 'changedFields', label: 'Changed fields', sortValue: (row) => (row.changedFields || []).join(' '), html: (row) => `<div class="soh-tag-list">${(row.changedFields || []).map((field) => `<span class="soh-badge soh-badge-plain soh-badge-muted">${escape(field)}</span>`).join('') || '—'}</div>`}
          ],
          rowKey: (row) => row.id,
          search: (row) => `${row.title} ${row.provider} ${(row.changedFields || []).join(' ')}`,
          pageSize: 8,
          emptyTitle: 'No metadata changes recorded',
          emptyText: 'Metadata refresh runs in the background and records field changes here.'
        });
        changesTable.setRows(changes);

        const importForm = root.querySelector('#mt-import-form');
        importForm.addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          const payload = {
            ebookTagging: form.elements.ebookTagging.checked,
            ebookSidecar: form.elements.ebookSidecar.checked,
            mediaSidecars: form.elements.mediaSidecars.checked,
            artworkDownload: form.elements.artworkDownload.checked,
            calibreRetag: form.elements.calibreRetag.checked,
            players: [...form.querySelectorAll('input[name=player]:checked')].map((input) => input.value),
            sidecarKinds: [...form.querySelectorAll('input[name=sidecarKind]:checked')].map((input) => input.value),
            linkMode: form.elements.linkMode.value,
            filePermissions: form.elements.filePermissions.value.trim(),
            fileUid: form.elements.fileUid.value.trim(),
            fileGid: form.elements.fileGid.value.trim(),
            calibreServerUrl: form.elements.calibreServerUrl.value.trim(),
            calibreToken: form.elements.calibreToken.value.trim()
          };
          const button = form.querySelector('button[type=submit]'); button.disabled = true;
          try { const result = await api('/api/admin/import-metadata', {method: 'POST', body: {settings: payload}}); toast(result.message); statusLine(form, result.message); await load(); }
          catch (error) { statusLine(form, error.message, false); button.disabled = false; }
        });
        root.querySelector('#mt-sidecar-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          const kinds = [...form.querySelectorAll('input[name=kind]:checked')].map((input) => input.value);
          if (!kinds.length) { statusLine(form, 'Choose at least one sidecar kind.', false); return; }
          try { const result = await api('/api/admin/media/sidecars', {method: 'POST', body: {catalogId: Number(form.elements.catalogId.value), path: form.elements.path.value.trim(), kinds}}); toast('Sidecars written.'); statusLine(form, 'Sidecars written: ' + JSON.stringify(result)); }
          catch (error) { statusLine(form, error.message, false); }
        });
        root.querySelector('#mt-ebook-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          try { const result = await api('/api/admin/ebooks/metadata', {method: 'POST', body: {catalogId: Number(form.elements.catalogId.value), path: form.elements.path.value.trim(), writeSidecar: form.elements.writeSidecar.checked}}); toast('EPUB metadata written.'); statusLine(form, 'EPUB metadata written: ' + JSON.stringify(result)); }
          catch (error) { statusLine(form, error.message, false); }
        });
        root.querySelector('#mt-calibre-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          const body = {catalogId: Number(form.elements.catalogId.value), calibreId: Number(form.elements.calibreId.value), serverUrl: form.elements.serverUrl.value.trim()};
          if (form.elements.token.value.trim()) body.token = form.elements.token.value.trim();
          try { const result = await api('/api/admin/calibre/write-back', {method: 'POST', body}); toast(result.message || 'Calibre write-back finished.'); statusLine(form, result.message || 'Calibre write-back finished.'); }
          catch (error) { statusLine(form, error.message, false); }
        });
      } catch (error) {
        if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-mt-retry');
      }
    }
    function statusLine(form, message, ok = true) { const el = form.querySelector('[data-mt-status]'); if (el) { el.textContent = message; el.className = 'soh-notice' + (ok ? '' : ' soh-notice-warn'); el.hidden = !message; } }
    root.addEventListener('click', (event) => { if (event.target.closest('[data-mt-retry]')) load(); });
    await load();
  }

  /* ======================================================================
     6. Library maintenance (unmapped files, bulk rename)
     ====================================================================== */
  async function libraryMaintenanceView(main, id) {
    main.innerHTML = settingsPage('Library maintenance', 'Match or clean up files that are not linked to a title, and run reviewed bulk renames.', '<div class="soh-console" id="lm-root"><div class="soh-loading-row">Scanning library files…</div></div>');
    const root = $('#lm-root');
    async function loadUnmapped() {
      const data = await api('/api/admin/library/unmapped');
      if (id !== state.renderId) return;
      const items = data.items || [];
      root.innerHTML = `<div class="soh-stack">
        <div class="soh-card"><div class="soh-card-head"><div><h2>Unmapped library files</h2><p>Files present in a library folder that are not tracked by inventory, an import job or a reviewed match (${Number(data.total || items.length)}).</p></div><button type="button" class="secondary" id="lm-refresh">Rescan</button></div><div class="soh-card-body soh-stack"><div class="soh-toolbar">${searchBox('lm-search', 'Search paths')}<span class="soh-spacer"></span></div><div id="lm-unmapped-table"></div><p class="soh-notice" data-lm-status hidden></p></div></div>
        <div class="soh-card"><div class="soh-card-head"><div><h2>Bulk rename</h2><p>Preview a rename batch before any file moves. Each line is <code>source path =&gt; target path</code>; paths must be inside an approved library folder.</p></div></div><div class="soh-card-body"><form class="soh-form" id="lm-rename-form">
          <label class="soh-field"><span><strong>Rename pairs</strong></span><textarea name="pairs" rows="5" placeholder="/library/video/Old Name.mkv =&gt; /library/video/New Name.mkv"></textarea></label>
          <div class="soh-form-grid"><label class="soh-field"><span><strong>Mode</strong></span><select name="mode">${[['move', 'Move (default)'], ['copy', 'Copy'], ['hardlink', 'Hard link']].map(([value, label]) => `<option value="${value}">${label}</option>`).join('')}</select></label><label class="soh-field"><span><strong>File permissions (octal)</strong></span><input name="modeBits" placeholder="e.g. 0640" maxlength="6"></label></div>
          <div class="soh-form-actions"><button type="button" class="secondary" id="lm-rename-preview">Preview rename</button><button type="submit" class="primary">Apply rename…</button></div>
          <p class="soh-notice" data-lm-rename-status hidden></p><div id="lm-rename-result"></div></form></div></div>
      </div>`;
      const table = dataTable(root.querySelector('#lm-unmapped-table'), {
        columns: [
          {key: 'path', label: 'File', html: (row) => `<span class="soh-main soh-mono">${escape(row.path)}</span><span class="soh-sub">${escape(row.folder || '')}</span>`},
          {key: 'extension', label: 'Type', value: (row) => '.' + (row.extension || '?')},
          {key: 'bytes', label: 'Size', value: (row) => fmtBytes(row.bytes)},
          {key: 'actions', label: '', sortable: false, className: 'soh-actions', html: (row) => `<button type="button" class="secondary" data-lm-match="${escape(row.path)}">Match to title…</button><button type="button" class="secondary" data-lm-add="${escape(row.path)}">Add missing</button><button type="button" class="danger" data-lm-delete="${escape(row.path)}">Delete</button>`}
        ],
        rowKey: (row) => row.path,
        search: (row) => `${row.path} ${row.folder} ${row.extension}`,
        pageSize: 12,
        emptyTitle: 'Every file is mapped',
        emptyText: 'No untracked files were found in the library folders.'
      });
      table.setRows(items);
      wireToolbar(root, table, {search: ['lm-search']});
      root.querySelector('#lm-refresh').addEventListener('click', () => loadUnmapped());

      const setStatus = (node, message, ok = true) => { const el = node.querySelector('[data-lm-status]'); if (el) { el.textContent = message; el.className = 'soh-notice' + (ok ? '' : ' soh-notice-warn'); el.hidden = !message; } };
      root.querySelector('#lm-unmapped-table').addEventListener('click', (event) => {
        const match = event.target.closest('[data-lm-match]');
        if (match) {
          openConsoleDialog({
            title: 'Match file to a title',
            description: match.dataset.lmMatch,
            submitLabel: 'Match file',
            body: '<label class="soh-field"><span><strong>Title ID (catalogId)</strong></span><input name="catalogId" type="number" min="1" required></label>',
            onSubmit: async ({form, dialog}) => { const result = await api('/api/admin/library/unmapped/match', {method: 'POST', body: {path: match.dataset.lmMatch, catalogId: Number(form.elements.catalogId.value)}}); dialog.close(); toast(result.message); await loadUnmapped(); }
          });
          return;
        }
        const add = event.target.closest('[data-lm-add]');
        if (add) {
          add.disabled = true;
          api('/api/admin/library/unmapped/add-missing', {method: 'POST', body: {path: add.dataset.lmAdd}})
            .then(async (result) => { toast(result.message || 'Added a local title for this file.'); await loadUnmapped(); })
            .catch((error) => { toast(error.message); add.disabled = false; });
          return;
        }
        const del = event.target.closest('[data-lm-delete]');
        if (del) {
          confirmConsole({
            title: 'Delete unmapped file?',
            description: del.dataset.lmDelete,
            confirmLabel: 'Delete file',
            danger: true,
            run: async () => { const result = await api('/api/admin/library/unmapped/delete', {method: 'POST', body: {path: del.dataset.lmDelete}}); toast(result.message); await loadUnmapped(); }
          });
        }
      });

      function renamePayload(form) {
        const pairs = form.elements.pairs.value.split('\n').map((line) => line.trim()).filter(Boolean).map((line) => {
          const parts = line.split(/\s*=>\s*/);
          if (parts.length !== 2 || !parts[0] || !parts[1]) throw new Error('Each rename line must look like: source path => target path');
          return {source: parts[0].trim(), target: parts[1].trim()};
        });
        if (!pairs.length) throw new Error('Enter at least one rename pair.');
        const options = {mode: form.elements.mode.value};
        const bits = form.elements.modeBits.value.trim().replace(/^0o/i, '');
        if (bits) { if (!/^[0-7]{3,4}$/.test(bits)) throw new Error('Enter permissions as octal digits such as 0640.'); options.modeBits = parseInt(bits, 8); }
        return {items: pairs, options};
      }
      function paintRenameRows(node, rows) {
        const box = node.querySelector('#lm-rename-result');
        if (!rows.length) { box.innerHTML = '<div class="soh-empty"><strong>No changes</strong><p>These paths already match their targets.</p></div>'; return; }
        box.innerHTML = `<div class="soh-table-wrap"><table class="soh-table"><thead><tr><th>Source</th><th>Target</th><th>State</th><th>Message</th></tr></thead><tbody>${rows.map((row) => `<tr><td class="soh-mono">${escape(row.source)}</td><td class="soh-mono">${escape(row.target)}</td><td>${badge(row.state === 'renamed' || row.state === 'ok' || row.state === 'planned' ? 'info' : (row.state === 'failed' || row.state === 'error' ? 'danger' : 'muted'), row.state || '')}</td><td>${escape(row.message || '')}</td></tr>`).join('')}</tbody></table></div>`;
      }
      const renameForm = root.querySelector('#lm-rename-form');
      const setRenameStatus = (message, ok = true) => { const el = renameForm.querySelector('[data-lm-rename-status]'); if (el) { el.textContent = message; el.className = 'soh-notice' + (ok ? '' : ' soh-notice-warn'); el.hidden = !message; } };
      root.querySelector('#lm-rename-preview').addEventListener('click', async () => {
        try { const payload = renamePayload(renameForm); const result = await api('/api/admin/library/rename/preview', {method: 'POST', body: payload}); paintRenameRows(root, result.items || []); setRenameStatus(result.message || 'Preview only. No files were renamed.'); }
        catch (error) { setRenameStatus(error.message, false); }
      });
      renameForm.addEventListener('submit', async (event) => {
        event.preventDefault();
        let payload;
        try { payload = renamePayload(renameForm); } catch (error) { setRenameStatus(error.message, false); return; }
        confirmConsole({
          title: 'Apply bulk rename?',
          description: `${payload.items.length} file(s) will be renamed using ${payload.options.mode}. Files are verified before the source is removed.`,
          confirmLabel: 'Apply rename',
          danger: true,
          run: async () => {
            try { const result = await api('/api/admin/library/rename/apply', {method: 'POST', body: payload}); toast(result.message || 'Bulk rename finished.'); setRenameStatus(result.message || 'Bulk rename finished.'); paintRenameRows(root, result.items || []); }
            catch (error) { setRenameStatus(error.message, false); throw error; }
          }
        });
      });
    }
    try { await loadUnmapped(); }
    catch (error) { if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-lm-retry'); }
    root.addEventListener('click', (event) => { if (event.target.closest('[data-lm-retry]')) loadUnmapped().catch((error) => { root.innerHTML = errorCard(error.message, 'data-lm-retry'); }); });
  }

  /* ======================================================================
     7. Automation & monitoring
     ====================================================================== */
  async function automationView(main, id) {
    main.innerHTML = settingsPage('Automation & monitoring', 'Monitor policies, collection auto-add, list exclusions and bulk release grabs.', '<div class="soh-console" id="au-root"><div class="soh-loading-row">Loading automation controls…</div></div>');
    const root = $('#au-root');
    async function load() {
      try {
        const [autoAdd, exclusions, engine] = await Promise.all([
          api('/api/admin/collections/auto-add').catch(() => ({enabled: false})),
          api('/api/admin/lists/exclusions').catch(() => ({items: []})),
          api('/api/admin/engine').catch(() => null)
        ]);
        if (id !== state.renderId) return;
        const items = exclusions.items || [];
        root.innerHTML = `<div class="soh-stack">
          <div class="soh-grid-2">
            <div class="soh-card"><div class="soh-card-head"><div><h2>New episode &amp; chapter refresh</h2><p>Apply the stored monitor-new rule across every monitored title and schedule newly discovered units.</p></div></div><div class="soh-card-body soh-stack"><p class="soh-muted">Runs automatically in the background. Use this to run it immediately after adding a series or changing a policy.</p><div class="soh-form-actions" style="justify-content:flex-start"><button type="button" class="secondary" id="au-monitor-refresh">Check monitored titles now</button></div><p class="soh-notice" id="au-monitor-status" hidden></p></div></div>
            <div class="soh-card"><div class="soh-card-head"><div><h2>Automatic collection requests</h2><p>When a monitored series or author gains a new title, add it as a request automatically.</p></div><div>${autoAdd.enabled ? badge('ok', 'On') : badge('muted', 'Off')}</div></div><div class="soh-card-body"><form class="soh-form" id="au-auto-add-form"><label class="soh-check"><input type="checkbox" name="enabled" ${autoAdd.enabled ? 'checked' : ''}><span>Request newly discovered collection members<small>Off by default. Quotas, approvals and duplicate checks still apply.</small></span></label><div class="soh-form-actions" style="justify-content:flex-start"><button type="submit" class="secondary">Save collection auto-add</button></div></form></div></div>
          </div>

          <div class="soh-card"><div class="soh-card-head"><div><h2>Per-title monitor policy</h2><p>Read or change how one title is monitored, and what happens when new episodes or chapters appear.</p></div></div><div class="soh-card-body soh-stack"><form class="soh-form" id="au-monitor-form"><div class="soh-form-grid">
            <label class="soh-field"><span><strong>Title ID</strong></span><input name="catalogId" type="number" min="1" required></label>
            <label class="soh-field"><span><strong>Policy</strong></span><select name="policy">${[['', 'Keep current'], ['all', 'All'], ['future', 'Future'], ['missing', 'Missing'], ['existing', 'Existing'], ['recent', 'Recent'], ['pilot', 'Pilot'], ['first', 'First'], ['last', 'Last'], ['none', 'None']].map(([value, label]) => `<option value="${value}">${label}</option>`).join('')}</select></label>
            <label class="soh-field"><span><strong>When new episodes / chapters appear</strong></span><select name="monitorNew"><option value="none">None</option><option value="new">New</option><option value="all">All</option></select></label>
          </div><div class="soh-form-actions"><button type="button" class="secondary" id="au-monitor-load">Load current policy</button><button type="submit" class="primary">Save monitor policy</button></div><p class="soh-notice" data-au-status hidden></p></form></div></div>

          <div class="soh-card"><div class="soh-card-head"><div><h2>Bulk release grab</h2><p>Grab several already-found releases at once. Add one line per item: <code>jobId =&gt; releaseId</code>.</p></div></div><div class="soh-card-body soh-stack"><form class="soh-form" id="au-bulk-grab-form"><label class="soh-field"><span><strong>Selections</strong></span><textarea name="selections" rows="4" placeholder="1234 =&gt; 5678"></textarea></label><label class="soh-check"><input type="checkbox" name="replace"><span>Replace active downloads<small>Only use when you intentionally replace a download already in progress.</small></span></label><p class="soh-notice" data-au-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Grab selected releases</button></div></form></div></div>

          <div class="soh-card"><div class="soh-card-head"><div><h2>Import list exclusions</h2><p>Items that list sync must skip. Removing an exclusion lets the list request the item again.</p></div></div><div class="soh-card-body soh-stack"><div id="au-exclusion-table"></div><form class="soh-form" id="au-exclusion-form"><h3>Add an exclusion</h3><div class="soh-form-grid">
            <label class="soh-field"><span><strong>Source</strong></span><select name="source"><option value="trakt">Trakt</option><option value="imdb">IMDb</option><option value="tmdb">TMDB</option><option value="hardcover">Hardcover</option></select></label>
            <label class="soh-field"><span><strong>List identifier</strong></span><input name="identifier" required placeholder="someone/watchlist"></label>
            <label class="soh-field"><span><strong>Media type</strong></span><select name="media">${['movie', 'show', 'book'].map((value) => `<option value="${value}">${value}</option>`).join('')}</select></label>
            <label class="soh-field"><span><strong>Item ID</strong></span><input name="externalId" required placeholder="TMDB / IMDb / Trakt / Hardcover ID"></label>
            <label class="soh-field"><span><strong>Title (optional)</strong></span><input name="title" maxlength="200"></label>
          </div><p class="soh-notice" data-au-status hidden></p><div class="soh-form-actions"><button type="submit" class="secondary">Add exclusion</button></div></form></div></div>
        </div>`;
        const table = dataTable(root.querySelector('#au-exclusion-table'), {
          columns: [
            {key: 'title', label: 'Title', html: (row) => `<span class="soh-main">${escape(row.title || 'Untitled')}</span><span class="soh-sub">${escape(row.externalId)} · ${escape(row.source)}</span>`},
            {key: 'identifier', label: 'List', html: (row) => `<code>${escape(row.identifier)}</code>`},
            {key: 'media', label: 'Type', value: (row) => row.media},
            {key: 'actions', label: '', sortable: false, className: 'soh-actions', html: (row) => `<button type="button" class="danger" data-au-exclusion-delete="${Number(row.id)}">Remove</button>`}
          ],
          rowKey: (row) => row.id,
          search: (row) => `${row.title} ${row.identifier} ${row.media} ${row.source} ${row.externalId}`,
          pageSize: 8,
          emptyTitle: 'No list exclusions',
          emptyText: 'Every item a synced list returns is eligible to become a request.'
        });
        table.setRows(items);
        const auStatus = (node, message, ok = true) => { const el = node.querySelector('[data-au-status]'); if (el) { el.textContent = message; el.className = 'soh-notice' + (ok ? '' : ' soh-notice-warn'); el.hidden = !message; } };
        root.querySelector('#au-monitor-refresh').addEventListener('click', async (event) => {
          event.target.disabled = true;
          try { const result = await api('/api/admin/monitor/refresh', {method: 'POST', body: {}}); const slot = root.querySelector('#au-monitor-status'); slot.hidden = false; slot.textContent = result.message || 'Done.'; toast(result.message); }
          catch (error) { const slot = root.querySelector('#au-monitor-status'); slot.hidden = false; slot.className = 'soh-notice soh-notice-warn'; slot.textContent = error.message; }
          finally { event.target.disabled = false; }
        });
        root.querySelector('#au-auto-add-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          try { const result = await api('/api/admin/collections/auto-add', {method: 'POST', body: {enabled: event.target.elements.enabled.checked}}); toast(result.message); await load(); }
          catch (error) { toast(error.message); }
        });
        const monitorForm = root.querySelector('#au-monitor-form');
        root.querySelector('#au-monitor-load').addEventListener('click', async () => {
          const raw = monitorForm.elements.catalogId.value.trim();
          if (!raw) { auStatus(monitorForm, 'Enter a title ID first.', false); return; }
          try { const data = await api('/api/admin/titles/' + encodeURIComponent(raw) + '/monitor'); monitorForm.elements.policy.value = data.policy || ''; monitorForm.elements.monitorNew.value = data.monitorNew || 'none'; auStatus(monitorForm, data.policy ? `Current policy: ${data.policy} · new items: ${data.monitorNew || 'none'}` : 'No monitor policy is stored for this title yet.'); }
          catch (error) { auStatus(monitorForm, error.message, false); }
        });
        monitorForm.addEventListener('submit', async (event) => {
          event.preventDefault();
          const raw = monitorForm.elements.catalogId.value.trim();
          if (!raw) { auStatus(monitorForm, 'Enter a title ID.', false); return; }
          const policy = monitorForm.elements.policy.value;
          const body = {monitorNew: monitorForm.elements.monitorNew.value};
          if (policy) body.policy = policy;
          try { const result = await api('/api/admin/titles/' + encodeURIComponent(raw) + '/monitor', {method: 'POST', body}); toast(result.message); auStatus(monitorForm, result.message + ` (${result.policy} · ${result.monitorNew})`); }
          catch (error) { auStatus(monitorForm, error.message, false); }
        });
        root.querySelector('#au-bulk-grab-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          let selections;
          try {
            selections = form.elements.selections.value.split('\n').map((line) => line.trim()).filter(Boolean).map((line) => {
              const parts = line.split(/\s*=>\s*/);
              if (parts.length !== 2 || !/^\d+$/.test(parts[0]) || !/^\d+$/.test(parts[1])) throw new Error('Each line must look like: jobId => releaseId');
              return {jobId: Number(parts[0]), releaseId: Number(parts[1])};
            });
            if (!selections.length) throw new Error('Add at least one jobId => releaseId selection.');
          } catch (error) { auStatus(form, error.message, false); return; }
          try { const result = await api('/api/admin/releases/bulk-grab', {method: 'POST', body: {selections, replace: form.elements.replace.checked}}); toast(result.message || 'Releases grabbed.'); auStatus(form, result.message || 'Releases grabbed.'); }
          catch (error) { auStatus(form, error.message, false); }
        });
        root.querySelector('#au-exclusion-form').addEventListener('submit', async (event) => {
          event.preventDefault();
          const form = event.target;
          const body = {source: form.elements.source.value, identifier: form.elements.identifier.value.trim(), media: form.elements.media.value, externalId: form.elements.externalId.value.trim(), title: form.elements.title.value.trim()};
          try { const result = await api('/api/admin/lists/exclusions', {method: 'POST', body}); toast(result.message || 'Exclusion added.'); await load(); }
          catch (error) { auStatus(form, error.message, false); }
        });
        root.querySelector('#au-exclusion-table').addEventListener('click', (event) => {
          const del = event.target.closest('[data-au-exclusion-delete]');
          if (!del) return;
          confirmConsole({
            title: 'Remove list exclusion?',
            description: 'The next list sync may request this item again.',
            confirmLabel: 'Remove exclusion',
            danger: true,
            run: async () => { const result = await api('/api/admin/lists/exclusions/' + del.dataset.auExclusionDelete, {method: 'DELETE', body: {}}); toast(result.message || 'Exclusion removed.'); await load(); }
          });
        });
      } catch (error) {
        if (id === state.renderId) root.innerHTML = errorCard(error.message, 'data-au-retry');
      }
    }
    root.addEventListener('click', (event) => { if (event.target.closest('[data-au-retry]')) load(); });
    await load();
  }

  /* ---- View registration -------------------------------------------------- */
  const VIEWS = {
    'metadata-profiles': metadataProfilesView,
    'webhooks': webhooksView,
    'indexers': indexersView,
    'subtitle-tools': subtitleToolsView,
    'metadata-tools': metadataToolsView,
    'library-maintenance': libraryMaintenanceView,
    'automation': automationView
  };
  window.SOH_CONSOLE_VIEWS = Object.keys(VIEWS);
  const baseRender = window.render;
  window.render = async function consoleRender() {
    if (!VIEWS[state.view]) return baseRender();
    if (!isAdmin()) { navigate('settings', {replace: true}); return; }
    clearTimeout(state.requestTimer);
    const id = ++state.renderId;
    try {
      const media = await api('/api/media-types');
      if (id !== state.renderId) return;
      state.visibleMediaKinds = media.visibleKinds;
      renderNavigation();
    } catch (error) {
      if (id === state.renderId) sectionError($('#main'), error);
      return;
    }
    await VIEWS[state.view]($('#main'), id);
  };
})();
