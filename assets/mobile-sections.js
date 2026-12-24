'use strict';

// Native disclosures preserve the existing forms, listeners and desktop layout.
(() => {
  const mobile = matchMedia('(max-width: 760px)');
  const choices = new WeakMap();
  const modes = new WeakMap();
  let scheduled = false;
  function preview(panel) {
    const values = [];
    // Allowlist control types: never mirror credentials, URLs or text fields.
    for (const control of panel.querySelectorAll('select,input[type=number],input[type=time],input[type=checkbox],input[type=radio]:checked')) {
      if (control.closest('[hidden]')) continue;
      const label = control.getAttribute('aria-label') || control.labels?.[0]?.firstChild?.textContent?.trim() || '';
      const value = control.tagName === 'SELECT' ? [...control.selectedOptions].map(o => o.text).join(', ')
        : control.type === 'checkbox' ? (control.checked ? 'On' : 'Off')
        : control.type === 'radio' ? label : control.value;
      if (value) values.push(label && label !== value && label.length < 32 ? `${label}: ${value}` : value);
      if (values.length === 3) break;
    }
    return values.join(' · ') || panel.querySelector('.status, .cine-pill, [role=status], .profile-help, .subtle, p')?.textContent.trim() || '';
  }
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
      const copy = document.createElement('span');
      copy.textContent = title;
      copy.append(document.createElement('small'));
      summary.append(copy);
      panel.before(section);
      section.append(summary, panel);
      if (heading) heading.classList.add('mobile-section-heading');
      section.addEventListener('toggle', () => {
        if (mobile.matches) choices.set(section, section.open);
      });
    }
    for (const section of body.querySelectorAll('.mobile-settings-section')) {
      const panel = section.lastElementChild;
      if (mobile.matches) {
        const value = section.firstElementChild.querySelector('small');
        const text = preview(panel);
        if (value && value.textContent !== text) value.textContent = text;
      }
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
  main.addEventListener('change', schedule);
  main.addEventListener('input', schedule);
  new MutationObserver(schedule).observe(main, {subtree:true, childList:true, attributes:true, attributeFilter:['hidden']});
  main.addEventListener('invalid', event => {
    for (let parent = event.target.parentElement; parent && parent !== main; parent = parent.parentElement) {
      if (parent.matches('.mobile-settings-section')) { choices.set(parent, true); parent.open = true; }
    }
  }, true);
  schedule();
})();
