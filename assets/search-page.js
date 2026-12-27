'use strict';
/*
 * /search page: filter rail + poster grid / list, driven by the shared
 * SOHSearch core (search-core.js) so the overlay and the page use the same
 * query, status wording and result markup.
 *
 * URL is the pg: /search?q=dune&kind=movie&genre=science%20fiction&
 * decade=2020&rating=7&availability=library&sort=rating&view=list
 */
(() => {
  const S = () => window.SOHSearch;
  const PAGE_KINDS = ['movie', 'tv', 'anime', 'book', 'audiobook', 'comic', 'manga', 'manhwa', 'webtoon'];
  const GENRE_FACET_SET = new Set(['science fiction', 'fantasy', 'adventure', 'action', 'drama', 'mystery', 'thriller',
    'horror', 'comedy', 'romance', 'animation', 'crime', 'documentary', 'family', 'history', 'music', 'war', 'western',
    'biography', 'classic', 'young adult', 'fiction', 'comics', 'manga', 'manhwa', 'webtoon', 'kids', 'reality',
    'action & adventure', 'sci-fi & fantasy', 'science fiction & fantasy', 'war & politics', 'tv movie', 'soap', 'talk', 'news']);
  const pg = {query: '', filters: {}, allItems: [], pending: false, error: '', main: null, controller: null, timer: null};

  const esc = (value) => S()?.escape ? S().escape(value) : String(value == null ? '' : value);
  const kindLabel = (kind) => S()?.kindLabel ? S().kindLabel(kind) : kind;

  function wait(ms, signal) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { cleanup(); resolve(); }, ms);
      const abort = () => { clearTimeout(timer); cleanup(); reject(new DOMException('Aborted', 'AbortError')); };
      const cleanup = () => signal?.removeEventListener('abort', abort);
      if (signal?.aborted) return abort();
      signal?.addEventListener('abort', abort, {once: true});
    });
  }

  function urlFor() {
    return S().writeQuery({query: pg.query, filters: pg.filters});
  }
  function writeUrl(push) {
    const url = urlFor();
    if (push) history.pushState(null, '', url); else history.replaceState(null, '', url);
  }

  function filterCount() {
    const f = pg.filters;
    let count = 0;
    if (f.kind && f.kind !== 'all') count++;
    if (f.genre) count++;
    if (f.decade) count++;
    if (f.rating) count++;
    if (f.availability) count++;
    return count;
  }
  const stateHasKind = () => !!(pg.filters.kind && pg.filters.kind !== 'all');

  function yearOf(item) {
    const n = parseInt(String(item.year == null ? '' : item.year).slice(0, 4), 10);
    return Number.isFinite(n) ? n : 0;
  }

  function visibleItems() {
    const f = pg.filters;
    const rows = (pg.allItems || []).filter((item) => {
      if (f.kind && f.kind !== 'all' && item.kind !== f.kind) return false;
      if (f.availability && !S().matchesAvailability(item, f.availability)) return false;
      if (f.genre && !S().itemGenres(item).some((genre) => genre.includes(String(f.genre).toLowerCase()))) return false;
      if (f.decade) {
        const year = yearOf(item);
        if (f.decade === 'earlier') { if (!(year && year < 1970)) return false; }
        else if (!(year >= Number(f.decade) && year <= Number(f.decade) + 9)) return false;
      }
      if (f.rating && (Number(item.rating) || 0) < Number(f.rating)) return false;
      return true;
    });
    const sort = f.sort || 'relevance';
    if (sort !== 'relevance') {
      rows.sort((a, b) => {
        if (sort === 'year') return yearOf(b) - yearOf(a) || (Number(b.rating) || 0) - (Number(a.rating) || 0);
        if (sort === 'rating') return (Number(b.rating) || 0) - (Number(a.rating) || 0) || yearOf(b) - yearOf(a);
        if (sort === 'popularity') return (Number(b.popularity) || 0) - (Number(a.popularity) || 0) || (Number(b.rating) || 0) - (Number(a.rating) || 0);
        if (sort === 'added') return (Number(b.catalogId) || 0) - (Number(a.catalogId) || 0);
        return 0;
      });
    }
    return rows;
  }

  function counts() {
    const kinds = new Map();
    const genres = new Map();
    const decades = new Map();
    const ratings = new Map([[7, 0], [8, 0], [9, 0]]);
    const avails = new Map([['library', 0], ['requested', 0], ['upcoming', 0], ['missing', 0]]);
    const canonicalGenre = (genre) => {
      if (!genre || /[(),]/.test(genre)) return '';
      const tidy = genre.trim().toLowerCase();
      if (tidy.length < 3 || tidy.length > 26) return '';
      return GENRE_FACET_SET.has(tidy) ? tidy : '';
    };
    for (const item of pg.allItems || []) {
      kinds.set(item.kind, (kinds.get(item.kind) || 0) + 1);
      const seenGenres = new Set();
      for (const raw of S().itemGenres(item)) {
        const genre = canonicalGenre(raw);
        if (genre && !seenGenres.has(genre)) { seenGenres.add(genre); genres.set(genre, (genres.get(genre) || 0) + 1); }
      }
      const year = yearOf(item);
      if (year) { const decade = Math.floor(year / 10) * 10; decades.set(decade, (decades.get(decade) || 0) + 1); }
      const rating = Number(item.rating) || 0;
      for (const min of [7, 8, 9]) if (rating >= min) ratings.set(min, ratings.get(min) + 1);
      if (item.inLibrary) avails.set('library', avails.get('library') + 1);
      else if (item.requestedGlobally) avails.set('requested', avails.get('requested') + 1);
      else if (S().isUpcoming(item)) avails.set('upcoming', avails.get('upcoming') + 1);
      else avails.set('missing', avails.get('missing') + 1);
    }
    return {kinds, genres, decades, ratings, avails};
  }

  function facet(key, title, options, current) {
    return `<fieldset class="hx-facet sx-facet"><legend>${esc(title)}</legend>${options.map(([value, label, count]) => `<label class="hx-opt${current === value ? ' on' : ''}"><input type="radio" name="sx-${key}" value="${esc(value)}" data-sx-filter="${key}"${current === value ? ' checked' : ''}><span>${esc(label)}</span>${pg.query.trim() && count != null ? `<small class="sx-count-badge">${count}</small>` : ''}</label>`).join('')}</fieldset>`;
  }

  function paintRail() {
    const rail = pg.main?.querySelector('#sx-rail');
    if (!rail) return;
    const f = pg.filters;
    const c = counts();
    const kindOptions = [['all', 'All types', (pg.allItems || []).length]];
    for (const kind of PAGE_KINDS) {
      if (c.kinds.has(kind) || f.kind === kind) kindOptions.push([kind, kindLabel(kind), c.kinds.get(kind) || 0]);
    }
    const genreOptions = [['', 'Any genre']].concat(
      [...c.genres.entries()].sort((a, b) => b[1] - a[1]).slice(0, 10).map(([genre, count]) => [genre, genre.replace(/\b\w/g, (ch) => ch.toUpperCase()), count])
    );
    const decadeOrder = [...c.decades.keys()].sort((a, b) => b - a).map((decade) => [String(decade), decade + 's', c.decades.get(decade)]);
    if (f.genre && !genreOptions.some(([key]) => key === f.genre)) genreOptions.push([f.genre, f.genre, 0]);
    if (f.decade && !decadeOrder.some(([key]) => key === f.decade)) decadeOrder.push([f.decade, f.decade === 'earlier' ? 'Before 1970' : f.decade + 's', 0]);
    const decadeOptions = [['', 'Any decade']].concat(decadeOrder);
    const ratingOptions = [['', 'Any rating'], ['7', '7+', c.ratings.get(7)], ['8', '8+', c.ratings.get(8)], ['9', '9+', c.ratings.get(9)]];
    const availOptions = [['', 'All titles', (pg.allItems || []).length]]
      .concat(S().AVAILABILITY.map((entry) => [entry.id, entry.label, c.avails.get(entry.id)]));
    rail.innerHTML = facet('kind', 'Type', kindOptions, f.kind || 'all')
      + facet('genre', 'Genre', genreOptions, f.genre || '')
      + facet('decade', 'Decade', decadeOptions, f.decade || '')
      + facet('rating', 'Rating', ratingOptions, f.rating || '')
      + facet('availability', 'Availability', availOptions, f.availability || '')
      + (filterCount() ? '<button type="button" class="sx-clear-all" data-sx-clear-all>Clear all filters</button>' : '');
  }

  function chips() {
    const f = pg.filters;
    const list = [];
    if (f.kind && f.kind !== 'all') list.push(['kind', kindLabel(f.kind)]);
    if (f.genre) list.push(['genre', String(f.genre).replace(/\b\w/g, (ch) => ch.toUpperCase())]);
    if (f.decade) list.push(['decade', f.decade === 'earlier' ? 'Before 1970' : f.decade + 's']);
    if (f.rating) list.push(['rating', f.rating + '+ rating']);
    if (f.availability) {
      const entry = S().AVAILABILITY.find((row) => row.id === f.availability);
      list.push(['availability', entry ? entry.label : f.availability]);
    }
    return list;
  }

  function paintHead(count) {
    const f = pg.filters;
    const countNode = pg.main?.querySelector('#sx-count');
    const chipRow = pg.main?.querySelector('#sx-active-row');
    const query = pg.query.trim();
    const filters = filterCount();
    let text = '';
    if (query.length >= 2) {
      text = `${count} ${count === 1 ? 'result' : 'results'} for “${query}”`;
      if (filters) text += ` · ${filters} ${filters === 1 ? 'filter' : 'filters'}`;
      if (pg.pending) text += ' · checking other sources…';
      if (pg.error && count) text += ' · some sources could not finish';
    } else if (query) {
      text = 'Keep typing — at least two letters';
    } else {
      text = 'Search movies, shows, anime and books';
    }
    if (countNode) countNode.textContent = text;
    if (chipRow) {
      const list = chips();
      chipRow.innerHTML = list.length
        ? list.map(([key, label]) => `<button type="button" class="sx-chip" data-sx-remove="${esc(key)}" aria-label="Remove ${esc(label)} filter">${esc(label)} <span aria-hidden="true">×</span></button>`).join('') + '<button type="button" class="sx-link" data-sx-clear-all>Clear all</button>'
        : '';
    }
    const sortSelect = pg.main?.querySelector('#sx-sort');
    if (sortSelect) sortSelect.value = f.sort || 'relevance';
  }

  function paint() {
    if (!pg.main) return;
    const host = pg.main.querySelector('#sx-results');
    if (!host) return;
    paintRail();
    const query = pg.query.trim();
    if (query.length < 2) {
      paintHead(0);
      host.innerHTML = `<div class="sx-empty sx-empty-page"><h2>What are you looking for?</h2><p>Type at least two letters. Results update as you type — no need to press Enter. Search covers movies, TV, anime, books and your local catalog.</p></div>`;
      return;
    }
    const rows = visibleItems();
    paintHead(rows.length);
    if (!rows.length) {
      if (pg.error) {
        host.innerHTML = `<div class="sx-empty sx-empty-page"><h2>Search could not finish</h2><p>${esc(pg.error)}</p></div>`;
        return;
      }
      const filters = filterCount();
      if (pg.pending && !(pg.allItems || []).length) {
        host.innerHTML = `<div class="sx-empty sx-empty-page"><h2>Searching for “${esc(query)}”…</h2><p>Checking your catalog and other sources.</p></div>`;
        return;
      }
      const typeText = pg.filters.kind && pg.filters.kind !== 'all' ? ` in ${kindLabel(pg.filters.kind)}` : '';
      const headline = filters
        ? `No results for “${esc(query)}”${typeText}${filters > 1 ? ' with the current filters' : ''}`
        : `No results for “${esc(query)}”${typeText}`;
      const actions = [];
      const kindOnly = filters === 1 && stateHasKind();
      if (stateHasKind()) actions.push('<button type="button" class="secondary" data-sx-all-types>Try all types</button>');
      if (filters && !kindOnly) actions.push('<button type="button" class="primary" data-sx-clear-all>Clear filters</button>');
      host.innerHTML = `<div class="sx-empty sx-empty-page"><h2>${headline}</h2><p>Check the spelling, try a shorter part of the title, or widen the filters.</p>${actions.length ? `<div class="sx-empty-actions">${actions.join('')}</div>` : ''}</div>`;
      return;
    }
    const view = pg.filters.view === 'list' ? 'list' : 'grid';
    if (view === 'list') {
      host.innerHTML = `<ul class="soh-results sx-list" aria-label="Search results">${rows.map(S().comparisonRowMarkup).join('')}</ul>`;
    } else {
      host.innerHTML = `<div class="sx-grid">${rows.map((item) => S().gridMarkup(item)).join('')}</div>`;
    }
  }

  async function fetchSearch(query, {signal} = {}) {
    const flow = 'sp-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 8);
    let revision = null;
    const deadline = Date.now() + 30_000;
    do {
      const data = await S().search(query, {kind: 'all', flow, since: revision, signal});
      if (signal?.aborted) throw new DOMException('Aborted', 'AbortError');
      if (!data.unchanged) {
        if (typeof state !== 'undefined' && state.cards) {
          for (const item of data.items || []) state.cards.set(item.catalogId, item);
        }
        pg.allItems = data.items || [];
        pg.pending = !!data.pending;
        paint();
      }
      if (data.revision !== null && data.revision !== undefined) revision = data.revision;
      if (!data.pending) return;
      await wait(Math.min(900, Math.max(140, Number(data.retryAfterMs) || 200)), signal);
    } while (Date.now() < deadline);
    throw new Error('Some search sources took too long. Please try again.');
  }

  async function run() {
    pg.controller?.abort();
    const query = pg.query.trim();
    if (query.length < 2) {
      pg.allItems = [];
      pg.pending = false;
      paint();
      return;
    }
    const controller = new AbortController();
    pg.controller = controller;
    pg.pending = true;
    pg.error = '';
    paint();
    try {
      await fetchSearch(query, {signal: controller.signal});
      if (pg.controller === controller) {
        pg.pending = false;
        if (typeof S().recent?.add === 'function') S().recent.add(query);
        paint();
      }
    } catch (error) {
      if (pg.controller !== controller) return; // a newer run owns the pg
      if (error.name === 'AbortError') { pg.pending = false; paint(); return; } // never strand the page on a stale request
      pg.pending = false;
      pg.error = error.message || 'Please try again.';
      paint();
    }
  }

  function persistView() {
    try { localStorage.setItem('soh-search-view', pg.filters.view === 'list' ? 'list' : 'grid'); } catch { /* optional */ }
  }
  function setFilter(key, value, push = true) {
    pg.filters[key] = value;
    if (!value || (key === 'kind' && value === 'all')) delete pg.filters[key];
    if (key === 'view') persistView();
    writeUrl(push);
    paint();
  }
  function clearFilters(push = true) {
    for (const key of ['kind', 'genre', 'decade', 'rating', 'availability']) delete pg.filters[key];
    writeUrl(push);
    paint();
  }

  function bind() {
    // Scope listeners to this mount, not the persistent app <main>.
    const main = pg.main.querySelector('.sx-page');
    const input = main.querySelector('#sx-page-input');
    const form = main.querySelector('#sx-page-form');
    const clearButton = main.querySelector('#sx-clear-q');
    function editQuery() {
      clearTimeout(pg.timer);
      pg.controller?.abort();
      pg.controller = null;
      pg.query = input.value;
      pg.allItems = [];
      pg.pending = pg.query.trim().length >= S().MIN_QUERY;
      pg.error = '';
      clearButton?.toggleAttribute('hidden', !input.value);
      paint();
    }
    function queueEdit() {
      editQuery();
      pg.timer = setTimeout(() => { writeUrl(false); run(); }, 220);
    }
    input?.addEventListener('input', (event) => { if (event.isComposing) editQuery(); else queueEdit(); });
    input?.addEventListener('compositionend', queueEdit);
    form?.addEventListener('submit', (event) => {
      event.preventDefault();
      editQuery();
      if (urlFor() !== location.pathname + location.search) writeUrl(true);
      run();
    });
    clearButton?.addEventListener('click', () => {
      input.value = '';
      clearButton.hidden = true;
      input.dispatchEvent(new Event('input', {bubbles: true}));
      input.focus();
    });
    main.addEventListener('change', (event) => {
      const filter = event.target.closest('[data-sx-filter]');
      if (filter) { setFilter(filter.dataset.sxFilter, filter.value); return; }
      if (event.target.id === 'sx-sort') { setFilter('sort', event.target.value === 'relevance' ? '' : event.target.value); }
    });
    main.addEventListener('click', async (event) => {
      const viewButton = event.target.closest('[data-sx-view]');
      if (viewButton) {
        setFilter('view', viewButton.dataset.sxView);
        main.querySelectorAll('[data-sx-view]').forEach((node) => node.setAttribute('aria-pressed', String(node.dataset.sxView === (pg.filters.view === 'list' ? 'list' : 'grid'))));
        return;
      }
      const remove = event.target.closest('[data-sx-remove]');
      if (remove) { setFilter(remove.dataset.sxRemove, '', true); return; }
      if (event.target.closest('[data-sx-clear-all]')) { clearFilters(true); return; }
      if (event.target.closest('[data-sx-all-types]')) { setFilter('kind', 'all', true); return; }

      const requestButton = event.target.closest('[data-search-request]');
      const tileAction = event.target.closest('[data-search-action]');
      const resultNode = event.target.closest('[data-result]');
      if (!resultNode) return;
      const id = Number(resultNode.dataset.result);
      if (!id) return;
      const wantsRequest = requestButton || (tileAction && tileAction.dataset.searchAction === 'request');
      if (wantsRequest) {
        event.preventDefault();
        event.stopPropagation();
        if (typeof openRequestSheet === 'function') { await openRequestSheet(id); }
        else {
          try { const result = await api('/api/requests', {method: 'POST', body: {catalogId: id}}); toast(result.message || 'Requested.'); }
          catch (error) { toast(error.message); }
        }
        return;
      }
      event.preventDefault();
      if (typeof showDetails === 'function') showDetails(id);
    });
  }

  function unmount() {
    clearTimeout(pg.timer);
    pg.controller?.abort();
    pg.controller = null;
    pg.main = null;
  }

  function mount(main) {
    unmount();
    pg.main = main;
    const parsed = S().readQuery(location.search);
    pg.query = parsed.query;
    pg.filters = Object.assign({}, parsed.filters || {});
    if (pg.filters.kind === 'all') delete pg.filters.kind;
    if (!pg.filters.view) {
      try { if (localStorage.getItem('soh-search-view') === 'list') pg.filters.view = 'list'; } catch { /* optional */ }
    } else {
      persistView();
    }
    pg.allItems = [];
    pg.pending = false;
    pg.error = '';
    const view = pg.filters.view === 'list' ? 'list' : 'grid';
    const sortLabel = (S().SORTS.find((row) => row.id === (pg.filters.sort || 'relevance')) || {}).label || 'Relevance';
    main.innerHTML = `<section class="sx-page" aria-label="Search">
      <div class="hx-page-head sx-page-head">
        <div class="hx-title"><h1>Search</h1><span class="hx-sub" id="sx-count" role="status" aria-live="polite"></span></div>
        <div class="hx-head-actions">
          <div class="hx-view-toggle" role="group" aria-label="Result layout">
            <button type="button" data-sx-view="grid" aria-pressed="${view === 'grid'}">Poster</button>
            <button type="button" data-sx-view="list" aria-pressed="${view === 'list'}">List</button>
          </div>
        </div>
      </div>
      <form class="sx-searchbar" id="sx-page-form" role="search">
        <svg class="sx-field-icon" viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/></svg>
        <input id="sx-page-input" type="search" name="q" enterkeyhint="search" maxlength="150" autocomplete="off" spellcheck="false" placeholder="Search movies, shows, anime…" aria-label="Search all media" value="${esc(pg.query)}">
        <button type="button" class="sx-clear-q" id="sx-clear-q" aria-label="Clear search"${pg.query ? '' : ' hidden'}>✕</button>
      </form>
      <div class="sx-page-layout">
        <div class="hx-rail sx-rail" id="sx-rail" role="group" aria-label="Filter search results" tabindex="0"></div>
        <div class="sx-main">
          <div class="sx-toolbar">
            <div class="sx-active-row" id="sx-active-row"></div>
            <label class="sx-sort"><span>Sort</span><select id="sx-sort" aria-label="Sort results">${S().SORTS.map((row) => `<option value="${esc(row.id)}"${row.id === (pg.filters.sort || 'relevance') ? ' selected' : ''}>${esc(row.label)}</option>`).join('')}</select></label>
          </div>
          <div id="sx-results" class="sx-results" aria-live="polite"></div>
        </div>
      </div>
    </section>`;
    bind();
    paint();
    run();
  }

  window.SohSearchPage = {mount, unmount, _state: pg};
})();
