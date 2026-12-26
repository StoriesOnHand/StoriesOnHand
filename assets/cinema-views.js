'use strict';
/* Calendar, Wanted (Missing / Cutoff Unmet) and Backups views, rendered in the app shell. */
(() => {
  const svg = (body) => `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${body}</svg>`;
  const glyphs = {
    calendar: svg('<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/>'),
    wanted: svg('<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/>'),
    lists: svg('<path d="M8 6h13M8 12h13M8 18h13"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/>'),
    backups: svg('<path d="M4 7c0-2 4-3 8-3s8 1 8 3-4 3-8 3-8-1-8-3z"/><path d="M4 7v10c0 2 4 3 8 3s8-1 8-3V7M4 12c0 2 4 3 8 3s8-1 8-3"/>'),
    'library-tools': svg('<path d="M3 7h7l2 2h9v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M8 14h8M12 12v4"/>'),
  };
  const fmtDay = (iso) => new Date(iso + 'T12:00:00').toLocaleDateString(undefined, {weekday: 'long', month: 'short', day: 'numeric'});
  const today = () => { const d = new Date(); return `${d.getFullYear()}-${String(d.getMonth()+1).padStart(2,'0')}-${String(d.getDate()).padStart(2,'0')}`; };
  const shift = (iso, days) => { const d = new Date(iso + 'T12:00:00Z'); d.setUTCDate(d.getUTCDate() + days); return d.toISOString().slice(0, 10); };
  const cover = (url, kind) => (typeof url === 'string' && (/^https:\/\//.test(url) || /^\/api\/catalog\/\d+\/cover$/.test(url)))
    ? `<img src="${escape(url)}" alt="" loading="lazy" referrerpolicy="no-referrer">` : icon(kind === 'anime' ? 'spark' : kind);
  const statusPill = {available: ['available', 'Available'], requested: ['requested', 'Requested'], monitored: ['partial', 'Monitored'], unreleased: ['pending', 'Unreleased'], released: ['requested', 'Released'], downloaded: ['available', 'Downloaded'], missing: ['downloading', 'Missing'], upcoming: ['requested', 'Upcoming']};
  const releaseNote = release => releaseLine(release);
  const shiftMonth = (iso, delta) => { const d = new Date(iso + 'T12:00:00Z'); const day = Number(iso.slice(8, 10)); d.setUTCDate(1); d.setUTCMonth(d.getUTCMonth() + delta); const last = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 0)).getUTCDate(); d.setUTCDate(Math.min(day, last)); return d.toISOString().slice(0, 10); };
  const weekStart = (iso) => shift(iso, -new Date(iso + 'T12:00:00Z').getUTCDay());
  const monthLabel = (iso) => new Date(iso + 'T12:00:00Z').toLocaleDateString(undefined, {timeZone:'UTC', month: 'long', year: 'numeric'});
  const pill = (kind, label) => `<span class="cine-pill cine-pill-${kind}"><span class="cine-dot" aria-hidden="true"></span>${escape(label)}</span>`;
  const can = (capability) => typeof canManage === 'function' ? canManage(capability) : !!state.user?.admin;
  const ui = {calendarStart: null, calendarMode: 'month', calendarFilter: 'tracked', calendarScope: 'mine', calendarKind: '', calendarDay: null, wantedTab: 'missing', wantedKind: '', selected: new Set()};

  function markReadOnly(section) {
    section.insertAdjacentHTML('afterbegin','<p class="notice">Read-only demo. No lists are synced and no backups are created.</p>');
    section.querySelectorAll('input,select,button').forEach(control=>{control.disabled=true;});
    section.querySelectorAll('a[download]').forEach(link=>{link.removeAttribute('href');link.setAttribute('aria-disabled','true');});
  }
  window.addEventListener('storiesonhand:account-changed',()=>{ui.selected.clear();ui.calendarStart=null;ui.calendarMode='month';ui.calendarFilter='tracked';ui.calendarScope='mine';ui.calendarKind='';ui.calendarDay=null;ui.wantedTab='missing';ui.wantedKind='';});

  /* ---------------- Calendar ---------------- */
  function calendarEventRow(entry) {
    const [kind, label] = entry.state === 'unknown' ? ['pending','Waiting for date'] : statusPill[entry.state] || ['requested', entry.state || 'Upcoming'];
    const secondary = [
      entry.premiere && entry.season != null ? `Season ${entry.season} premiere` : (entry.unit && !entry.premiere ? entry.unit : ''),
      entry.episodeTitle,
      entry.releaseType === 'physical' ? 'Physical (DVD / Blu-ray)' : entry.releaseType === 'streaming' ? 'Streaming' : '',
      entry.country, entry.kind === 'movie' ? entry.date : '',
      entry.postponedFrom ? `Postponed from ${entry.postponedFrom}` : '',
      entry.releaseSummary && entry.state !== 'available' ? entry.releaseSummary : '',
    ].filter(Boolean).join(' · ');
    return `<button type="button" class="cine-agenda-row" data-title="${Number(entry.catalogId)}"><span class="cine-agenda-cover">${cover(entry.cover, entry.kind)}</span>
      <span class="cine-agenda-copy"><strong>${escape(entry.title)}</strong><small>${escape(secondary || labels[entry.kind] || '')}</small></span>${pill(kind, label)}</button>`;
  }
  function calendarChip(entry) {
    const cls = `cal-chip cal-chip-${escape(entry.state || 'released')}`;
    const title = `${escape(entry.title)} · ${escape(statusPill[entry.state]?.[1] || entry.state || '')} · ${escape(entry.date || '')}`;
    const inner = `<span class="cal-chip-dot" aria-hidden="true"></span><span class="cal-chip-text">${escape(entry.title)}</span>`;
    /* Phones/tablets: the day cell is the tap target (>=44 px tall) and the
       agenda below lists the day's titles, so the tiny grid chips are
       indicators only — not sub-44 px buttons. */
    if (window.matchMedia('(max-width: 900px)').matches) return `<span class="${cls}" title="${title}">${inner}</span>`;
    return `<button type="button" class="${cls}" data-title="${Number(entry.catalogId)}" title="${title}">${inner}</button>`;
  }
  async function calendarView(main, id) {
    ui.calendarStart = ui.calendarStart || today();
    const mode = ui.calendarMode === 'week' ? 'week' : 'month';
    const anchor = ui.calendarStart;
    let start, end;
    if (mode === 'week') { start = weekStart(anchor); end = shift(start, 6); }
    else { const first = anchor.slice(0, 8) + '01'; start = shift(first, -new Date(first + 'T12:00:00Z').getUTCDay()); end = shift(start, 41); }
    const kinds = ['movie', 'tv', 'anime', 'book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon'].filter((kind) => availableKinds().includes(kind));
    main.innerHTML = intro('Calendar', 'Upcoming and recent movie releases and episode air dates from metadata, for the titles you requested or monitor. Month and week views, filterable by media type; an API-key iCal feed is available at /calendar.ics.') + `
      <div class="cine-toolbar cal-toolbar">
        <div class="cine-segment" role="group" aria-label="Move through dates">
          <button type="button" data-cal-move="prev" aria-label="Previous ${mode}">‹</button><button type="button" data-cal-move="today">Today</button><button type="button" data-cal-move="next" aria-label="Next ${mode}">›</button>
        </div>
        <div class="cine-segment" role="group" aria-label="Calendar range">
          <button type="button" data-cal-mode="month" aria-pressed="${mode === 'month'}">Month</button><button type="button" data-cal-mode="week" aria-pressed="${mode === 'week'}">Week</button>
        </div>
        <span class="cine-toolbar-label" id="cal-range"></span>
        <label class="cine-inline-select">Type<select id="cal-kind"><option value="">All types</option>${kinds.map((kind) => `<option value="${kind}">${escape(labels[kind])}</option>`).join('')}</select></label>
        <label class="cine-inline-select">Show<select id="cal-filter">
          <option value="tracked">Requested &amp; monitored</option>
          <option value="requested">Requested</option>
          <option value="monitored">Monitored</option>
          <option value="all">All titles</option>
        </select></label>
        ${can('requests.view') ? `<label class="cine-inline-select">Whose<select id="cal-scope"><option value="mine">My requests</option><option value="all">Everyone</option></select></label>` : ''}
      </div><div id="cal-body" class="cal-view" aria-live="polite"><div class="skeleton cine-skeleton-row"></div><div class="skeleton cine-skeleton-row"></div></div>`;
    if ($('#cal-scope')) $('#cal-scope').value = ui.calendarScope;
    if ($('#cal-kind')) $('#cal-kind').value = ui.calendarKind;
    if ($('#cal-filter')) $('#cal-filter').value = ui.calendarFilter;
    try {
      const query = new URLSearchParams({start, end, scope: ui.calendarScope});
      if (ui.calendarKind) query.set('kind', ui.calendarKind);
      if (ui.calendarFilter) query.set('filter', ui.calendarFilter);
      else query.set('filter', 'all');
      const data = await api('/api/calendar?' + query);
      if (id !== state.renderId) return;
      $('#cal-range').textContent = mode === 'week' ? `${fmtDay(data.start)} – ${fmtDay(data.end)}` : monthLabel(anchor);
      const byDay = new Map();
      ui.calendarEntries = new Map();
      for (const entry of data.items) { if (!byDay.has(entry.date)) byDay.set(entry.date, []); byDay.get(entry.date).push(entry); if (!ui.calendarEntries.has(Number(entry.catalogId))) ui.calendarEntries.set(Number(entry.catalogId), entry); }
      const dayKeys = [...Array(Number(data.days)).keys()].map((i) => shift(data.start, i));
      const anchorMonth = anchor.slice(0, 7);
      const firstOfMonth = dayKeys.find((day) => day.slice(0, 7) === anchorMonth) || dayKeys[0];
      const selectedDay = ui.calendarDay && dayKeys.includes(ui.calendarDay) ? ui.calendarDay
        : mode === 'week' ? (dayKeys.includes(today()) ? today() : anchor)
        : (dayKeys.includes(today()) && today().slice(0, 7) === anchorMonth ? today() : firstOfMonth);
      const weekdayNames = dayKeys.slice(0, 7).map((day) => new Date(day + 'T12:00:00Z').toLocaleDateString(undefined, {timeZone:'UTC', weekday: 'short'}));
      const cells = dayKeys.map((day) => {
        const entries = byDay.get(day) || [];
        const limit = mode === 'month' ? 3 : 50;
        const shown = entries.slice(0, limit);
        const more = entries.length - shown.length;
        return `<div class="cal-cell${day === today() ? ' is-today' : ''}${day === selectedDay ? ' is-selected' : ''}${mode === 'month' && day.slice(0, 7) !== anchorMonth ? ' is-outside' : ''}" role="gridcell" aria-selected="${day === selectedDay}" tabindex="0" data-cal-day="${day}" aria-label="${escape(fmtDay(day))}: ${entries.length} item${entries.length === 1 ? '' : 's'}">
          <span class="cal-daynum">${Number(day.slice(8, 10))}${day === today() ? '<em>Today</em>' : ''}</span>
          <span class="cal-chips">${shown.map(calendarChip).join('')}${more > 0 ? `<span class="cal-more">+${more} more</span>` : ''}</span>
        </div>`;
      });
      // ARIA grids require rows between the grid and its columnheader/gridcell
      // descendants; each week is one role="row" container (CSS lays out the 7
      // cells per row).
      const weekRows = [];
      for (let i = 0; i < cells.length; i += 7) weekRows.push(`<div class="cal-row" role="row">${cells.slice(i, i + 7).join('')}</div>`);
      const selectedEntries = byDay.get(selectedDay) || [];
      $('#cal-body').innerHTML = `
        <div class="cal-grid cal-grid-${mode}" role="grid" aria-label="Release calendar">
          <div class="cal-row cal-row-head" role="row">${weekdayNames.map((name) => `<div class="cal-head" role="columnheader">${escape(name)}</div>`).join('')}</div>
          ${weekRows.join('')}
        </div>
        <section class="cal-agenda">
          <h2><span>${escape(fmtDay(selectedDay))}</span>${selectedDay === today() ? '<b>Today</b>' : ''}</h2>
          ${selectedEntries.length ? selectedEntries.map(calendarEventRow).join('') : '<p class="subtle">Nothing releases or airs on this day in the current filter. Pick another day or widen the filter.</p>'}
        </section>
        ${data.unknown?.length ? `<section class="cal-agenda"><h2>Waiting for a physical or streaming date (${data.unknown.length})</h2>${data.unknown.map(calendarEventRow).join('')}</section>` : ''}
        ${data.items.length || data.unknown?.length ? '' : '<div class="cine-empty"><strong>Nothing scheduled in this range</strong><p>Request a show or film to follow its episodes and releases here. Dates come from TMDB and the stored catalog metadata.</p></div>'}`;
    } catch (error) { if (id === state.renderId) sectionError($('#cal-body'), error); }
  }

  /* ---------------- Wanted ---------------- */
  async function wantedView(main, id, append = false) {
    if (!can('requests.view')) { main.innerHTML = intro('Wanted', '') + '<p class="subtle">Viewing everyone’s missing items needs the request viewing permission.</p>'; return; }
    const manage = can('requests.manage'), missing = ui.wantedTab === 'missing';
    if (!append) {
      ui.selected.clear(); ui.wantedPage = 1;
      main.innerHTML = intro('Wanted', missing ? 'Requested items that do not have a copy yet.' : 'Copies your quality profile would still upgrade.') + `
        <div class="cine-toolbar">
          <div class="cine-segment" role="tablist" aria-label="Wanted lists">
            <button type="button" role="tab" data-wanted-tab="missing" aria-selected="${missing}">Missing</button><button type="button" role="tab" data-wanted-tab="cutoff" aria-selected="${!missing}">Cutoff unmet</button>
          </div>
          <label class="cine-inline-select">Type<select id="wanted-kind"><option value="">All types</option>${['movie', 'tv', 'anime', 'book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon'].filter((kind) => availableKinds().includes(kind)).map((kind) => `<option value="${kind}">${escape(labels[kind])}</option>`).join('')}</select></label>
          ${manage ? `<span class="cine-toolbar-actions"><button type="button" class="secondary" data-wanted-act="selected" disabled>${missing ? 'Search selected' : 'Check selected'}</button>${missing ? '<button type="button" class="primary" data-wanted-act="all">Search all missing</button>' : ''}</span>` : ''}
        </div><p class="subtle" id="wanted-count" role="status"></p><div id="wanted-list" class="cine-wanted-list"><div class="skeleton cine-skeleton-row"></div></div><div id="wanted-more" class="browse-more"></div>`;
      $('#wanted-kind').value = ui.wantedKind;
    }
    try {
      const data = await api(`/api/wanted/${missing ? 'missing' : 'cutoff'}?` + new URLSearchParams({page: String(ui.wantedPage), per_page: '50', ...(ui.wantedKind ? {kind: ui.wantedKind} : {})}));
      if (id !== state.renderId) return;
      const rows = data.items.map((row) => `<div class="cine-wanted-row">
          ${manage ? `<input type="checkbox" class="cine-check" data-wanted-job="${Number(row.jobId)}" aria-label="Select ${escape(row.title)}${row.unit ? ' ' + escape(row.unit) : ''}">` : ''}
          <button type="button" class="cine-wanted-main" data-title="${Number(row.catalogId)}"><span class="cine-agenda-cover">${cover(row.cover, row.kind)}</span>
          <span class="cine-agenda-copy"><strong>${escape(row.title)}${row.unit ? ` <em>${escape(row.unit)}</em>` : ''}</strong><small class="wanted-reason">${escape(missing ? requestStatusCopy(row) : `Current ${row.currentQuality || 'quality'} · cutoff ${row.cutoff || 'not set'}${row.cutoffFormatScore ? ' · score ' + row.customFormatScore + ' / ' + row.cutoffFormatScore : ''}`)}</small>${missing ? releaseNote(row.release) : ''}</span>
          ${pill(missing ? (row.state === 'unreleased' ? 'pending' : row.state === 'failed' || row.state === 'blocked' ? 'failed' : row.state === 'manual' ? 'pending' : 'downloading') : 'partial', missing ? (requestStates[row.state] || row.state) : 'Upgrade possible')}</button>
          ${missing && requestStatusCopy(row).length > 45 ? `<details class="wanted-why"><summary>Why?</summary><p>${escape(requestStatusCopy(row))}</p></details>` : ''}
          ${missing && state.user?.admin ? `<button type="button" class="secondary cine-row-action" data-manual-import="${Number(row.jobId)}" data-manual-label="${escape(row.title + (row.unit ? ' ' + row.unit : ''))}">Import file…</button>` : ''}</div>`).join('');
      if (!append) $('#wanted-list').innerHTML = rows || `<div class="cine-empty"><strong>${missing ? 'Nothing missing' : 'Every copy meets its cutoff'}</strong><p>${missing ? 'All requested items have a copy, or are waiting for future episodes.' : 'Cutoffs apply to activated guide profiles with upgrades enabled.'}</p></div>`;
      else $('#wanted-list').insertAdjacentHTML('beforeend', rows);
      $('#wanted-count').textContent = data.total ? `${data.total} item${data.total === 1 ? '' : 's'}` : '';
      $('#wanted-more').innerHTML = data.hasMore ? '<button type="button" class="secondary" data-wanted-more>Show more</button>' : '';
      if (data.readOnly || state.demo) {
        main.querySelectorAll('[data-wanted-act],[data-wanted-job],[data-manual-import]').forEach(control=>{control.disabled=true;});
        $('#wanted-count').textContent += ' · Read-only demo';
      }
    } catch (error) { if (id === state.renderId) sectionError($('#wanted-list'), error); }
  }

  /* ---------------- Backups ---------------- */
  async function backupsView(main, id) {
    if (!state.user?.admin) { navigate('settings', {replace: true}); return; }
    main.innerHTML = settingsPage('Backups', 'Scheduled snapshots of the Stories on Hand database and encrypted settings.', '<div id="backups-content"><div class="skeleton cine-skeleton-row"></div></div>');
    try {
      const data = await api('/api/admin/backups');
      if (id !== state.renderId) return;
      const settings = data.settings;
      $('#backups-content').innerHTML = `
        <section class="automation-settings cine-panel"><h3>Schedule</h3>
          <form id="backup-settings" class="cine-form">
            <label class="cine-switch-row"><input type="checkbox" name="enabled" ${settings.enabled ? 'checked' : ''}><span>Back up automatically</span></label>
            <label>Every<select name="intervalHours">${[6, 12, 24, 48, 168].map((h) => `<option value="${h}" ${settings.intervalHours === h ? 'selected' : ''}>${h < 24 ? h + ' hours' : h === 168 ? 'week' : h / 24 + (h === 24 ? ' day' : ' days')}</option>`).join('')}</select></label>
            <label>Keep<select name="keep">${[3, 7, 14, 30].map((n) => `<option value="${n}" ${settings.keep === n ? 'selected' : ''}>${n} backups</option>`).join('')}</select></label>
            <button type="submit" class="secondary">Save schedule</button>
          </form>
          <p class="subtle">Backups include the database and encrypted connection and notification settings, saved in the <code>backups</code> folder inside your data folder. Sign-in and encryption-key configuration is deliberately separate: preserve <code>/config/settings.json</code> for CLI/older installs, or <code>/data/settings.json</code> for browser-guided installs. This archive alone cannot recover encrypted settings without that private file. Copy backups off this server to protect against disk loss.</p>
        </section>
        <section class="automation-settings cine-panel"><div class="cine-panel-head"><h3>Saved backups</h3><button type="button" class="primary" id="backup-now">Back up now</button></div>
          ${data.items.length ? `<ul class="cine-backup-list">${data.items.map((row) => `<li><span><strong>${escape(humanClock.format(new Date(row.created * 1000)))}</strong><small>${escape(row.name)} · ${(row.size / 1048576).toFixed(1)} MB</small></span><span class="cine-backup-actions"><a class="secondary" href="/api/admin/backups/${encodeURIComponent(row.name)}" download>Download</a><button type="button" class="secondary" data-backup-restore="${escape(row.name)}" ${data.readOnly || state.demo ? 'disabled' : ''}>Restore</button></span></li>`).join('')}</ul>` : '<p class="subtle">No backups yet. Automatic backups stay off until an administrator enables a schedule.</p>'}
          <details class="cine-restore"><summary>How to restore</summary><p class="subtle">Restore replaces the live database and encrypted connection/notification settings after creating a safety backup. Restart Stories on Hand afterwards so restored encrypted settings are reloaded.</p><ol><li>Choose <strong>Restore</strong> beside a saved backup and confirm.</li><li>Wait for the success message, then restart the container: <code>docker compose restart storiesonhand</code>.</li><li>Manual fallback: stop the container, move the data folder aside, extract the archive with <code>tar -xzf storiesonhand-….tar.gz -C /path/to/data</code>, keep the matching private <code>settings.json</code>, and start again.</li></ol></details>
        </section>`;
    if (data.readOnly || state.demo) markReadOnly($('#backups-content'));
    } catch (error) { if (id === state.renderId) sectionError($('#backups-content'), error); }
  }

  /* ---------------- Manual import (drawer) ---------------- */
  async function manualBrowser(jobId,label,path='',mount='downloads') {
    beginDialog({reset: !path});
    $('#detail-content').innerHTML = `<section class="cine-manual"><button class="close-dialog" data-close aria-label="Close">${icon('close')}</button><h2>Import a file</h2><p class="subtle">Choose a source file for <strong>${escape(label)}</strong>. It is checked against this title and copied into the library; the source file is kept.</p><div id="manual-list"><div class="skeleton cine-skeleton-row"></div></div></section>`;
    try {
      const data = await api('/api/admin/manual-import?' + new URLSearchParams({path,mount}));
      const sizeLabel = (entry) => {
        const bytes = Number(entry.size ?? entry.bytes);
        if (!Number.isFinite(bytes) || bytes <= 0) return '';
        return `<small>${(bytes / 1048576).toFixed(1)} MB</small>`;
      };
      const row = (entry) => (entry.type === 'folder' || entry.directory)
        ? `<li><button type="button" class="cine-file" data-manual-folder="${escape(entry.path)}"><span aria-hidden="true">📁</span><strong>${escape(entry.name)}</strong><small>Folder</small></button></li>`
        : `<li><button type="button" class="cine-file" data-manual-file="${escape(entry.path)}"><span aria-hidden="true">🎞</span><strong>${escape(entry.name)}</strong>${sizeLabel(entry)}</button></li>`;
      const folderLabels={downloads:'Downloads',staging:'Import staging'};
      const sourceButtons=(data.mounts||[]).length>1?`<nav class="dialog-actions" aria-label="Import sources">${data.mounts.map(choice=>`<button type="button" class="secondary" data-manual-mount="${escape(choice)}" ${choice===mount?'disabled':''}>${escape(folderLabels[choice])}</button>`).join('')}</nav>`:'';
      $('#manual-list').innerHTML = `${sourceButtons}<p class="cine-crumb">${escape(folderLabels[mount])}/${escape(data.path)}</p><ul class="cine-file-list">${data.parent !== null ? `<li><button type="button" class="cine-file" data-manual-folder="${escape(data.parent)}"><span aria-hidden="true">↩</span><strong>Up one folder</strong></button></li>` : ''}${data.items.map(row).join('') || '<li class="subtle">No supported files here.</li>'}</ul>`;
      $('#manual-list').dataset.job = String(jobId); $('#manual-list').dataset.label = label; $('#manual-list').dataset.mount=mount;
    } catch (error) { sectionError($('#manual-list'), error); }
  }

  /* ---------------- Import lists ---------------- */
  async function listsView(main, id) {
    if (!state.user?.admin) { navigate('settings', {replace: true}); return; }
    main.innerHTML = settingsPage('Import lists', 'Turn Trakt, IMDb and TMDB lists into requests. Quotas, approvals and duplicate checks still apply.', '<div id="lists-content"><div class="skeleton cine-skeleton-row"></div></div>');
    try {
      const data = await api('/api/admin/lists');
      if (id !== state.renderId) return;
      const result = (row) => row.last_result ? `${row.last_result.ok ? '' : '⚠ '}${escape(row.last_result.message)} · ${escape(new Date(row.last_sync * 1000).toLocaleString())}` : 'Not synced yet';
      const movies=Number(data.importedExclusions?.movies)||0,shows=Number(data.importedExclusions?.shows)||0;
      $('#lists-content').innerHTML = `
        <section class="automation-settings cine-panel"><h3>Add a list</h3>
          <form id="list-add" class="cine-form">
            <label>Source<select name="source"><option value="trakt">Trakt (user/list or user/watchlist)</option><option value="imdb">IMDb (ls… list or ur… watchlist)</option><option value="tmdb">TMDB list ID</option>${data.hardcoverConfigured?'<option value="hardcover">Hardcover list ID</option>':''}</select></label>
            <label>List<input name="identifier" required maxlength="170" placeholder="someone/watchlist" autocomplete="off"></label>
            <label>Name<input name="name" maxlength="80" placeholder="Optional"></label>
            <label>Add<select name="kind"><option value="both">Movies and shows</option><option value="movie">Movies only</option><option value="tv">Shows only</option><option value="book" hidden>Books</option></select></label>
            <button type="submit" class="primary">Add list</button>
          </form>
          <p class="subtle">Video lists must be public. Hardcover lists use the connected API key’s access. Lists sync every six hours; new titles become your requests and start automatically when downloads are on. Removing a list keeps the requests it created.</p>
        </section>
        <section class="automation-settings cine-panel"><h3>Lists</h3>
          ${movies||shows?`<p class="subtle">${movies} movie exclusions · ${shows} show exclusions. These apply only to new requests from lists. <a href="/settings/arr-migration" data-nav="arr-migration">View import history</a></p>`:''}
          ${data.items.length ? `<ul class="cine-backup-list">${data.items.map((row) => `<li><span><strong>${escape(row.name)}</strong><small>${escape(row.source.toUpperCase())} · ${escape(row.identifier)} · ${escape({both: 'movies and shows', movie: 'movies', tv: 'shows', book:'books'}[row.kind])}</small><small>${result(row)}</small></span><span class="cine-list-actions"><button type="button" class="secondary" data-list-sync="${Number(row.id)}">Sync now</button><button type="button" class="secondary" data-list-remove="${Number(row.id)}">Remove</button></span></li>`).join('')}</ul>` : '<p class="subtle">No lists yet.</p>'}
        </section>
        <section class="automation-settings cine-panel"><h3>Trakt</h3>
          <form id="trakt-settings" class="cine-form"><label>Client ID<input name="traktClientId" maxlength="128" autocomplete="off" placeholder="${data.traktConfigured ? 'Saved — enter a new one to replace it' : 'From trakt.tv/oauth/applications'}"></label><button type="submit" class="secondary">Save</button></form>
          <p class="subtle">Create a free API application at trakt.tv (any redirect URI) and paste its Client ID. Only public lists are read.</p>
        </section>`;
    if (data.readOnly || state.demo) markReadOnly($('#lists-content'));
      const listForm=$('#list-add');
      listForm.elements.source.addEventListener('change',()=>{
        const reading=listForm.elements.source.value==='hardcover';
        for(const option of listForm.elements.kind.options)option.hidden=reading!==(option.value==='book');
        listForm.elements.kind.value=reading?'book':'both';
        listForm.elements.identifier.placeholder=reading?'Numeric Hardcover list ID':'List identifier';
      });
    } catch (error) { if (id === state.renderId) sectionError($('#lists-content'), error); }
  }

  async function libraryToolsView(main, id) {
    if (!state.user?.admin) {
      main.innerHTML = intro('Bulk library', 'Only an administrator can move folders, import a batch, or review duplicate editions.');
      return;
    }
    if (typeof mountLibraryTools !== 'function') {
      main.innerHTML = intro('Bulk library', 'The library tools could not be loaded.');
      return;
    }
    await mountLibraryTools(main, id);
  }

  const VIEWS = {calendar: calendarView, wanted: wantedView, backups: backupsView, lists: listsView, 'library-tools': libraryToolsView};
  const baseRender = window.render;
  window.render = async function cinemaRender() {
    if (!VIEWS[state.view]) return baseRender();
    clearTimeout(state.requestTimer);
    const id = ++state.renderId;
    try{const media=await api('/api/media-types');if(id!==state.renderId)return;state.visibleMediaKinds=media.visibleKinds;renderNavigation();}
    catch(error){if(id===state.renderId)sectionError($('#main'),error);return;}
    await VIEWS[state.view]($('#main'), id);
  };

  /* Navigation links come from the single nav model in app.js (NAV_MODEL); this file only renders views. */

  document.addEventListener('click', async (event) => {
    const modeButton = event.target.closest('[data-cal-mode]');
    if (modeButton) { ui.calendarMode = modeButton.dataset.calMode; ui.calendarDay = null; render(); return; }
    const move = event.target.closest('[data-cal-move]');
    if (move) {
      if (move.dataset.calMove === 'today') ui.calendarStart = today();
      else if (ui.calendarMode === 'week') ui.calendarStart = shift(ui.calendarStart, move.dataset.calMove === 'prev' ? -7 : 7);
      else ui.calendarStart = shiftMonth(ui.calendarStart, move.dataset.calMove === 'prev' ? -1 : 1);
      ui.calendarDay = null; render(); return;
    }
    const calTitle = event.target.closest('.cal-chip[data-title], .cine-agenda-row[data-title]');
    if (calTitle) {
      const calendarId = Number(calTitle.dataset.title);
      const entry = ui.calendarEntries?.get(calendarId) || {};
      if (state.cards && !state.cards.has(calendarId)) state.cards.set(calendarId, {catalogId: calendarId, kind: entry.kind || '', title: entry.title || '', cover: entry.cover || '', year: entry.year || ''});
      showDetails(calendarId);
      return;
    }
    const dayCell = event.target.closest('[data-cal-day]');
    if (dayCell && !event.target.closest('.cal-chip')) { ui.calendarDay = dayCell.dataset.calDay; render(); return; }
    const tab = event.target.closest('[data-wanted-tab]');
    if (tab) { ui.wantedTab = tab.dataset.wantedTab; render(); return; }
    if (event.target.closest('[data-wanted-more]')) { ui.wantedPage++; wantedView($('#main'), state.renderId, true); return; }
    const act = event.target.closest('[data-wanted-act]');
    if (act) {
      const all = act.dataset.wantedAct === 'all', upgrades = ui.wantedTab === 'cutoff';
      const body = all ? {all: true, ...(ui.wantedKind ? {kind: ui.wantedKind} : {})} : {jobIds: [...ui.selected], ...(upgrades ? {upgrades: true} : {})};
      act.disabled = true;
      try { const result = await api('/api/wanted/search', {method: 'POST', body}); toast(result.message); render(); }
      catch (error) { toast(error.message); act.disabled = false; }
      return;
    }
    const start = event.target.closest('[data-manual-import]');
    if (start) { manualBrowser(Number(start.dataset.manualImport), start.dataset.manualLabel); return; }
    const sourceMount=event.target.closest('[data-manual-mount]');
    if(sourceMount){const list=$('#manual-list');manualBrowser(Number(list.dataset.job),list.dataset.label,'',sourceMount.dataset.manualMount);return;}
    const folder = event.target.closest('[data-manual-folder]');
    if (folder) { const list = $('#manual-list'); manualBrowser(Number(list.dataset.job), list.dataset.label,folder.dataset.manualFolder,list.dataset.mount); return; }
    const file = event.target.closest('[data-manual-file]');
    if (file) {
      const list = $('#manual-list');
      list.innerHTML = `<div class="cine-confirm"><p>Import <strong>${escape(file.dataset.manualFile)}</strong> as <strong>${escape(list.dataset.label)}</strong>?</p><div class="dialog-actions"><button type="button" class="secondary" data-manual-folder="${escape(file.dataset.manualFile.split('/').slice(0, -1).join('/'))}">Back</button><button type="button" class="primary" data-manual-confirm="${escape(file.dataset.manualFile)}">Import</button></div></div>`;
      return;
    }
    const confirm = event.target.closest('[data-manual-confirm]');
    if (confirm) {
      const list = $('#manual-list'); confirm.disabled = true; confirm.textContent = 'Checking the file…';
      try { const result = await api('/api/admin/manual-import', {method: 'POST', body: {path: confirm.dataset.manualConfirm, jobId:Number(list.dataset.job),mount:list.dataset.mount}}); toast(result.message); $('#detail-dialog').close(); render(); }
      catch (error) { toast(error.message); confirm.disabled = false; confirm.textContent = 'Import'; }
      return;
    }
    const sync = event.target.closest('[data-list-sync]'), remove = event.target.closest('[data-list-remove]');
    if (sync || remove) {
      const button = sync || remove; button.disabled = true;
      if (sync) button.textContent = 'Syncing…';
      try {
        const result = await api(sync ? `/api/admin/lists/${sync.dataset.listSync}/sync` : `/api/admin/lists/${remove.dataset.listRemove}`, {method: sync ? 'POST' : 'DELETE', body: {}});
        toast(result.message); render();
      } catch (error) { toast(error.message); render(); }
      return;
    }
    const restore = event.target.closest('[data-backup-restore]');
    if (restore) {
      if (!window.confirm('Replace the live database and encrypted settings with this backup? A safety backup is created first, and a restart is required afterwards.')) return;
      restore.disabled = true;
      try {
        const result = await api(`/api/admin/backups/${encodeURIComponent(restore.dataset.backupRestore)}/restore`, {method: 'POST', body: {confirm: true}});
        toast(result.message); render();
      } catch (error) { toast(error.message); restore.disabled = false; }
      return;
    }
    if (event.target.id === 'backup-now') {
      event.target.disabled = true;
      try { const result = await api('/api/admin/backups', {method: 'POST', body: {}}); toast(result.message); render(); }
      catch (error) { toast(error.message); event.target.disabled = false; }
    }
  });
  // Calendar grid keyboard support: arrow keys move focus between day cells,
  // Enter/Space selects the focused day (same result as clicking it).
  document.addEventListener('keydown', (event) => {
    const cell = event.target.closest && event.target.closest('.cal-cell[data-cal-day]');
    if (!cell || event.target.closest('.cal-chip')) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      const day = cell.dataset.calDay;
      ui.calendarDay = day;
      Promise.resolve(render()).then(() => document.querySelector(`.cal-cell[data-cal-day="${day}"]`)?.focus());
      return;
    }
    const moves = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 };
    if (!(event.key in moves) && event.key !== 'Home' && event.key !== 'End') return;
    const cells = [...cell.closest('.cal-grid').querySelectorAll('[role=gridcell]')];
    const i = cells.indexOf(cell);
    const rowStart = i - (i % 7);
    const next = event.key === 'Home' ? rowStart : event.key === 'End' ? rowStart + 6 : i + moves[event.key];
    if (next < 0 || next >= cells.length || next === i) return;
    event.preventDefault();
    cells[next].focus();
  });
  document.addEventListener('change', (event) => {
    if (event.target.id === 'cal-scope') { ui.calendarScope = event.target.value; render(); }
    else if (event.target.id === 'cal-kind') { ui.calendarKind = event.target.value; render(); }
    else if (event.target.id === 'cal-filter') { ui.calendarFilter = event.target.value; render(); }
    else if (event.target.id === 'wanted-kind') { ui.wantedKind = event.target.value; render(); }
    else if (event.target.matches('[data-wanted-job]')) {
      const identity = Number(event.target.dataset.wantedJob);
      event.target.checked ? ui.selected.add(identity) : ui.selected.delete(identity);
      const button = document.querySelector('[data-wanted-act="selected"]');
      if (button) { button.disabled = !ui.selected.size; button.textContent = `${ui.wantedTab === 'missing' ? 'Search' : 'Check'} selected${ui.selected.size ? ' (' + ui.selected.size + ')' : ''}`; }
    }
  });
  document.addEventListener('submit', async (event) => {
    if (event.target.id === 'list-add' || event.target.id === 'trakt-settings') {
      event.preventDefault();
      const form = event.target, button = form.querySelector('button'); button.disabled = true;
      const body = event.target.id === 'list-add'
        ? {source: form.elements.source.value, identifier: form.elements.identifier.value.trim(), kind: form.elements.kind.value, ...(form.elements.name.value.trim() ? {name: form.elements.name.value.trim()} : {})}
        : {traktClientId: form.elements.traktClientId.value.trim()};
      try { const result = await api(event.target.id === 'list-add' ? '/api/admin/lists' : '/api/admin/lists/settings', {method: 'POST', body}); toast(result.message); render(); }
      catch (error) { toast(error.message); button.disabled = false; }
      return;
    }
    if (event.target.id !== 'backup-settings') return;
    event.preventDefault();
    const form = event.target, button = form.querySelector('button');
    button.disabled = true;
    try {
      const result = await api('/api/admin/backups/settings', {method: 'POST', body: {enabled: form.elements.enabled.checked, intervalHours: Number(form.elements.intervalHours.value), keep: Number(form.elements.keep.value)}});
      toast(result.message);
    } catch (error) { toast(error.message); } finally { button.disabled = false; }
  });
})();
