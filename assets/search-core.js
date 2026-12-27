/* Stories on Hand — search core.
 *
 * ONE search implementation, TWO surfaces:
 *   · the ⌘K overlay  (assets/cinema.js → compact list, keyboard-first)
 *   · the /search page (assets/app.js  → filter rail + grid/list)
 *
 * Both call SOHSearch.search() for the query and SOHSearch.rowMarkup()/gridMarkup()
 * for results, so matching, status wording and result markup exist once.
 *
 * Item shape from /api/search (defensive reads — fields are optional):
 *   {catalogId, title, kind, year, rating, cover, authors[], categories[],
 *    genres[]|genre, inLibrary, availability, requestedGlobally, state,
 *    releaseDate|digitalRelease|theatricalRelease, released, chartRank}
 */
(function () {
  'use strict';

  const KIND_LABELS = {movie: 'Movie', tv: 'TV', anime: 'Anime', book: 'Book', audiobook: 'Audiobook', comic: 'Comic', manga: 'Manga', music: 'Music', game: 'Game', all: 'All'};
  const KIND_ORDER = ['movie', 'tv', 'anime', 'book', 'audiobook', 'comic', 'manga', 'music', 'game'];
  const RECENT_KEY = 'soh.search.recent';
  const RECENT_MAX = 5;
  const MIN_QUERY = 2;

  const escape = (value) => String(value == null ? '' : value).replace(/[&<>"']/g, (ch) => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'}[ch]));
  const kindLabel = (kind) => KIND_LABELS[kind] || (kind ? String(kind).charAt(0).toUpperCase() + String(kind).slice(1) : '');
  const number = (value) => { const n = Number(value); return Number.isFinite(n) ? n : null; };

  /* ---------------------------------------------------------------- status */

  function releaseTimestamp(item) {
    const raw = [item.releaseDate, item.digitalRelease, item.theatricalRelease, item.release_date, item.releases?.digital, item.releases?.theatrical].find((value) => value);
    if (!raw) return null;
    if (typeof raw === 'number') return raw < 1e12 ? raw * 1000 : raw;
    const parsed = Date.parse(raw);
    return Number.isFinite(parsed) ? parsed : null;
  }

  function isUpcoming(item) {
    if (item.released === false) return true;
    if (item.releaseState === 'unreleased') return true;
    if (item.releaseState === 'unknown' || !item.releaseState) {
      const year = parseInt(String(item.year == null ? '' : item.year).slice(0, 4), 10);
      if (Number.isFinite(year) && year > new Date().getFullYear()) return true;
    }
    const stamp = releaseTimestamp(item);
    return stamp !== null && stamp > Date.now();
  }

  /** Availability wording shared by both surfaces. */
  function statusOf(item) {
    if (!item) return null;
    if (item.inLibrary && item.availability !== 'partial') return {key: 'library', label: 'In library', compact: 'In library'};
    if (item.inLibrary) return {key: 'library', label: 'Partly in library', compact: 'Partly in library'};
    if (item.state === 'pending') return {key: 'pending', label: 'Pending approval', compact: 'Pending'};
    if (item.requestedGlobally || item.requested) return {key: 'requested', label: 'Requested', compact: 'Requested'};
    if (item.missing || item.state === 'missing') return {key: 'missing', label: 'Missing', compact: 'Missing'};
    if (isUpcoming(item)) return {key: 'upcoming', label: 'Not yet released', compact: 'Not yet released'};
    return null;
  }

  function releaseLabel(item) {
    const stamp = releaseTimestamp(item);
    if (stamp === null || stamp <= Date.now()) return '';
    const date = new Date(stamp);
    return date.toLocaleDateString(undefined, {month: 'short', day: 'numeric', year: 'numeric'});
  }

  function metaLine(item) {
    const parts = [item.year || (item.authors || [])[0] || '', kindLabel(item.kind)];
    const rating = number(item.rating);
    if (rating) parts.push(rating.toFixed(1));
    const upcoming = releaseLabel(item);
    if (upcoming) parts.push('Releases ' + upcoming);
    return parts.filter(Boolean).map(escape).join(' · ');
  }

  function pill(status, compact) {
    if (!status) return '';
    return `<span class="soh-status soh-status-${status.key}"><span class="soh-status-dot" aria-hidden="true"></span>${escape(compact ? status.compact : status.label)}</span>`;
  }

  // Capture non-bubbling image failures in both tiles and list results.
  document.addEventListener('error', ({target}) => {
    if (target.matches?.('.soh-result-cover > img')) target.remove();
  }, true);

  function posterMarkup(item) {
    const cover = typeof item.cover === 'string' && (/^https:\/\//.test(item.cover) || /^\/api\/catalog\/\d+\/cover$/.test(item.cover)) ? item.cover : '';
    const fallback = `<span class="soh-result-cover-fallback" aria-hidden="true">${escape((item.title || '?').slice(0, 1).toUpperCase())}</span>`;
    return `<span class="soh-result-cover">${cover ? `<img src="${escape(cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">` : ''}${fallback}</span>`;
  }

  /* -------------------------------------------------------------- grouping */

  function groups(items) {
    const buckets = new Map();
    for (const item of items || []) {
      const kind = item.kind || 'other';
      if (!buckets.has(kind)) buckets.set(kind, []);
      buckets.get(kind).push(item);
    }
    const order = [...buckets.keys()].sort((a, b) => {
      const left = KIND_ORDER.indexOf(a), right = KIND_ORDER.indexOf(b);
      return (left < 0 ? KIND_ORDER.length : left) - (right < 0 ? KIND_ORDER.length : right);
    });
    return order.map((kind) => ({kind, label: kindLabel(kind) + 's', items: buckets.get(kind)}));
  }

  /* ------------------------------------------------------------ result rows */

  /** Overlay row: poster · title + meta · status · quick request. */
  function rowMarkup(item, options) {
    const opts = options || {};
    const index = number(opts.index);
    const status = statusOf(item);
    const id = index === null ? null : `soh-result-${index}`;
    return `<li class="soh-result${opts.active ? ' is-active' : ''}" role="option"${id ? ` id="${id}"` : ''}${index === null ? '' : ` data-index="${index}"`} data-result="${Number(item.catalogId) || ''}">
  ${posterMarkup(item)}
  <span class="soh-result-copy"><strong>${escape(item.title || 'Untitled')}</strong><small>${metaLine(item)}</small></span>
  <span class="soh-result-side">${pill(status, true)}${opts.requestable && !status ? `<button type="button" class="soh-result-request" data-search-request="${Number(item.catalogId)}" aria-label="Request ${escape(item.title || '')}">Request</button>` : ''}</span>
</li>`;
  }

  function overviewMarkup(item) {
    const overview = [item.description, item.overview].find(value => typeof value === 'string' && value.trim());
    if (!overview) return '';
    const text = overview.trim();
    const excerpt = text.length > 240 ? text.slice(0, 240).replace(/\s+\S*$/, '') + '…' : text;
    return `<p class="sx-overview">${escape(excerpt)}</p>`;
  }

  const pageStatus = item => statusOf(item) || {key: 'missing', label: 'Not in library', compact: 'Not in library'};
  const titleButton = (item, className) => `<button type="button" class="${className}" data-search-action="open">${escape(item.title || 'Untitled')}</button>`;

  /** Full-page comparison list, separate from the compact combobox options. */
  function comparisonRowMarkup(item) {
    const status = statusOf(item);
    return `<li class="soh-result sx-comparison-row" data-result="${Number(item.catalogId) || ''}">
      ${posterMarkup(item)}
      <div class="soh-result-copy">${titleButton(item, 'sx-list-title')}<small>${metaLine(item)}</small>${overviewMarkup(item)}
        <div class="sx-comparison-status">${pill(pageStatus(item))}${!status ? `<button type="button" class="soh-result-request" data-search-request="${Number(item.catalogId)}" aria-label="Request ${escape(item.title || '')}">Request</button>` : ''}</div>
      </div>
    </li>`;
  }

  /** Page card: title and comparison facts remain visible independently of actions. */
  function gridMarkup(item) {
    const status = statusOf(item);
    const requestable = !status && !isUpcoming(item);
    const action = item.inLibrary ? 'Open' : requestable ? 'Request' : status && status.key === 'requested' ? 'Requested' : 'Details';
    return `<article class="soh-tile" data-result="${Number(item.catalogId) || ''}">
  <span class="soh-tile-poster">${posterMarkup(item)}</span>
  ${titleButton(item, 'soh-tile-title')}
  <span class="soh-tile-meta">${metaLine(item)}</span>
  <span class="sx-comparison-status">${pill(pageStatus(item))}</span>
  ${overviewMarkup(item)}
  ${requestable ? `<button class="soh-tile-action" type="button" data-search-action="request" aria-label="Request ${escape(item.title || '')}">${escape(action)}</button>` : ''}
</article>`;
  }

  /* ------------------------------------------------------------- filters */

  const AVAILABILITY = [
    {id: 'library', label: 'In library'},
    {id: 'requested', label: 'Requested'},
    {id: 'upcoming', label: 'Not yet released'},
    {id: 'missing', label: 'Missing'},
  ];
  const SORTS = [
    {id: 'relevance', label: 'Relevance'},
    {id: 'popularity', label: 'Popularity'},
    {id: 'year', label: 'Year'},
    {id: 'rating', label: 'Rating'},
    {id: 'added', label: 'Recently added'},
  ];

  const matchesAvailability = (item, wanted) => {
    if (!wanted) return true;
    const status = statusOf(item);
    if (wanted === 'library') return !!item.inLibrary;
    if (wanted === 'requested') return !!status && ['requested', 'pending'].includes(status.key);
    if (wanted === 'upcoming') return isUpcoming(item);
    if (wanted === 'missing') return !item.inLibrary && !(item.requestedGlobally || item.requested) && !isUpcoming(item);
    return true;
  };

  const TMDB_GENRE_NAMES = {28: 'Action', 12: 'Adventure', 16: 'Animation', 35: 'Comedy', 80: 'Crime', 99: 'Documentary',
    18: 'Drama', 10751: 'Family', 14: 'Fantasy', 36: 'History', 27: 'Horror', 10402: 'Music', 9648: 'Mystery',
    10749: 'Romance', 878: 'Science Fiction', 10770: 'TV Movie', 53: 'Thriller', 10752: 'War', 37: 'Western',
    10759: 'Action & Adventure', 10762: 'Kids', 10763: 'News', 10764: 'Reality', 10765: 'Sci-Fi & Fantasy',
    10766: 'Soap', 10767: 'Talk', 10768: 'War & Politics'};

  const itemGenres = (item) => {
    const raw = item.genres || item.genre || item.categories || item.subjects || [];
    const list = Array.isArray(raw) ? raw.slice() : String(raw).split(/[,|]/);
    for (const id of item.genreIds || []) {
      const name = TMDB_GENRE_NAMES[Number(id)];
      if (name) list.push(name);
    }
    return list.map((value) => String(value).trim().toLowerCase()).filter(Boolean);
  };

  /** Client-side refinement of the fetched result set (the same rules on both surfaces). */
  function applyFilters(items, filters) {
    const f = filters || {};
    const decade = number(f.decade);
    const minRating = Number(f.rating) || 0;
    let list = (items || []).slice();
    if (f.availability) list = list.filter((item) => matchesAvailability(item, f.availability));
    if (decade) list = list.filter((item) => { const year = number(item.year); return year !== null && year >= decade && year <= decade + 9; });
    if (minRating) list = list.filter((item) => (number(item.rating) || 0) >= minRating);
    if (f.genre) list = list.filter((item) => itemGenres(item).some((genre) => genre.includes(String(f.genre).toLowerCase())));
    if (f.view === 'library') list = list.filter((item) => item.inLibrary);
    const sort = f.sort || 'relevance';
    if (sort !== 'relevance') {
      list.sort((a, b) => {
        if (sort === 'year') return (number(b.year) || 0) - (number(a.year) || 0);
        if (sort === 'rating') return (number(b.rating) || 0) - (number(a.rating) || 0);
        if (sort === 'popularity') return (number(b.popularity) || number(b.chartRank) || 0) - (number(a.popularity) || number(a.chartRank) || 0);
        if (sort === 'added') return (number(b.addedAt) || 0) - (number(a.addedAt) || 0);
        return 0;
      });
    }
    return list;
  }

  function facetOptions(items) {
    const genres = new Map(), decades = new Map();
    for (const item of items || []) {
      for (const genre of itemGenres(item)) genres.set(genre, (genres.get(genre) || 0) + 1);
      const year = number(item.year);
      if (year) { const decade = Math.floor(year / 10) * 10; decades.set(decade, (decades.get(decade) || 0) + 1); }
    }
    return {
      genres: [...genres.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, 14).map(([id, count]) => ({id, label: id.charAt(0).toUpperCase() + id.slice(1), count})),
      decades: [...decades.entries()].sort((a, b) => b[0] - a[0]).map(([id, count]) => ({id: String(id), label: id + 's', count})),
      availability: AVAILABILITY,
      sorts: SORTS,
    };
  }

  const activeFilterList = (filters) => {
    const f = filters || {};
    const chips = [];
    if (f.kind && f.kind !== 'all') chips.push({key: 'kind', label: kindLabel(f.kind)});
    if (f.genre) chips.push({key: 'genre', label: f.genre.charAt(0).toUpperCase() + f.genre.slice(1)});
    if (f.decade) chips.push({key: 'decade', label: f.decade + 's'});
    if (Number(f.rating)) chips.push({key: 'rating', label: f.rating + '+ rating'});
    if (f.availability) chips.push({key: 'availability', label: (AVAILABILITY.find((entry) => entry.id === f.availability) || {}).label || f.availability});
    if (f.view) chips.push({key: 'view', label: f.view === 'list' ? 'List view' : f.view === 'library' ? 'In library only' : 'Grid view'});
    if (f.sort && f.sort !== 'relevance') chips.push({key: 'sort', label: 'Sort: ' + ((SORTS.find((entry) => entry.id === f.sort) || {}).label || f.sort)});
    return chips;
  };

  /* ------------------------------------------------------------ url + query */

  const FILTER_KEYS = ['kind', 'genre', 'decade', 'rating', 'availability', 'sort', 'view'];

  function readQuery(search) {
    const params = new URLSearchParams(search || '');
    const filters = {};
    for (const key of FILTER_KEYS) { const value = params.get(key); if (value) filters[key] = value; }
    return {query: params.get('q') || '', filters};
  }

  function writeQuery(state) {
    const s = state || {};
    const params = new URLSearchParams();
    if (s.query) params.set('q', s.query);
    for (const key of FILTER_KEYS) { const value = s.filters && s.filters[key]; if (value) params.set(key, value); }
    const query = params.toString();
    return '/search' + (query ? '?' + query : '');
  }

  function searchParams(query, options) {
    const opts = options || {};
    const params = new URLSearchParams({q: query, kind: opts.kind || 'all', progressive: '1'});
    if (opts.flow) params.set('flow', opts.flow);
    if (opts.since !== undefined && opts.since !== null) params.set('since', opts.since);
    return params.toString();
  }

  /* ----------------------------------------------------------------- fetch */

  async function search(query, options) {
    const opts = options || {};
    const trimmed = String(query || '').trim();
    if (trimmed.length < MIN_QUERY) return {items: [], pending: false, revision: null, providers: [], query: trimmed};
    const url = '/api/search?' + searchParams(trimmed, opts);
    const call = typeof window.accountApi === 'function' ? window.accountApi : typeof window.api === 'function' ? window.api : async (path, init) => {
      const response = await fetch(path, Object.assign({headers: {'accept': 'application/json'}}, init || {}));
      if (!response.ok) throw new Error('Search failed (' + response.status + ').');
      return response.json();
    };
    const data = await call(url, {signal: opts.signal});
    const items = Array.isArray(data.items) ? data.items : [];
    return {
      items,
      pending: !!data.pending,
      pendingProviders: data.pendingProviders || [],
      revision: data.revision === undefined ? null : data.revision,
      providers: data.providers || [],
      unchanged: !!data.unchanged,
      retryAfterMs: data.retryAfterMs,
      query: trimmed,
    };
  }

  /* ---------------------------------------------------- recent searches */

  const recent = {
    list() {
      try {
        const raw = JSON.parse(localStorage.getItem(RECENT_KEY) || '[]');
        return Array.isArray(raw) ? raw.filter((entry) => typeof entry === 'string').slice(0, RECENT_MAX) : [];
      } catch { return []; }
    },
    add(query) {
      const trimmed = String(query || '').trim();
      if (trimmed.length < MIN_QUERY) return this.list();
      const next = [trimmed, ...this.list().filter((entry) => entry.toLowerCase() !== trimmed.toLowerCase())].slice(0, RECENT_MAX);
      try { localStorage.setItem(RECENT_KEY, JSON.stringify(next)); } catch { /* private mode */ }
      return next;
    },
    clear() { try { localStorage.removeItem(RECENT_KEY); } catch { /* ignore */ } return []; },
  };

  window.SOHSearch = {
    version: 1,
    MIN_QUERY,
    KIND_LABELS,
    KIND_ORDER,
    AVAILABILITY,
    SORTS,
    escape,
    kindLabel,
    statusOf,
    metaLine,
    releaseLabel,
    isUpcoming,
    pill,
    posterMarkup,
    rowMarkup,
    comparisonRowMarkup,
  gridMarkup,
    groups,
    applyFilters,
    facetOptions,
    activeFilterList,
    matchesAvailability,
    itemGenres,
    readQuery,
    writeQuery,
    searchParams,
    search,
    recent,
  };
})();
