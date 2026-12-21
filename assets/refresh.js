/* Progressive UX enhancements for the refreshed interface. */
(() => {
  const html = document.documentElement;
  html.classList.add('soh-refresh');

  // Topbar elevation once the page scrolls.
  const topbar = document.querySelector('.topbar');
  if (topbar) {
    const onScroll = () => topbar.classList.toggle('is-scrolled', window.scrollY > 8);
    window.addEventListener('scroll', onScroll, { passive: true });
    onScroll();
  }

  // Mirror the active hero portrait into a blurred full-bleed backdrop.
  let lastHeroArt = '';
  function syncHeroBackdrop() {
    const hero = document.querySelector('#cine-hero');
    if (!hero) return;
    const img = hero.querySelector('.cine-hero-art img');
    const src = img?.currentSrc || img?.getAttribute('src') || '';
    if (src === lastHeroArt && hero.style.getPropertyValue('--soh-hero-backdrop')) return;
    lastHeroArt = src;
    if (src) {
      hero.style.setProperty('--soh-hero-backdrop', `url(${JSON.stringify(src)})`);
    } else {
      hero.style.removeProperty('--soh-hero-backdrop');
    }
  }
  const pageObserver = new MutationObserver(syncHeroBackdrop);
  pageObserver.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
  syncHeroBackdrop();

  // Keep media groups discoverable: allow several open groups and remember
  // the user's choice for the session.
  const STORE = 'soh-sidebar-groups';
  function savedGroups() {
    try {
      const raw = sessionStorage.getItem(STORE);
      if (!raw) return null;
      const value = JSON.parse(raw);
      return Array.isArray(value) ? value : null;
    } catch { return null; }
  }
  function saveGroups(groups) {
    try { sessionStorage.setItem(STORE, JSON.stringify(groups)); } catch { /* ignore */ }
  }
  function enhanceSidebar() {
    const sidebar = document.querySelector('#sidebar');
    if (!sidebar || sidebar.dataset.refreshed === '1') return;
    sidebar.dataset.refreshed = '1';
    const groups = [...sidebar.querySelectorAll('details.sidebar-group')];
    groups.forEach((group) => group.removeAttribute('name'));
    const hasActiveChild = groups.some((group) =>
      group.dataset.sidebarGroup !== 'tools' && group.querySelector('.nav-link.active'));
    const saved = savedGroups();
    if (hasActiveChild) {
      // The active section (group computed by the app) wins.
    } else if (saved) {
      const keep = new Set(saved);
      groups.forEach((group) => { group.open = keep.has(group.dataset.sidebarGroup); });
    } else {
      groups.forEach((group) => {
        if (['watch', 'read'].includes(group.dataset.sidebarGroup)) group.open = true;
      });
    }
  }
  const sidebarHost = document.getElementById('sidebar');
  if (sidebarHost) {
    new MutationObserver(() => {
      sidebarHost.dataset.refreshed = '';
      enhanceSidebar();
    }).observe(sidebarHost, { childList: true });
    sidebarHost.addEventListener('toggle', (event) => {
      if (!event.target.matches?.('details.sidebar-group')) return;
      const open = [...sidebarHost.querySelectorAll('details.sidebar-group[open]')]
        .map((group) => group.dataset.sidebarGroup);
      saveGroups(open);
    }, true);
    enhanceSidebar();
  }
})();
