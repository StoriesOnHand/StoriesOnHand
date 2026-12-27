'use strict';
/*
 * Cinematic Obsidian shell for Stories on Hand.
 *
 * Layers on top of app.js rather than replacing it: every request, season,
 * 4K, approval and administration flow still runs through app.js and the
 * server's permission checks. This file adds the ambient light, the hero
 * spotlight, match chips and status pills on cards, the command palette,
 * the live queue pill, the media switcher and the collapsible rail.
 *
 * CSP note: the page forbids inline styles, so dynamic values (accent colours,
 * progress) are set through element.style.setProperty, never style="" markup.
 */
(() => {
  const html = document.documentElement;
  const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)');
  const ACTIVE = ['submitting', 'downloading', 'importing', 'searching', 'queued', 'retrying', 'expanding', 'uncertain'];
  const STATE_LABELS = {submitting: 'Sending', downloading: 'Downloading', importing: 'Checking files', searching: 'Finding a copy',
    queued: 'Queued', retrying: 'Retrying', expanding: 'Preparing', uncertain: 'Checking client'};
  const matches = new Map();      // catalogId -> {score, genres}: per-response taste explanations
  const accents = new Map();      // catalogId -> css colour
  const queued = new Map();       // catalogId -> {state, progress}
  const saved = new Set();        // catalogIds on this member's watchlist
  let watchlistLoaded = false;

  const safeImage = (url) => typeof url === 'string' && (/^https:\/\//.test(url) || /^\/api\/catalog\/\d+\/cover$/.test(url)) ? url : '';
  const store = {
    get(key) { try { return localStorage.getItem('storiesonhand:' + key); } catch { return null; } },
    set(key, value) { try { localStorage.setItem('storiesonhand:' + key, value); } catch { /* private mode */ } },
  };
  const signedIn = () => !!state.user && !$('#application').hidden;

  /* ------------------------------------------------------------------ */
  /* Hooks into app.js globals                                          */
  /* ------------------------------------------------------------------ */
  const baseApi = window.api;
  let member = null, generation = 0, accountRequests = new AbortController();
  function syncAccount(force = false) {
    const next = signedIn() ? String(state.user.id) : null;
    if (!force && member === next) return generation;
    member = next; generation++;
    accountRequests.abort(); accountRequests = new AbortController();
    matches.clear(); accents.clear(); queued.clear(); saved.clear(); watchlistLoaded = false;
    clearTimeout(queue.timer); queue.timer = null; queue.items = []; queue.busy = false;
    clearTimeout(collectTimer); clearTimeout(hero.timer); hero.items = []; hero.index = 0; hero.settled = false;
    hero.node?.remove(); hero.node = null; ++lightVersion; html.style.removeProperty('--cine-ambient');
    closePalette();
    palette.results = []; palette.active = -1; palette.query = ''; palette.list?.replaceChildren();
    if (palette.input) palette.input.value = '';
    if ($('#cine-palette-status')) $('#cine-palette-status').textContent = '';
    if ($('#cine-queue-pop')) toggleQueue(false);
    if ($('#cine-queue')) queue.paint();
    return generation;
  }
  async function accountApi(path, options = {}) {
    const version = syncAccount(), controller = new AbortController();
    const signals = [accountRequests.signal, options.signal].filter(Boolean);
    const abort = () => controller.abort();
    for (const signal of signals) { if (signal.aborted) abort(); else signal.addEventListener('abort', abort, {once: true}); }
    try {
      const data = await baseApi(path, {...options, signal: controller.signal});
      if (version !== syncAccount()) throw new DOMException('The signed-in account changed.', 'AbortError');
      return data;
    } finally { for (const signal of signals) signal.removeEventListener('abort', abort); }
  }
  window.api = async function cinemaApi(path, options = {}) {
    const method = String(options.method || 'GET').toUpperCase();
    const watchEnabled = options.body?.enabled === true;
    const data = await accountApi(path, options);
    if (typeof path === 'string') {
      if (path.startsWith('/api/discover') && data?.matches) {
        for (const [id, value] of Object.entries(data.matches)) matches.set(Number(id), value);
      }
      const watch = path.match(/^\/api\/catalog\/(\d+)\/watchlist$/);
      if (watch && method === 'POST') { watchEnabled ? saved.add(Number(watch[1])) : saved.delete(Number(watch[1])); }
      if (method !== 'GET' && /^\/api\/(requests|collection-requests|catalog\/\d+\/collections\/request|free-catalog\/request)/.test(path)) queue.soon();
    }
    return data;
  };

  const baseCard = window.card;
  window.card = function cinemaCard(item) { return enhanceCard(baseCard(item), item); };

  const baseShowDetails = window.showDetails;
  window.showDetails = function cinemaShowDetails(identity, nested) {
    const item = state.cards.get(Number(identity));
    if (item) light(item);
    return baseShowDetails(identity, nested);
  };

  /* ------------------------------------------------------------------ */
  /* Status micro-pills                                                 */
  /* ------------------------------------------------------------------ */
  function statusOf(item) {
    const live = queued.get(Number(item.catalogId));
    if (item.inLibrary && item.availability !== 'partial') return {kind: 'available'};
    if (live && ACTIVE.includes(live.state)) return {kind: 'downloading', progress: live.state === 'downloading' ? live.progress : null, state: live.state};
    if (item.inLibrary) return {kind: 'partial'};
    if (live?.state === 'pending' || item.state === 'pending') return {kind: 'pending'};
    if (item.requestedGlobally) return {kind: 'requested'};
    return null;
  }
  function statusLabel(status, compact = false) {
    if (!status) return '';
    if (status.kind === 'available') return compact ? 'Ready' : 'In your library';
    if (status.kind === 'partial') return compact ? 'Partly ready' : 'Partly in your library';
    if (status.kind === 'requested') return 'Requested';
    if (status.kind === 'pending') return compact ? 'Pending' : 'Awaiting approval';
    const label = STATE_LABELS[status.state] || 'In progress';
    return status.progress != null ? `${label} ${Math.round(status.progress)}%` : label;
  }
  function pill(status, compact = false) {
    if (!status) return '';
    const label = statusLabel(status, compact);
    return `<span class="cine-pill cine-pill-${status.kind}"><span class="cine-dot" aria-hidden="true"></span>${escape(label)}</span>`;
  }
  function labelCard(button, item, status) {
    const label = [item.inLibrary ? (item.availability === 'partial' ? 'Partly in library' : 'In library') : '', cardPill(status) ? statusLabel(status, true) : ''].filter(Boolean).join(' · ');
    button.setAttribute('aria-label', `View ${item.title}${label ? ' · ' + label : ''}`);
  }

  function cardPill(status) {
    return status?.kind === 'available' || status?.kind === 'partial' ? '' : pill(status, true);
  }

  function enhanceCard(markup, item) {
    const template = document.createElement('template');
    template.innerHTML = markup.trim();
    const button = template.content.firstElementChild;
    const poster = button?.querySelector('.poster');
    if (!poster) return markup;
    button.classList.add('cine-card');
    if (poster.querySelector('.destination')) poster.querySelector('.media-kind')?.remove();
    button.querySelector('.requested-badge')?.remove();
    const status = statusOf(item);
    button.querySelector('.card-title').insertAdjacentHTML('afterend', `<span class="cine-card-status">${cardPill(status)}</span>`);
    labelCard(button, item, status);
    const match = matches.get(item.catalogId);
    const facts = [match ? `<b>${Number(match.score)}% match</b>` : '', item.rating ? `<span>★ ${Number(item.rating).toFixed(1)}</span>` : '', item.year ? `<span>${escape(item.year)}</span>` : ''].filter(Boolean).join('<i aria-hidden="true">·</i>');
    const action = status?.kind === 'available' ? 'Open' : status ? 'Details' : 'Request';
    poster.insertAdjacentHTML('beforeend', `<span class="cine-scrim" aria-hidden="true"><span class="cine-scrim-facts">${facts}</span><span class="cine-scrim-cta">${status?.kind === 'available' ? 'Open' : status ? 'Details' : 'Request'}</span></span>`);
    if (match?.genres?.length) button.querySelector('.card-meta')?.insertAdjacentHTML('afterend', `<span class="cine-reason">✦ ${escape(match.genres.join(' · '))}</span>`);
    const anchor = button.querySelector('.cine-reason') || button.querySelector('.card-meta');
    anchor?.insertAdjacentHTML('afterend', `<span class="cine-touch-facts">${match ? `<b>${Number(match.score)}% match</b>` : ''}<span class="cine-touch-action">${escape(action)}</span></span>`);
    return template.innerHTML;
  }

  function refreshCardPills() {
    document.querySelectorAll('.cine-card[data-title]').forEach((node) => {
      const item = state.cards.get(Number(node.dataset.title));
      const slot = node.querySelector('.cine-card-status');
      if (!item || !slot) return;
      const status = statusOf(item), next = cardPill(status);
      const poster = node.querySelector('.poster');
      const badge = poster?.querySelector('.poster-ownership');
      const ownershipChanged = !!badge !== !!item.inLibrary ||
        (badge && badge.classList.contains('partial') !== (item.availability === 'partial'));
      if (poster && ownershipChanged) {
        badge?.remove();
        poster.insertAdjacentHTML('beforeend', posterOwnership(item));
      }
      if (ownershipChanged || slot.innerHTML !== next) {
        slot.innerHTML = next;
        labelCard(node, item, status);
        const action = node.querySelector('.cine-scrim-cta');
        if (action) action.textContent = status?.kind === 'available' ? 'Open' : status ? 'Details' : 'Request';
        const touch = node.querySelector('.cine-touch-action');
        if (touch) touch.textContent = status?.kind === 'available' ? 'Open' : status ? 'Details' : 'Request';
      }
    });
  }

  /* ------------------------------------------------------------------ */
  /* Ambient light                                                      */
  /* ------------------------------------------------------------------ */
  const hue = (text) => { let value = 0; for (const character of String(text || '')) value = (value * 31 + character.codePointAt(0)) >>> 0; return value % 360; };
  const fallback = (item) => `hsl(${hue(item.title || item.ref)} 70% 58%)`;

  function sample(url) {
    return new Promise((resolve) => {
      if (!url) return resolve(null);
      const image = new Image();
      const timer = setTimeout(() => resolve(null), 4000);
      image.crossOrigin = 'anonymous'; image.referrerPolicy = 'no-referrer'; image.decoding = 'async';
      image.onerror = () => { clearTimeout(timer); resolve(null); };
      image.onload = () => {
        clearTimeout(timer);
        try {
          const canvas = document.createElement('canvas'); canvas.width = 32; canvas.height = 18;
          const context = canvas.getContext('2d', {willReadFrequently: true});
          context.drawImage(image, 0, 0, 32, 18);
          const data = context.getImageData(0, 0, 32, 18).data;
          let r = 0, g = 0, b = 0, weight = 0;
          for (let i = 0; i < data.length; i += 4) {
            const max = Math.max(data[i], data[i + 1], data[i + 2]), min = Math.min(data[i], data[i + 1], data[i + 2]);
            const w = (max - min) / 255 * (max / 255) + 0.02; // favour saturated, bright pixels
            r += data[i] * w; g += data[i + 1] * w; b += data[i + 2] * w; weight += w;
          }
          resolve(toAccent(r / weight, g / weight, b / weight));
        } catch { resolve(null); } // cross-origin image without CORS: use the fallback hue
      };
      image.src = url;
    });
  }
  function toAccent(r, g, b) {
    r /= 255; g /= 255; b /= 255;
    const max = Math.max(r, g, b), min = Math.min(r, g, b), delta = max - min;
    let h = 0;
    if (delta) h = max === r ? ((g - b) / delta) % 6 : max === g ? (b - r) / delta + 2 : (r - g) / delta + 4;
    h = Math.round(h * 60 + 360) % 360;
    const s = delta ? Math.min(85, Math.max(48, delta / (1 - Math.abs(max + min - 1)) * 100)) : 0;
    return s ? `hsl(${h} ${Math.round(s)}% 58%)` : 'hsl(215 30% 58%)';
  }
  async function accentFor(item) {
    if (!item) return null;
    if (accents.has(item.catalogId)) return accents.get(item.catalogId);
    const colour = (await sample(safeImage(item.backdrop) || safeImage(item.cover))) || fallback(item);
    accents.set(item.catalogId, colour);
    return colour;
  }
  let lightVersion = 0;
  async function light(item) {
    const version = ++lightVersion;
    const colour = await accentFor(item);
    if (colour && version === lightVersion) html.style.setProperty('--cine-ambient', colour);
  }

  /* ------------------------------------------------------------------ */
  /* Hero spotlight                                                     */
  /* ------------------------------------------------------------------ */
  const hero = {items: [], index: 0, timer: null, paused: false, settled: false, node: null};

  function mountHero() {
    const main = $('#main');
    if (state.view !== 'home' || !main.querySelector('.discovery-switch') || main.querySelector('#cine-hero')) return;
    hero.items = []; hero.index = 0; hero.settled = false;
    const section = document.createElement('section');
    section.id = 'cine-hero'; section.className = 'cine-hero is-loading';
    section.setAttribute('aria-roledescription', 'carousel'); section.setAttribute('aria-label', 'Featured stories');
    section.innerHTML = '<div class="cine-hero-skeleton" aria-hidden="true"><span></span><span></span><span></span></div>';
    main.prepend(section);
    hero.node = section;
    section.addEventListener('pointerenter', () => { hero.paused = true; });
    section.addEventListener('pointerleave', () => { hero.paused = false; });
    section.addEventListener('focusin', () => { hero.paused = true; });
    section.addEventListener('focusout', () => { hero.paused = false; });
  }

  let collectTimer;
  function collectHero() {
    clearTimeout(collectTimer);
    collectTimer = setTimeout(() => {
      if (!hero.node?.isConnected || hero.settled) return;
      const seen = new Set(), wide = [], tall = [];
      for (const node of document.querySelectorAll('#main .card-row .media-card[data-title]')) {
        const item = state.cards.get(Number(node.dataset.title));
        if (!item || seen.has(item.catalogId)) continue;
        seen.add(item.catalogId);
        (safeImage(item.backdrop) ? wide : safeImage(item.cover) ? tall : []).push(item);
        if (wide.length >= 6) break;
      }
      const picks = (wide.length >= 3 ? wide : [...wide, ...tall]).slice(0, 6);
      if (!picks.length) { if (document.querySelectorAll('#main .card-row .media-card').length === 0 && !document.querySelector('#main .card-row .skeleton')) hero.node.hidden = true; return; }
      const changed = picks.map((item) => item.catalogId).join() !== hero.items.map((item) => item.catalogId).join();
      hero.settled = wide.length >= 6;
      if (changed) { hero.items = picks; hero.index = Math.min(hero.index, picks.length - 1); paintHero(); }
    }, 220);
  }

  function paintHero() {
    const item = hero.items[hero.index];
    const node = hero.node;
    if (!item || !node) return;
    const match = matches.get(item.catalogId);
    const status = statusOf(item);
    const wide = !!safeImage(item.backdrop);
    const art = safeImage(item.backdrop) || safeImage(item.cover);
    const chip = match ? `✦ ${Number(match.score)}% match${match.genres?.[0] ? ' · ' + escape(match.genres[0]) : ''}` : escape(labels[item.kind] || 'Featured');
    const facts = [item.rating ? `<span class="cine-rating">★ ${Number(item.rating).toFixed(1)}</span>` : '', item.year ? `<span>${escape(item.year)}</span>` : '',
      (item.authors || []).length ? `<span>${escape(item.authors.slice(0, 2).join(', '))}</span>` : '', `<span>${escape(labels[item.kind] || item.kind)}</span>`].filter(Boolean).join('<i aria-hidden="true">•</i>');
    const isSaved = saved.has(item.catalogId);
    node.classList.remove('is-loading');
    node.classList.toggle('is-portrait', !wide);
    node.innerHTML = `
      <div class="cine-hero-art" aria-hidden="true">${art ? `<img src="${escape(art)}" alt="" referrerpolicy="no-referrer" decoding="async">` : ''}</div>
      <div class="cine-hero-scrim" aria-hidden="true"></div>
      <div class="cine-hero-copy" aria-live="polite">
        <div class="cine-hero-chips"><span class="cine-chip">${chip}</span>${pill(status)}</div>
        <h1 class="cine-hero-title">${escape(item.title)}</h1>
        <div class="cine-hero-facts">${facts}</div>
        ${item.description ? `<p class="cine-hero-synopsis">${escape(item.description)}</p>` : ''}
        <div class="cine-hero-actions">
          <button type="button" class="cine-btn cine-btn-primary" data-title="${Number(item.catalogId)}">${status?.kind === 'available' ? 'Open' : status ? 'View status' : 'Request'}</button>
          <button type="button" class="cine-btn cine-btn-glass" data-title="${Number(item.catalogId)}">Details</button>
          <button type="button" class="cine-btn cine-btn-icon" data-cine-save="${Number(item.catalogId)}" aria-pressed="${isSaved}" aria-label="${isSaved ? 'Remove from watchlist' : 'Save to watchlist'}" title="${isSaved ? 'Saved' : 'Save for later'}">${bookmark(isSaved)}</button>
        </div>
      </div>
      ${hero.items.length > 1 ? `<div class="cine-hero-dots">${hero.items.map((entry, index) => `<button type="button" data-cine-hero="${index}" aria-label="Show ${escape(entry.title)}" ${index === hero.index ? 'aria-current="true"' : ''}></button>`).join('')}</div>` : ''}`;
    light(item);
    scheduleHero();
  }

  function scheduleHero() {
    clearInterval(hero.timer);
    if (reduceMotion.matches || hero.items.length < 2) return;
    hero.timer = setInterval(() => {
      if (!hero.node?.isConnected) { clearInterval(hero.timer); return; }
      if (hero.paused || document.hidden || $('#detail-dialog').open || palette.node.open) return;
      hero.index = (hero.index + 1) % hero.items.length; paintHero();
    }, 7500);
  }

  const bookmark = (filled) => `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 3h12v18l-6-4-6 4z" ${filled ? 'fill="currentColor"' : ''}/></svg>`;

  async function loadWatchlist() {
    if (watchlistLoaded) return;
    const version = syncAccount();
    watchlistLoaded = true;
    try { const data = await accountApi('/api/watchlist'); if (version !== generation) return; for (const item of data.items || []) saved.add(item.catalogId); if (hero.items.length) paintHero(); } catch { if (version === generation) watchlistLoaded = false; }
  }

  /* ------------------------------------------------------------------ */
  /* Command palette (⌘K / Ctrl+K / "/")                                */
  /* ------------------------------------------------------------------ */
  const palette = {node: null, input: null, list: null, results: [], active: -1, controller: null, timer: null, query: '', sequence: 0};
  const paletteFlow = crypto.randomUUID?.() || Array.from(crypto.getRandomValues(new Uint8Array(16)), value=>value.toString(16).padStart(2,'0')).join('');

  /* Closing is explicit: the native <dialog> close event is not reliable across browsers,
     so every close path releases the scroll lock itself. */
  function releasePalette() {
    clearTimeout(palette.timer); palette.controller?.abort(); palette.controller = null;
    document.documentElement.classList.remove('soh-search-open');
    const trigger = $('#topbar-search');
    if (trigger && !$('#detail-dialog')?.open) trigger.focus({preventScroll: true});
  }
  function closePalette() {
    if (!palette.node?.open) return;
    palette.node.close();
    releasePalette();
  }

  function buildPalette() {
    const dialog = document.createElement('dialog');
    dialog.id = 'cine-palette'; dialog.className = 'cine-palette'; dialog.setAttribute('aria-label', 'Search Stories on Hand');
    dialog.innerHTML = `
      <form class="cine-palette-field" role="search" action="/search">
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/></svg>
        <input id="cine-palette-input" type="search" name="q" enterkeyhint="search" role="combobox" aria-label="Search movies, TV and anime" aria-expanded="true" aria-controls="cine-palette-list" aria-autocomplete="list" autocomplete="off" spellcheck="false" maxlength="150" placeholder="Search titles…">
        <button type="submit" class="primary cine-palette-submit">See all results</button>
      </form>
      <p class="cine-palette-heading" id="cine-palette-heading">Jump to</p>
      <ul id="cine-palette-list" class="cine-palette-list" role="listbox" aria-labelledby="cine-palette-heading"></ul>
      <div class="cine-palette-footer"><span><kbd>↑</kbd><kbd>↓</kbd> move</span><span><kbd>↵</kbd> search or open selected</span><span><kbd>esc</kbd> close</span><span class="cine-palette-shortcut"><kbd>ctrl</kbd><kbd>k</kbd></span><span id="cine-palette-status" role="status"></span></div>`;
    document.body.append(dialog);
    palette.node = dialog; palette.input = dialog.querySelector('input'); palette.list = dialog.querySelector('ul');
    palette.submit = dialog.querySelector('.cine-palette-submit');
    palette.input.form.addEventListener('submit', (event) => {
      event.preventDefault();
      submitPalette();
    });
    palette.input.addEventListener('input', (event) => {
      resetPaletteQuery();
      if (!event.isComposing && validPaletteQuery()) palette.timer = setTimeout(searchPalette, 220);
    });
    palette.input.addEventListener('compositionend', () => {
      resetPaletteQuery();
      if (validPaletteQuery()) palette.timer = setTimeout(searchPalette, 220);
    });
    palette.input.addEventListener('keydown', (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') { event.preventDefault(); move(event.key === 'ArrowDown' ? 1 : -1); }
      else if (event.key === 'Enter' && palette.active >= 0) { event.preventDefault(); activate(palette.active); }
    });
    dialog.addEventListener('click', async (event) => {
      if (event.target === dialog) { closePalette(); return; }
      const request = event.target.closest('[data-cine-request],[data-search-request]');
      if (request) { event.stopPropagation(); await quickRequest(Number(request.dataset.cineRequest || request.dataset.searchRequest), request); return; }
      const option = event.target.closest('[role=option]');
      if (option) activate(Number(option.dataset.index));
    });
    dialog.addEventListener('close', () => {
      if (!dialog.open && document.documentElement.classList.contains('soh-search-open')) releasePalette();
    });
    dialog.addEventListener('cancel', (event) => { event.preventDefault(); closePalette(); });
    window.SOHSearchOverlay = {
      open: (query) => openPalette(query),
      close: () => closePalette(),
      isOpen: () => !!palette.node?.open,
      search: (query) => { palette.input.value = query; resetPaletteQuery(); if (validPaletteQuery()) searchPalette(); },
    };
  }

  function openPalette(prefill) {
    if (!signedIn()) return;
    const seed = typeof prefill === 'string' ? prefill : state.view === 'search' ? new URLSearchParams(location.search).get('q') || '' : '';
    if (palette.node.open && typeof prefill !== 'string') { palette.input.select(); return; }
    palette.input.value = seed;
    if (!palette.node.open) palette.node.showModal();
    document.documentElement.classList.add('soh-search-open');
    resetPaletteQuery();
    if (validPaletteQuery()) searchPalette();
    palette.input.focus();
    if (seed) palette.input.select();
  }

  function validPaletteQuery() {
    return palette.input.value.trim().length >= (window.SOHSearch?.MIN_QUERY ?? 2);
  }

  function resetPaletteQuery() {
    clearTimeout(palette.timer);
    palette.controller?.abort();
    palette.controller = null;
    palette.active = -1;
    palette.query = palette.input.value;
    const valid = validPaletteQuery();
    palette.submit.disabled = !valid;
    $('#cine-palette-status').textContent = '';
    if (!valid) { renderSuggestions(); return; }
    palette.results = [];
    $('#cine-palette-heading').textContent = 'Searching titles…';
    palette.list.replaceChildren();
    highlight();
  }

  function submitPalette() {
    if (!validPaletteQuery()) return;
    const query = palette.input.value;
    const searchFilters = state.view === 'search' ? window.SOHSearch?.readQuery(location.search).filters : undefined;
    window.SOHSearch?.recent.add(query);
    closePalette();
    navigate('search', {query, kind: searchFilters?.kind || 'all', searchFilters});
    $('#main')?.focus({preventScroll:true});
  }

  function renderSuggestions() {
    const jumps = typeof navPaletteEntries === 'function' ? navPaletteEntries() : [['home', 'Discover'], ['library', 'Library'], ['requests', 'Requests'], ['calendar', 'Calendar'], ['wanted', 'Wanted'], ['watchlist', 'Watchlist']];
    const picks = hero.items.slice(0, 4);
    const recentQueries = (window.SOHSearch ? SOHSearch.recent.list() : []).slice(0, 4);
    palette.results = [
      ...recentQueries.map((query) => ({type: 'recent', query})),
      ...picks.map((item) => ({type: 'title', item, group: recentQueries.length ? 'Featured' : ''})),
      ...jumps.map(([view, label]) => ({type: 'nav', view, label})),
    ];
    $('#cine-palette-heading').textContent = recentQueries.length ? 'Recent searches & shortcuts' : picks.length ? 'Featured & shortcuts' : 'Jump to';
    paintResults();
  }

  async function searchPalette() {
    if (!palette.node?.open) return;
    const query = palette.input.value;
    if (!validPaletteQuery()) return;
    palette.controller?.abort();
    const controller = new AbortController(); palette.controller = controller;
    const flow = `${paletteFlow}-${++palette.sequence}`;
    $('#cine-palette-status').textContent = 'Searching…';
    try {
      let revision = null;
      do {
        const data = window.SOHSearch
          ? await SOHSearch.search(query, {kind: 'all', flow, since: revision, signal: controller.signal})
          : await accountApi('/api/search?' + new URLSearchParams({q: query.trim(), kind: 'all', progressive: '1', flow, ...(revision === null ? {} : {since: String(revision)})}), {signal: controller.signal});
        if (controller.signal.aborted || palette.controller !== controller || query !== palette.input.value || !palette.node.open) return;
        revision = data.revision ?? null;
        if (!data.unchanged) {
          const items = (data.items || []).slice();
          for (const item of items) state.cards.set(item.catalogId, item);
          const grouped = window.SOHSearch ? SOHSearch.groups(items)
            : [{kind: '', label: '', items}];
          const shown = [];
          for (const group of grouped) {
            for (const item of group.items.slice(0, 12)) {
              if (shown.length >= 12) break;
              shown.push({type: 'title', item, group: grouped.length > 1 ? group.label : ''});
            }
            if (shown.length >= 12) break;
          }
          const selected = palette.results[palette.active]?.item?.catalogId;
          palette.results = shown;
          palette.active = selected == null ? -1 : shown.findIndex(entry => entry.item.catalogId === selected);
          $('#cine-palette-heading').textContent = items.length
            ? (grouped.length > 1 ? grouped.map((group) => group.items.length + ' ' + group.label.toLowerCase()).join(' · ') : `${items.length} ${items.length === 1 ? 'match' : 'matches'}`)
            : data.pending ? 'Searching sources…' : `No results for “${query}”`;
          paintResults(query);
        }
        $('#cine-palette-status').textContent = data.pending ? 'More sources loading…' : '';
        if (!data.pending) break;
        await new Promise(resolve => { const finish = () => { clearTimeout(timer); controller.signal.removeEventListener('abort', finish); resolve(); }; const timer = setTimeout(finish, Math.min(1200, Math.max(250, data.retryAfterMs || 500))); controller.signal.addEventListener('abort', finish, {once: true}); });
      } while (!controller.signal.aborted);
    } catch (error) {
      if (error.name === 'AbortError' || controller.signal.aborted || palette.controller !== controller || query !== palette.input.value || !palette.node.open) return;
      $('#cine-palette-status').textContent = error.message;
    }
  }

  function renderResultRow(item, index) {
    const canRequest = !!state.user && (!window.SOHSearch || !SOHSearch.isUpcoming(item));
    if (window.SOHSearch) return SOHSearch.rowMarkup(item, {index, requestable: canRequest});
    const status = statusOf(item), cover = safeImage(item.cover);
    const meta = [labels[item.kind] || item.kind, item.year || (item.authors || []).slice(0, 1).join('')].filter(Boolean).map(escape).join(' · ');
    return `<li role="option" id="cine-option-${index}" data-index="${index}" class="cine-option">
      <span class="cine-option-cover">${cover ? `<img src="${escape(cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">` : icon(item.kind === 'anime' ? 'spark' : item.kind)}</span>
      <span class="cine-option-copy"><strong>${escape(item.title)}</strong><small>${meta}</small></span>
      <span class="cine-option-side">${pill(status, true)}${canRequest && !status ? `<button type="button" class="cine-mini-request" data-cine-request="${Number(item.catalogId)}" aria-label="Request ${escape(item.title)}">+ Request</button>` : ''}</span>
    </li>`;
  }

  function paintResults(query = '') {
    let lastGroup = null;
    const rows = palette.results.map((entry, index) => {
      if (entry.type === 'nav') return `<li role="option" id="cine-option-${index}" data-index="${index}" class="cine-option cine-option-nav"><span class="cine-option-glyph" aria-hidden="true">↗</span><span class="cine-option-copy"><strong>${escape(entry.label)}</strong></span></li>`;
      if (entry.type === 'recent') return `<li role="option" id="cine-option-${index}" data-index="${index}" class="cine-option cine-option-nav"><span class="cine-option-glyph" aria-hidden="true">↺</span><span class="cine-option-copy"><strong>${escape(entry.query)}</strong><small>Recent search</small></span></li>`;
      const heading = entry.group && entry.group !== lastGroup ? `<li class="cine-palette-group" role="presentation">${escape(entry.group)}</li>` : '';
      lastGroup = entry.group || lastGroup;
      return heading + renderResultRow(entry.item, index);
    }).join('');
    const empty = palette.results.length ? '' : `<li class="cine-palette-empty" role="presentation"><strong>${query ? `No results for “${escape(query)}”` : 'Search everything'}</strong><small>${query ? 'Try another spelling, or open the search page to filter by type, year and availability.' : 'Films, shows, books and authors — results appear as you type.'}</small></li>`;
    palette.list.innerHTML = rows + empty;
    highlight();
  }

  function move(step) {
    if (!palette.results.length) return;
    palette.active = palette.active < 0 ? (step > 0 ? 0 : palette.results.length - 1)
      : (palette.active + step + palette.results.length) % palette.results.length;
    highlight();
  }
  function highlight() {
    const options = [...palette.list.querySelectorAll('[role=option]')];
    options.forEach((node, index) => node.setAttribute('aria-selected', String(index === palette.active)));
    const current = options[palette.active];
    if (current) { palette.input.setAttribute('aria-activedescendant', current.id); current.scrollIntoView({block: 'nearest'}); }
    else palette.input.removeAttribute('aria-activedescendant');
  }
  function activate(index) {
    const entry = palette.results[index];
    if (!entry) return;
    if (window.SOHSearch && palette.query) SOHSearch.recent.add(palette.query);
    if (entry.type === 'recent') { palette.input.value = entry.query; resetPaletteQuery(); searchPalette(); palette.input.focus(); return; }
    closePalette();
    if (entry.type === 'nav') navigate(entry.view, {query: ''});
    else showDetails(entry.item.catalogId);
  }

  async function quickRequest(identity, button) {
    const item = state.cards.get(identity);
    if (!item) return;
    if (['tv', 'anime'].includes(item.kind)) { closePalette(); await showSeasonPicker(identity); return; }
    button.disabled = true; button.textContent = 'Requesting…';
    try {
      const result = await api('/api/requests', {method: 'POST', body: {catalogId: identity}});
      item.requestedGlobally = true;
      button.replaceWith(document.createRange().createContextualFragment(pill({kind: result.status === 'pending' ? 'pending' : 'requested'}, true)));
      toast(result.message);
      refreshCardPills();
    } catch (error) { button.disabled = false; button.textContent = 'Request'; toast(error.message); }
  }

  /* ------------------------------------------------------------------ */
  /* Live queue pill                                                    */
  /* ------------------------------------------------------------------ */
  const queue = {
    timer: null, items: [], busy: false,
    soon() { clearTimeout(this.timer); this.timer = setTimeout(() => this.refresh(), 1200); },
    async refresh() {
      clearTimeout(this.timer);
      const version = syncAccount();
      if (!signedIn() || document.hidden) { this.timer = setTimeout(() => this.refresh(), 30000); return; }
      if (this.busy) return;
      this.busy = true;
      try {
        const data = await accountApi('/api/requests?page=1&per_page=40');
        if (version !== generation) return;
        const rows = [...(data.items || []), ...(data.collections || []).flatMap((group) => group.items || [])];
        queued.clear();
        this.items = rows.filter((row) => ACTIVE.includes(row.state) || row.transfers?.length).sort((a, b) => ACTIVE.indexOf(a.state) - ACTIVE.indexOf(b.state));
        for (const row of rows) if (row.state === 'pending') queued.set(Number(row.catalogId), {state: row.state});
        for (const row of this.items) if (ACTIVE.includes(row.state)) queued.set(Number(row.catalogId), {state: row.state, progress: Number(row.progress) || 0});
        window.dispatchEvent(new CustomEvent('soh-queue', {detail: {enabled: data.downloadsEnabled, items: this.items.map(row => ({title: row.title, state: row.state, progress: Number(row.progress) || 0}))}}));
        this.paint(data.downloadsEnabled);
        refreshCardPills();
      } catch { /* the pill keeps its last state; next poll retries */ }
      finally {
        if (version === generation) {
          this.busy = false;
          this.timer = setTimeout(() => this.refresh(), this.items.length ? 15000 : 60000);
        }
      }
    },
    paint(enabled) {
      const button = $('#cine-queue'), count = this.items.length;
      button.classList.toggle('is-active', count > 0);
      button.querySelector('.cine-queue-label').textContent = count ? `${count} active` : enabled === false ? 'Paused' : 'Queue idle';
      button.setAttribute('aria-label', count ? `${count} active requests. Show queue` : 'Request queue. Show details');
      const list = $('#cine-queue-list');
      const focusedTitle = list.contains(document.activeElement) ? document.activeElement.dataset.title : null;
      list.innerHTML = count ? this.items.slice(0, 8).map((row) => {
        const value = Math.max(0, Math.min(100, Number(row.progress) || 0));
        const individual=Array.isArray(row.transfers) && row.transfers.length>0;
        const showBar = !individual && row.state === 'importing';
        return `<li><button type="button" class="cine-queue-row" data-title="${Number(row.catalogId)}">
          <span class="cine-queue-top"><strong>${escape(row.title)}</strong><span>${showBar ? Math.round(value) + '%' : escape(STATE_LABELS[row.state] || row.state)}</span></span>
          ${individual ? requestTransfer(row) : showBar ? `<span class="cine-progress" role="progressbar" aria-label="${escape(row.title)} progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(value)}" data-progress="${value}"><span></span></span>` : ''}
          <small>${escape(row.message || labels[row.kind] || '')}</small></button></li>`;
      }).join('') : `<li class="cine-queue-empty">${enabled === false ? 'New downloads are paused by an administrator. Saved requests start when they resume.' : 'Nothing is downloading right now.'}</li>`;
      list.querySelectorAll('[data-progress]').forEach((bar) => bar.style.setProperty('--cine-progress', bar.dataset.progress + '%'));
      if (focusedTitle) (list.querySelector(`[data-title="${CSS.escape(focusedTitle)}"]`) || $('#cine-queue-pop .panel-close')).focus();
      const rail = document.querySelector('#sidebar [data-nav="requests"]');
      rail?.classList.toggle('cine-has-activity', count > 0);
      const badge = rail?.querySelector('[data-request-count]');
      if (badge) { badge.hidden = count < 1; badge.textContent = count > 9 ? '9+' : String(count); }
    },
  };

  function toggleQueue(open) {
    const pop = $('#cine-queue-pop'), button = $('#cine-queue');
    const next = open ?? pop.hidden;
    if (next) pop.hidden = false;
    setTopPanel(pop, button, next);
    pop.hidden = !next;
    if (next) queue.refresh();
  }

  /* ------------------------------------------------------------------ */
  /* Top switcher, rail and view state                                  */
  /* ------------------------------------------------------------------ */
  const GROUPS = {all: null, watch: ['movie', 'tv', 'anime'], read: ['book', 'manga', 'manhwa', 'comic', 'webtoon'], listen: ['audiobook']};
  function paintSwitch() {
    const select = $('#cine-group-select');
    if (!select) return; // the hybrid top bar no longer carries the group switcher
    const kinds = availableKinds();
    for (const option of select.options) option.hidden = !!GROUPS[option.value] && !GROUPS[option.value].some(kind => kinds.includes(kind));
    select.value = state.homeGroup || 'all';
    document.querySelectorAll('[data-cine-group]').forEach((button) => {
      const group = button.dataset.cineGroup;
      button.hidden = !!GROUPS[group] && !GROUPS[group].some((kind) => kinds.includes(kind));
      const active = state.view === 'home' && (state.homeGroup || 'all') === group;
      button.classList.toggle('active', active); button.setAttribute('aria-pressed', String(active));
    });
  }

  let railIntroPlayed = false;
  function revealRailLogo(sidebar) {
    const brand=sidebar.querySelector('.cine-rail-brand'),image=brand?.querySelector('.cine-rail-wordmark img');
    if(!image || reduceMotion.matches)return;
    const play=()=>{
      if(!brand.isConnected || reduceMotion.matches || document.body.classList.contains('cine-rail-closing') || !(document.body.classList.contains('cine-rail-pinned') || sidebar.matches(':hover,:focus-within')))return;
      railIntroPlayed=true;
      const symbol=brand.querySelector('.cine-rail-symbol'),wordmark=brand.querySelector('.cine-rail-wordmark');
      for(const node of [symbol,wordmark])for(const animation of node.getAnimations())animation.cancel();
      symbol.animate([{opacity:1,transform:'none'},{opacity:0,transform:'translateX(-8px) scale(.88)'}],{duration:600,easing:'ease-in-out'});
      wordmark.animate([{opacity:0,clipPath:'inset(0 100% 0 0)',transform:'translateX(-8px) scale(.98)'},{opacity:1,clipPath:'inset(0)',transform:'none'}],{duration:1120,delay:180,easing:'cubic-bezier(.2,.8,.2,1)',fill:'backwards'});
    };
    if(image.complete && image.naturalWidth)play();else image.addEventListener('load',play,{once:true});
  }
  function pinRail() {
    const sidebar = $('#sidebar');
    /* The hybrid shell keeps the top bar and the fixed sidebar; no rail pin or rail brand. */
    if (document.body.classList.contains('hybrid')) return;
    if (!sidebar || sidebar.querySelector('.cine-rail-pin')) return;
    if(!sidebar.dataset.railMotion){
      sidebar.dataset.railMotion='true';
      sidebar.addEventListener('pointerleave',()=>document.body.classList.remove('cine-rail-closing'));
      sidebar.addEventListener('focusin',()=>document.body.classList.remove('cine-rail-closing'));
    }
    const pinned = document.body.classList.contains('cine-rail-pinned');
    if (!sidebar.querySelector('.cine-rail-brand')) sidebar.insertAdjacentHTML('afterbegin', '<a class="cine-rail-brand" href="/" data-nav="home" aria-label="Stories on Hand home"><img class="cine-rail-symbol" src="/brand-assets/stories-icon.png" alt="" width="32" height="32"><span class="cine-rail-wordmark" aria-hidden="true"><img src="/assets/stories-full-name-horizontal-v1.png" alt="" width="2172" height="724" decoding="async"></span></a>');
    (sidebar.querySelector('.sidebar-footer')||sidebar).insertAdjacentHTML('beforeend', `<button type="button" class="cine-rail-pin" aria-pressed="${pinned}" aria-label="${pinned ? 'Collapse navigation' : 'Keep navigation open'}" title="${pinned ? 'Collapse navigation' : 'Keep navigation open'}"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg><span>${pinned ? 'Collapse' : 'Keep open'}</span></button>`);
    const requests = sidebar.querySelector('[data-nav="requests"]');
    requests?.classList.toggle('cine-has-activity', queue.items.length > 0);
    if(pinned && !railIntroPlayed)revealRailLogo(sidebar);
  }

  document.addEventListener('storiesonhand:media-types-changed',()=>{if(palette.node?.open)closePalette();hero.items=[];hero.settled=false;});
  function onRender() {
    document.body.classList.toggle('cine-view-home', state.view === 'home');
    paintSwitch();
    if (state.view === 'home') { mountHero(); collectHero(); loadWatchlist(); }
    else if (!$('#detail-dialog').open) html.style.removeProperty('--cine-ambient');
  }

  /* ------------------------------------------------------------------ */
  /* Wiring                                                             */
  /* ------------------------------------------------------------------ */
  function start() {
    document.body.classList.add('cine');
    const savedPin=store.get('rail-pinned');
    const wide=matchMedia('(min-width:1200px)').matches;
    const tablet=matchMedia('(min-width:761px) and (max-width:1199px)').matches;
    if (savedPin === '1' || (savedPin == null && (wide || tablet))) document.body.classList.add('cine-rail-pinned');
    buildPalette();

    new MutationObserver(onRender).observe($('#main'), {childList: true});
    new MutationObserver(() => { if (state.view === 'home') collectHero(); })
      .observe($('#main'), {childList: true, subtree: true});
    new MutationObserver(pinRail).observe($('#sidebar'), {childList: true});
    window.addEventListener('storiesonhand:account-changed', () => syncAccount(true));
    new MutationObserver(() => { syncAccount(); if (signedIn()) { onRender(); pinRail(); queue.refresh(); } })
      .observe($('#application'), {attributes: true, attributeFilter: ['hidden']});

    document.getElementById('topbar-search')?.addEventListener('click', () => openPalette());
    $('#cine-group-select')?.addEventListener('change', event => { state.homeGroup = event.target.value; navigate('home'); });
    bindTopPanel($('#cine-queue-pop'), () => toggleQueue(false));
    $('#cine-queue').addEventListener('click', (event) => { event.stopPropagation(); toggleQueue(); });
    $('#cine-queue-pop').addEventListener('click', (event) => { if (event.target.closest('[data-title],[data-nav]')) toggleQueue(false); });

    document.addEventListener('click', async (event) => {

      const group = event.target.closest('[data-cine-group]');
      if (group) {
        state.homeGroup = group.dataset.cineGroup;
        if (state.view === 'home') render(); else navigate('home', {query: ''});
        return;
      }
      const dot = event.target.closest('[data-cine-hero]');
      if (dot) { hero.index = Number(dot.dataset.cineHero); paintHero(); hero.node.querySelector(`[data-cine-hero="${hero.index}"]`)?.focus(); return; }
      const save = event.target.closest('[data-cine-save]');
      if (save) {
        const identity = Number(save.dataset.cineSave), enabled = !saved.has(identity);
        save.disabled = true;
        try { const result = await accountApi(`/api/catalog/${identity}/watchlist`, {method: 'POST', body: {enabled}}); enabled ? saved.add(identity) : saved.delete(identity); toast(result.message); paintHero(); }
        catch (error) { toast(error.message); save.disabled = false; }
        return;
      }
      const pin = event.target.closest('.cine-rail-pin');
      if (pin) {
        const pinned = document.body.classList.toggle('cine-rail-pinned');
        const sidebar=$('#sidebar');
        for(const node of sidebar.querySelectorAll('.cine-rail-symbol,.cine-rail-wordmark'))for(const animation of node.getAnimations())animation.cancel();
        document.body.classList.toggle('cine-rail-closing',!pinned);
        store.set('rail-pinned', pinned ? '1' : '0');
        pin.remove(); pinRail();
        if(pinned)revealRailLogo(sidebar);else $('#main').focus({preventScroll:true});
      }
    });

    // Capture phase so "/" opens the palette instead of app.js's inline search focus.
    window.addEventListener('keydown', (event) => {
      if (!signedIn()) return;
      if ($('.top-panel[open]')) {
        if (event.key === '/' || ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k')) {
          event.preventDefault(); event.stopImmediatePropagation();
        }
        return;
      }
      const typing = /INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName || '') || document.activeElement?.isContentEditable;
      if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === 'k') {
        event.preventDefault(); event.stopImmediatePropagation();
        palette.node.open ? closePalette() : openPalette();
      } else if (event.key === '/' && !typing && !palette.node.open) {
        event.preventDefault(); event.stopImmediatePropagation();
        openPalette();
      }
    }, true);

    $('#detail-dialog').addEventListener('close', () => {
      const item = hero.items[hero.index];
      if (state.view === 'home' && item) light(item); else html.style.removeProperty('--cine-ambient');
    });
    document.addEventListener('visibilitychange', () => { if (!document.hidden) queue.refresh(); });
    reduceMotion.addEventListener?.('change', scheduleHero);
    if (signedIn()) { onRender(); pinRail(); queue.refresh(); }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
})();
