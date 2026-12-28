'use strict';

// Native disclosures preserve the existing forms, listeners and desktop layout.
(() => {
  const mobile = matchMedia('(max-width: 760px)');
  const choices = new WeakMap();
  const modes = new WeakMap();
  let scheduled = false;
  function update() {
    scheduled = false;
    const body = document.querySelector('.settings-body');
    if (!body) return;
    for (const panel of body.querySelectorAll('.setup-panel, .automation-settings, .connection-group, .activity-panel, .user-card, .engine-banner, .account-matches')) {
      if (panel.closest('.mobile-settings-section') || panel.hasAttribute('data-keep-expanded')) continue;
      if (panel.id === 'onboarding' || panel.closest('#onboarding')) continue;
      const heading = panel.querySelector('h2, h3');
      const title = panel.classList.contains('account-summary') ? 'Account overview' :
        panel.querySelector('#load-diagnostics') ? 'Version & diagnostics' : heading?.textContent.trim();
      if (!title) continue;
      const section = document.createElement('details');
      section.className = 'mobile-settings-section';
      const summary = document.createElement('summary');
      summary.textContent = title;
      panel.before(section);
      section.append(summary, panel);
      if (heading) heading.classList.add('mobile-section-heading');
      section.addEventListener('toggle', () => {
        if (mobile.matches) choices.set(section, section.open);
      });
    }
    for (const section of body.querySelectorAll('.mobile-settings-section')) {
      const panel = section.lastElementChild;
      if (section.hidden !== panel.hidden) section.hidden = panel.hidden;
      if (modes.get(section) !== mobile.matches) {
        section.open = !mobile.matches || choices.get(section) === true;
        modes.set(section, mobile.matches);
      }
    }
  }
  function schedule() {
    if (!scheduled) { scheduled = true; requestAnimationFrame(update); }
  }
  mobile.addEventListener('change', schedule);
  const main = document.querySelector('#main');
  if (!main) return;
  new MutationObserver(schedule).observe(main, {subtree:true, childList:true, attributes:true, attributeFilter:['hidden']});
  main.addEventListener('invalid', event => {
    for (let parent = event.target.parentElement; parent && parent !== main; parent = parent.parentElement) {
      if (parent.matches('.mobile-settings-section')) { choices.set(parent, true); parent.open = true; }
    }
  }, true);
  schedule();
})();
