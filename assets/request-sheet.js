'use strict';
/* Single-sheet request flow.
   Tap Request on a title (poster hover, ledger row, detail dialog) -> one sheet whose
   defaults are already filled in (quality profile, cut, destination, monitor policy,
   seasons) -> one Confirm. Overrides showRequestOptions() from administration-ui.js
   (loaded earlier) so every entry point shares the same sheet. */
(() => {
  const SERIES_KINDS = ['tv', 'anime'];
  const FALLBACK_POLICY = 'all';
  const FALLBACK_NEW = 'new';

  function options(rows, selected) {
    return (rows || []).map(row => `<option value="${escape(row.id)}" ${String(row.id) === String(selected) ? 'selected' : ''}>${escape(row.name)}</option>`).join('');
  }

  function field(label, name, rows, selected, hint = '') {
    return `<label class="rs-field"><span>${escape(label)}</span><select name="${name}">${options(rows, selected)}</select>${hint ? `<small>${escape(hint)}</small>` : ''}</label>`;
  }

  async function resolveTitle(catalogId) {
    const known = state.cards?.get?.(catalogId) || state.cards?.get?.(String(catalogId));
    if (known?.title) return {title: known.title, meta: [known.year, known.kind].filter(Boolean).join(' · ')};
    try {
      const result = await api('/api/catalog/' + catalogId);
      const item = result.item || {};
      return {title: item.title || 'This title', meta: [item.year, item.kind].filter(Boolean).join(' · ')};
    } catch (error) {
      return {title: 'This title', meta: ''};
    }
  }

  // Share only an in-flight read with the next click, never cached permissions.
  let pending;
  function choices(id, requestId) {
    const url = requestId ? '/api/requests/' + requestId + '/options' : '/api/request-options?catalogId=' + id;
    if (pending?.url === url && pending.epoch === state.authEpoch) return pending.read;
    const read = api(url).finally(() => { if (pending?.read === read) pending = null; });
    pending = {url, epoch: state.authEpoch, read};
    return read;
  }
  function prepare(event) {
    const target = event.target.closest?.('[data-request-options]');
    if (target && !target.disabled) choices(target.dataset.requestOptions, target.dataset.requestIdentity).catch(() => {});
  }
  document.addEventListener('pointerdown', prepare);
  // Focus also fires on dialog close; only prefetch on deliberate activation.
  document.addEventListener('keydown', event => {
    if (!event.repeat && ['Enter', ' '].includes(event.key)) prepare(event);
  });

  async function openRequestSheet(catalogId, requestId = null) {
    if (typeof beginDialog !== 'function' || !$('#detail-dialog')) return;
    const version = beginDialog({push: true});
    $('#detail-content').innerHTML = `<section class="release-picker request-sheet" aria-busy="true">
      <button class="close-dialog" data-close aria-label="Close request">✕</button>
      <header class="rs-head"><span class="eyebrow">${requestId ? 'Request options' : 'Request'}</span><h2></h2></header>
      <p role="status">Loading request options…</p><div class="skeleton cine-skeleton-row"></div></section>`;
    const heading = resolveTitle(catalogId);
    const loadingTitle = $('.rs-head h2');
    heading.then(info => { if (loadingTitle.isConnected) loadingTitle.textContent = info.title; });
    const loadSeasons = () => api('/api/catalog/' + catalogId + '/seasons').catch(() => null);
    const known = state.cards?.get(catalogId) || state.cards?.get(String(catalogId));
    const earlySeasons = !requestId && SERIES_KINDS.includes(known?.kind) ? loadSeasons() : null;
    let data;
    try {
      data = await choices(catalogId, requestId);
    } catch (error) {
      if (version === dialogVersion) $('#detail-content').innerHTML = '<section class="release-picker request-sheet"><button class="close-dialog" data-close aria-label="Close request">✕</button><p>' + escape(error.message) + '</p></section>';
      return;
    }
    const series = SERIES_KINDS.includes(data.kind);
    if (version !== dialogVersion || !$('#detail-dialog').open) return;
    const seasonRead = !requestId && series ? earlySeasons || loadSeasons() : null;
    const head = known?.title ? await heading : {title:'Loading title…', meta:''};

    const value = data.options || {};
    const canConfigure = !!data.canConfigure;
    const variants = data.variants || [];
    const editions = (data.editions || []).filter(row => row.id !== 'any');
    const profiles = data.profiles || [];
    const folders = data.folders || [];
    const policies = data.monitorPolicies || [];
    const monitorNew = data.monitorNew || [];
    const tags = data.tags || [];
    const metadataProfiles = data.metadataProfiles || [];
    const selectedTags = Array.isArray(value.tags) ? value.tags : [];

    /* Sensible defaults: the sheet is confirmable as-is. */
    const chosenVariant = value.variant || (variants[0]?.id ?? 'standard');
    const chosenProfile = value.profileId ?? (profiles[0]?.id ?? '');
    const chosenFolder = value.folderId ?? (folders[0]?.id ?? '');
    const chosenEdition = value.edition || 'any';
    const chosenPolicy = value.monitorPolicy || FALLBACK_POLICY;
    const chosenNew = value.monitorNew || FALLBACK_NEW;

    const core = [];
    if (canConfigure && profiles.length) core.push(field('Quality profile', 'profileId', profiles, chosenProfile));
    if (variants.length > 1) core.push(`<label class="rs-field"><span>Version</span><select name="variant" ${requestId ? 'disabled' : ''}>${options(variants, chosenVariant)}</select></label>`);
    if (canConfigure && editions.length) core.push(`<label class="rs-field"><span>Cut</span><select name="edition"><option value="any" ${chosenEdition === 'any' ? 'selected' : ''}>Any cut</option>${editions.map(row => `<option value="${escape(row.id)}" ${row.id === chosenEdition ? 'selected' : ''}>${escape(row.name)}</option>`).join('')}</select></label>`);
    if (canConfigure && folders.length) core.push(field(requestId ? 'Destination folder' : 'Destination folder', 'folderId', folders, chosenFolder));
    if ((series || requestId) && policies.length) core.push(field('Monitor', 'monitorPolicy', policies, chosenPolicy));
    if ((series || requestId) && monitorNew.length) core.push(field('New episodes', 'monitorNew', monitorNew, chosenNew));

    const advanced = [];
    if (canConfigure && metadataProfiles.length) advanced.push(field('Metadata profile', 'metadataProfileId', metadataProfiles, value.metadataProfileId ?? ''));
    if (tags.length) advanced.push(`<label class="rs-field"><span>Tags</span><select name="tags" multiple size="${Math.min(4, Math.max(2, tags.length))}">${tags.map(row => `<option value="${escape(row.name)}" ${selectedTags.includes(row.name) ? 'selected' : ''}>${escape(row.name)}</option>`).join('')}</select><small>Hold Ctrl or ⌘ to pick more than one.</small></label>`);

    function seasonFields(seasons) {
      if (!seasons?.items?.some(row => row.episodeCount > 0)) return '';
      return '<fieldset class="rs-seasons"><legend>Seasons</legend><div class="rs-season-list">' +
        seasons.items.filter(row => row.episodeCount > 0).map(row => `<label class="inline-check"><input type="checkbox" name="requestedSeason" value="${Number(row.number)}" ${row.number > 0 ? 'checked' : ''}><span>${escape(row.name)}</span></label>`).join('') +
        (seasons.ongoing ? '<label class="inline-check"><input type="checkbox" name="futureSeasons" checked><span>Include future seasons</span></label>' : '') +
        '</div></fieldset>';
    }

    const blocked = state.demo || (requestId && !canConfigure);
    const confirmLabel = requestId ? (canConfigure ? 'Save request options' : 'Configured by administrator') : 'Confirm request';

    $('#detail-content').innerHTML = `
      <section class="release-picker request-sheet">
        <button class="close-dialog" data-close aria-label="Close request">✕</button>
        <header class="rs-head">
          <span class="eyebrow">${requestId ? 'Request options' : 'Request'}</span>
          <h2>${requestId ? escape(head.title) : 'Request ' + escape(head.title)}</h2>
          <p class="subtle">${requestId
            ? 'Changes apply to this request. Existing copies are kept; options lock after a download starts.'
            : (head.meta ? escape(head.meta) + ' · ' : '') + 'Defaults are filled in. Change anything you like, then confirm.'}</p>
        </header>
        <form id="request-options-form" class="notification-form rs-form" novalidate>
          ${core.length ? `<div class="rs-fields">${core.join('')}</div>` : `<p class="subtle">The administrator chooses the profile and destination for this request.</p>`}
          ${seasonRead ? '<p class="rs-pending" role="status">Loading seasons…</p>' : ''}
          ${advanced.length ? `<details class="rs-more" ${requestId ? 'open' : ''}><summary>More options</summary><div class="rs-fields">${advanced.join('')}</div></details>` : ''}
          <div class="rs-actions">
            <button type="submit" class="primary rs-confirm" disabled>${escape(confirmLabel)}</button>
          </div>
          <p id="request-options-status" class="rs-status" role="status"></p>
        </form>
      </section>`;

    const form = $('#request-options-form');
    form.onsubmit = event => event.preventDefault();
    const current = () => version === dialogVersion && $('#detail-dialog').open && form.isConnected;
    const titleRead = heading.then(info => {
      if (current()) $('.rs-head h2').textContent = (requestId ? '' : 'Request ') + info.title;
    });
    const seasons = await seasonRead;
    if (!current()) return;
    if (seasonRead) {
      const slot = form.querySelector('.rs-pending');
      if (!seasons) { slot.textContent = 'Could not load seasons. Close and retry.'; return; }
      // Only numeric season IDs and escaped episode labels enter this template.
      slot.outerHTML = seasonFields(seasons);
    }
    await titleRead;
    if (!current()) return;
    form.querySelector('.rs-confirm').disabled = blocked;
    form.onsubmit = async event => {
      event.preventDefault();
      const button = form.querySelector('.rs-confirm');
      const status = $('#request-options-status');
      if (button.disabled) return;
      const chosen = {};
      if (canConfigure) {
        chosen.profileId = form.elements.profileId?.value ? Number(form.elements.profileId.value) : null;
        chosen.folderId = form.elements.folderId?.value ? Number(form.elements.folderId.value) : null;
        if (form.elements.edition) chosen.edition = form.elements.edition.value;
        if (form.elements.metadataProfileId?.value) chosen.metadataProfileId = Number(form.elements.metadataProfileId.value);
      }
      if (form.elements.monitorPolicy?.value) chosen.monitorPolicy = form.elements.monitorPolicy.value;
      if (form.elements.monitorNew?.value) chosen.monitorNew = form.elements.monitorNew.value;
      if (form.elements.tags) chosen.tags = [...form.elements.tags.selectedOptions].map(row => row.value);
      const selection = seasons
        ? {seasonSelection: {seasons: [...form.querySelectorAll('[name=requestedSeason]:checked')].map(input => Number(input.value)), futureSeasons: !!form.elements.futureSeasons?.checked}}
        : {};
      button.disabled = true;
      button.textContent = requestId ? 'Saving…' : 'Requesting…';
      status.textContent = '';
      try {
        const result = requestId
          ? await api('/api/requests/' + requestId + '/options', {method: 'POST', body: {variant: chosenVariant, ...chosen}})
          : await api('/api/requests', {method: 'POST', body: {catalogId, variant: chosenVariant, options: chosen, ...selection}});
        toast(result.message || (requestId ? 'Request options saved.' : 'Requested.'));
        $('#detail-dialog').close();
        document.dispatchEvent(new CustomEvent('soh-request-created', {detail: {catalogId, requestId}}));
        if (requestId) render();
        else navigate('requests', {kind: state.kind});
      } catch (error) {
        button.disabled = false;
        button.textContent = confirmLabel;
        status.textContent = error.message;
      }
    };
  }

  window.showRequestOptions = openRequestSheet;
  window.openRequestSheet = openRequestSheet;
})();
