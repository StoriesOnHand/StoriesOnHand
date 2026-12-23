'use strict';
/*
 * Hybrid UI shell (A Marquee + B Ledger, clean).
 *
 * Structural companions to app.js + hybrid.css:
 *  - marks <body> so the top navigation and full-width main replace the rail
 *  - keeps the "More" overflow menu closed after navigating or clicking away
 *  - renders the one-line queue/status strip beneath the Discover hero from the
 *    same /api/requests payload the queue popover uses
 *  - wires the rail filter facet controls on Library (see applyLibraryFacets)
 *
 * CSP note: no inline styles are emitted in markup; dynamic values use
 * element.style.setProperty.
 */
(() => {
  const html = document.documentElement;
  document.body.classList.add('hybrid');

  /* ---------------- "More" overflow menu ---------------- */
  document.addEventListener('click', (event) => {
    const more = document.querySelector('#primary-nav .pnav-more');
    if (more && !event.target.closest('#primary-nav .pnav-more')) more.open = false;
    if (event.target.closest('#primary-nav [data-nav]') && more) more.open = false;
    const help = event.target.closest('[data-hybrid-help]');
    if (help) { if (more) more.open = false; const trigger = document.querySelector('#sidebar-help') || document.querySelector('#mobile-sheet-help'); trigger?.click(); }
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') { const more = document.querySelector('#primary-nav .pnav-more'); if (more) more.open = false; }
  });

  /* ---------------- Discover queue strip ---------------- */
  const ACTIVE = ['submitting', 'downloading', 'importing', 'searching', 'queued', 'retrying', 'expanding', 'uncertain'];
  const STATE_LABELS = {submitting: 'sending', downloading: 'downloading', importing: 'importing', searching: 'finding a copy',
    queued: 'queued', retrying: 'retrying', expanding: 'preparing', uncertain: 'checking client'};
  const queue = {items: [], enabled: true, node: null};

  function paintStrip() {
    if (state.view !== 'home') { queue.node?.remove(); queue.node = null; return; }
    const hero = document.querySelector('#cine-hero');
    if (!hero) return;
    if (!queue.node || !queue.node.isConnected) {
      queue.node = document.createElement('div');
      queue.node.id = 'queue-strip';
      queue.node.className = 'queue-strip';
      queue.node.setAttribute('aria-label', 'Request queue');
      hero.insertAdjacentElement('afterend', queue.node);
    }
    const rows = queue.items.slice(0, 2);
    const body = rows.length
      ? rows.map((row, index) => {
          const value = Math.round(Number(row.progress) || 0);
          const detail = row.state === 'downloading' && value ? `${STATE_LABELS[row.state] || row.state} ${value}%` : (STATE_LABELS[row.state] || row.state);
          return `${index ? '<span class="q-sep" aria-hidden="true">|</span>' : ''}<span class="q-item"><b>${escape(row.title)}</b> — ${escape(detail)}</span>`;
        }).join('')
      : `<span class="q-item">${queue.enabled === false ? 'New downloads are paused.' : 'Nothing downloading right now.'}</span>`;
    queue.node.innerHTML = `<b>In queue</b>${body}<button type="button" class="q-more" data-queue-open>Open queue →</button>`;
    queue.node.hidden = false;
  }

  function setQueue(data) {
    const rows = [...(data.items || []), ...(data.collections || []).flatMap((group) => group.items || [])];
    queue.enabled = data.downloadsEnabled !== false;
    queue.items = rows.filter((row) => ACTIVE.includes(row.state) || row.transfers?.length)
      .sort((a, b) => ACTIVE.indexOf(a.state) - ACTIVE.indexOf(b.state));
    paintStrip();
  }

  window.addEventListener('soh-queue', (event) => setQueue(event.detail || {}));

  /* Fallback poll so the strip paints even if the queue popover never opened. */
  async function refreshStrip() {
    try {
      if (!state.user || document.querySelector('#application').hidden) return;
      const response = await fetch('/api/requests?page=1&per_page=40', {credentials: 'same-origin', headers: {Accept: 'application/json'}});
      if (!response.ok) return;
      const data = await response.json();
      const rows = [...(data.items || []), ...(data.collections || []).flatMap((group) => group.items || [])];
      setQueue({enabled: data.downloadsEnabled, items: rows.map((row) => ({title: row.title, state: row.state, progress: Number(row.progress) || 0, transfers: row.transfers}))});
    } catch { /* the strip keeps its last state */ }
  }
  setTimeout(refreshStrip, 2500);
  setInterval(refreshStrip, 20000);

  document.addEventListener('click', (event) => {
    if (event.target.closest('[data-queue-open]')) { event.stopPropagation(); document.querySelector('#cine-queue')?.click(); }
  });


  /* ---------------- Hover-only Request affordance on Discover tiles ---------------- */
  function decorateCards() {
    if (state.view !== 'home') return;
    document.querySelectorAll('#main .card-row .media-card[data-title]').forEach((card) => {
      if (card.querySelector('.hx-tile-request')) return;
      const id = Number(card.dataset.title);
      const item = state.cards.get(id) || state.cards.get(String(card.dataset.title));
      if (!item || item.inLibrary || item.requestedGlobally) return;
      const poster = card.querySelector('.poster');
      if (!poster) return;
      const action = document.createElement('span');
      action.className = 'hx-tile-request';
      action.setAttribute('role', 'button');
      action.tabIndex = 0;
      action.dataset.hxRequest = String(id);
      action.setAttribute('aria-label', 'Request ' + item.title);
      action.textContent = 'Request';
      poster.appendChild(action);
    });
  }

  document.addEventListener('click', async (event) => {
    const action = event.target.closest('[data-hx-request]');
    if (!action) return;
    event.preventDefault();
    event.stopPropagation();
    const id = Number(action.dataset.hxRequest);
    const item = state.cards.get(id) || state.cards.get(String(id));
    if (action.getAttribute('aria-disabled') === 'true') return;
    /* One sheet, ready defaults, one Confirm (request-sheet.js). */
    if (typeof openRequestSheet === 'function') { openRequestSheet(id); return; }
    if (item && ['tv', 'anime'].includes(item.kind)) { showDetails(id); return; }
    action.setAttribute('aria-disabled', 'true');
    action.textContent = 'Requesting…';
    try {
      const result = await api('/api/requests', {method: 'POST', body: {catalogId: id}});
      action.textContent = 'Requested';
      toast(result.message);
    } catch (error) {
      action.removeAttribute('aria-disabled');
      action.textContent = 'Request';
      toast(error.message);
    }
  }, true);

  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const action = event.target.closest?.('[data-hx-request]');
    if (!action) return;
    event.preventDefault();
    event.stopPropagation();
    action.click();
  }, true);

  setTimeout(decorateCards, 3000);
  setInterval(decorateCards, 15000);

  /* Keep the strip mounted across re-renders and view changes. */
  const observer = new MutationObserver(() => {
    decorateCards();
    if (state.view === 'home') {
      const hero = document.querySelector('#cine-hero');
      if (hero && queue.node && !queue.node.isConnected) hero.insertAdjacentElement('afterend', queue.node);
      paintStrip();
    } else if (queue.node?.isConnected) { queue.node.remove(); queue.node = null; }
  });
  const main = document.querySelector('#main');
  if (main) observer.observe(main, {childList: true});
})();
