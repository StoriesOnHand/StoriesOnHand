// Native Profilarr-compatible database UI for Stories on Hand.
// Mounted inside Settings → Quality profiles by app.js (window.ProfilarrUI.mount).
(function () {
  'use strict';

  const TYPES = [
    ['release_title', 'Release title matches pattern'],
    ['release_group', 'Release group matches pattern'],
    ['edition', 'Edition matches pattern'],
    ['source', 'Source (number)'],
    ['resolution', 'Resolution (480, 576, 720, 1080, 2160)'],
    ['quality_modifier', 'Quality modifier (movies only)'],
    ['indexer_flag', 'Indexer flag (power of two)'],
    ['release_type', 'Release type (TV only)'],
    ['size', 'Size in GB between'],
    ['language', 'Language id (or -2 / 0)'],
    ['year', 'Year between'],
  ];
  const PATTERN_TYPES = new Set(['release_title', 'release_group', 'edition']);
  const TYPE_LABEL = Object.fromEntries(TYPES);

  let root = null;
  let S = {};
  function reset() {
    S = {
      status: null,
      profiles: [],
      changes: [],
      filter: 'all',
      selectedId: null,
      detail: null,
      draft: null,
      newProfile: false,
      preview: null,
      importBusy: false,
      tester: { formatId: null, formatName: '', result: null, error: '' },
      formatSearch: { q: '', rows: [], ran: false },
      formatDraft: null,
      formatDetail: null,
      regexSearch: { q: '', rows: [], ran: false },
      regexDraft: null,
      regexValidation: null,
      releases: null,
      sim: { result: null, error: '', releaseId: '' },
      lifecycle: null,
      runs: [],
      history: [],
      diagnostics: null,
      busy: false,
    };
  }

  function esc(v) {
    return String(v ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }
  function num(v, fallback = 0) {
    const n = Number(v);
    return Number.isFinite(n) ? n : fallback;
  }
  function when(ts) {
    if (!ts) return '—';
    try { return humanClock.format(new Date(ts * 1000)); } catch { return '—'; }
  }
  function call(path, options) {
    return window.api(path, options);
  }
  function toastSafe(message) {
    if (typeof window.toast === 'function') window.toast(message);
  }

  async function refreshAll() {
    const [status, profiles, changes, lifecycle, runs, history] = await Promise.all([
      call('/api/admin/profilarr/status'),
      call('/api/admin/profilarr/profiles'),
      call('/api/admin/profilarr/changes?status=pending').catch(() => ({ changes: [] })),
      call('/api/admin/profilarr/settings').catch(() => null),
      call('/api/admin/profilarr/runs?limit=10').catch(() => ({ runs: [] })),
      call('/api/admin/profilarr/history?limit=12').catch(() => ({ history: [] })),
    ]);
    S.status = status;
    S.profiles = profiles.profiles || [];
    S.changes = changes.changes || [];
    S.lifecycle = lifecycle;
    S.runs = runs.runs || [];
    S.history = history.history || [];
  }

  function lifecycleMarkup() {
    const lc = S.lifecycle;
    if (!lc) return '';
    const schedule = lc.schedule || {};
    const strategy = lc.conflictStrategy || 'ask';
    const d = S.diagnostics;
    const rollbackRun = (S.runs || []).find((run) => run.canRollback);
    return `<details class="setup-panel" ${d || S.runs.length ? 'open' : ''}>
      <summary style="cursor:pointer;padding:.5rem 0"><strong>Repository lifecycle, conflicts &amp; diagnostics</strong>
        <span class="pl-small">strategy ${esc(strategy)} · sync ${schedule.enabled ? `every ${num(schedule.intervalHours)}h` : 'off'} · ${num(lc.historyCount)} history entr${num(lc.historyCount) === 1 ? 'y' : 'ies'}</span>
      </summary>
      <div class="panel-body">
        <form id="pl-lifecycle-form" class="pl-inline">
          <label>Upstream conflict strategy
            <select name="conflictStrategy">
              ${(lc.conflictStrategies || ['ask', 'align', 'override']).map((value) => `<option value="${esc(value)}" ${strategy === value ? 'selected' : ''}>${value === 'ask' ? 'Ask — keep local edit, propose upstream' : value === 'align' ? 'Align — upstream always wins' : 'Override — local edits always win'}</option>`).join('')}
            </select>
          </label>
          <label><input type="checkbox" name="scheduleEnabled" ${schedule.enabled ? 'checked' : ''}> Scheduled sync</label>
          <label>Interval (hours) <input type="number" name="intervalHours" min="0.25" max="720" step="0.25" value="${num(schedule.intervalHours, 24)}" style="width:6rem"></label>
          <button type="submit" class="primary">Save settings</button>
          <button type="button" class="secondary" data-pl="lifecycle-diagnostics">Run diagnostics</button>
          <button type="button" class="secondary" data-pl="lifecycle-repair">Repair links</button>
        </form>
        <div class="pl-small">${schedule.lastRunAt ? `Last scheduled sync ${esc(when(schedule.lastRunAt))}` : 'Scheduled sync has not run yet'}${schedule.nextRunAt ? ` · next ${esc(when(schedule.nextRunAt))}` : ''} · ${(lc.repositories || []).length} repository${(lc.repositories || []).length === 1 ? '' : 'repositories'} (bundled snapshot)</div>
        ${d ? `<div class="pl-preview">
          <strong>Diagnostics</strong> <span class="pl-tag">${d.ok ? 'healthy' : `${num(d.errorCount)} error(s)`}</span> <span class="pl-small">${num(d.warningCount)} warning(s) · ${num(d.elapsedMs)} ms · revision ${esc(String(d.revision || '').slice(0, 12))}</span>
          <table class="pl-table"><thead><tr><th>Check</th><th>Status</th><th>Count</th><th>Detail</th></tr></thead><tbody>
            ${(d.checks || []).map((c) => `<tr><td>${esc(c.label)}</td><td class="${c.status === 'ok' ? 'pl-pass' : c.status === 'error' ? 'pl-fail' : ''}">${esc(c.status)}</td><td>${num(c.count)}</td><td>${esc(c.message)}${(c.items || []).length ? `<details><summary>${c.items.length} example(s)</summary><pre class="pl-code">${esc(JSON.stringify(c.items, null, 1))}</pre></details>` : ''}</td></tr>`).join('')}
          </tbody></table>
        </div>` : ''}
        <div class="pl-preview">
          <strong>Import runs</strong> <span class="pl-small">Rollback restores the exact pre-import Profilarr tables.</span>
          ${(S.runs || []).map((run) => `<div class="pl-row">
            <div><strong>#${num(run.id)}</strong> <span class="pl-tag">${esc(run.mode)}</span> <span class="pl-tag">${esc(run.status)}</span> ${run.rolledBack ? '<span class="pl-badge stale">rolled back</span>' : ''}
              <div class="pl-small">${esc(when(run.finished || run.started))} · revision ${esc(String(run.revision || '').slice(0, 12))}${run.previousRevision ? ` from ${esc(String(run.previousRevision).slice(0, 12))}` : ''}</div>
            </div>
            <div class="pl-actions">${run.canRollback ? `<button type="button" class="secondary" data-pl="run-rollback" data-id="${num(run.id)}">Roll back to this import</button>` : ''}${run.rolledBack ? '<span class="pl-small">restored</span>' : ''}</div>
          </div>`).join('') || '<p class="pl-small">No imports recorded yet.</p>'}
          ${rollbackRun ? '' : '<p class="pl-small">No rollback is available until an import has run.</p>'}
        </div>
        <div class="pl-preview">
          <strong>Change history</strong> <span class="pl-small">Created, edited, deleted, imported, conflict and rollback events.</span>
          ${(S.history || []).map((h) => `<div class="pl-small" style="padding:.15rem 0"><span class="pl-tag">${esc(h.action)}</span> ${esc(h.entityType)} · <strong>${esc(h.entityName || '(unnamed)')}</strong>${h.field ? ` · ${esc(h.field)}` : ''} · ${esc(when(h.at))}</div>`).join('') || '<p class="pl-small">No history yet.</p>'}
        </div>
      </div>
    </details>`;
  }

  // ---------------------------------------------------------------- rendering
  const styles = `<style>
    .pl-badges{display:flex;flex-wrap:wrap;gap:.35rem;margin:.25rem 0}
    .pl-badge{display:inline-block;padding:.1rem .45rem;border-radius:999px;font-size:.72rem;line-height:1.4;border:1px solid currentColor;opacity:.9}
    .pl-badge.local{color:#2f7d32}.pl-badge.guide{color:#4a5fc1}.pl-badge.user{color:#a36a00}.pl-badge.stale{color:#a33}.pl-badge.default{color:#0b7285}
    .pl-scroll{max-height:360px;overflow:auto;border:1px solid rgba(127,127,127,.25);border-radius:8px;padding:.4rem}
    .pl-row{display:flex;gap:.75rem;align-items:flex-start;justify-content:space-between;border-bottom:1px solid rgba(127,127,127,.18);padding:.5rem 0}
    .pl-row:last-child{border-bottom:0}
    .pl-actions{display:flex;flex-wrap:wrap;gap:.5rem;align-items:center}
    .pl-row{flex-wrap:wrap}
    .pl-row > :first-child{flex:1 1 16rem;min-width:0;overflow-wrap:anywhere}
    .pl-row > .pl-actions{flex:0 1 auto;max-width:100%}
    #profilarr-mount .pl-row button{flex:none;white-space:nowrap;min-width:44px;min-height:44px}
    .pl-code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.78rem;word-break:break-all;background:rgba(127,127,127,.12);padding:.05rem .3rem;border-radius:4px}
    .pl-table{width:100%;border-collapse:collapse;font-size:.82rem}
    .pl-table th,.pl-table td{text-align:left;padding:.3rem .4rem;border-bottom:1px solid rgba(127,127,127,.18);vertical-align:top}
    .pl-pass{color:#2f7d32;font-weight:600}.pl-fail{color:#b33;font-weight:600}
    .pl-counts{display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:.5rem;margin:.5rem 0}
    .pl-count{border:1px solid rgba(127,127,127,.25);border-radius:8px;padding:.5rem}
    .pl-count strong{display:block;font-size:1.2rem}
    .pl-inline{display:flex;flex-wrap:wrap;gap:.5rem;align-items:end}
    .pl-inline label{margin:0}
    .pl-error{color:#b33}
    .pl-ok{color:#2f7d32}
    .pl-preview{border:1px solid rgba(127,127,127,.35);border-radius:10px;padding:.75rem;margin:.75rem 0;background:rgba(127,127,127,.06)}
    .pl-tag{font-size:.72rem;padding:.05rem .35rem;border-radius:4px;background:rgba(127,127,127,.16)}
    .pl-form-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(190px,1fr));gap:.6rem}
    .pl-cond{border:1px solid rgba(127,127,127,.25);border-radius:8px;padding:.5rem;margin:.4rem 0}
    .pl-small{font-size:.78rem;opacity:.8}
  </style>`;

  function statusMarkup() {
    const st = S.status || {};
    const counts = st.counts || {};
    const db = st.database || {};
    const run = st.lastRun || null;
    return `<div class="panel-body">
      <div class="pl-inline">
        <div>
          <strong>Profilarr database</strong> <span class="pl-tag">${esc(db.name || 'not imported yet')}</span>
          <div class="pl-small">${db.revision ? `Guide revision ${esc(String(db.revision).slice(0, 12))} · snapshot ${esc(db.snapshotDate || '')} · schema ${esc(db.schemaVersion || '')} · synced ${esc(when(db.lastSyncAt))}` : 'No upstream database imported yet. Import TRaSH Guides to populate regex patterns, custom formats, quality definitions and profiles.'}</div>
        </div>
        <div class="pl-actions" style="margin-left:auto">
          <button type="button" class="primary" data-pl="preview-import" ${S.importBusy ? 'disabled' : ''}>Import from TRaSH Guides</button>
          <button type="button" class="secondary" data-pl="refresh">Refresh</button>
        </div>
      </div>
      <div class="pl-counts">
        <div class="pl-count"><strong>${num(counts.regexPatterns)}</strong><span>regex patterns</span></div>
        <div class="pl-count"><strong>${num(counts.guideCustomFormats)} / ${num(counts.customFormats)}</strong><span>guide / all custom formats</span></div>
        <div class="pl-count"><strong>${num(counts.importedProfiles)} / ${num(counts.profiles)}</strong><span>guide / all profiles</span></div>
        <div class="pl-count"><strong>${num(counts.guideQualityDefinitions)} / ${num(counts.qualityDefinitions)}</strong><span>guide size rows / editable</span></div>
        <div class="pl-count"><strong>${num(counts.pendingChanges)}</strong><span>pending upstream changes</span></div>
      </div>
      ${run ? `<div class="pl-small">Last import: ${esc(run.mode)} · ${esc(run.status)} · ${esc(when(run.finished || run.started))}${run.revision ? ` · revision ${esc(String(run.revision).slice(0, 12))}` : ''}</div>` : ''}
      ${previewMarkup()}
      ${changesMarkup()}
    </div>`;
  }

  function previewMarkup() {
    const p = S.preview;
    if (!p) return '';
    const groups = [
      ['regex', 'Regular expressions'],
      ['formats', 'Custom formats'],
      ['qualityDefinitions', 'Quality size rows'],
      ['profiles', 'Quality profiles'],
    ];
    const total = groups.reduce((sum, [key]) => {
      const c = p.counts?.[key] || {};
      return sum + num(c.inserted) + num(c.updated) + num(c.proposed);
    }, 0);
    const changes = (p.changes || []).slice(0, 25);
    const skipped = p.skippedProfiles || [];
    return `<div class="pl-preview">
      <div class="pl-inline">
        <strong>TRaSH Guides import preview</strong>
        <span class="pl-tag">snapshot ${esc(String(p.revision || '').slice(0, 12))} · ${esc(p.snapshotDate || '')}</span>
        <span class="pl-small">current ${esc(String(p.previousRevision || 'none').slice(0, 12))}</span>
        <div class="pl-actions" style="margin-left:auto">
          <button type="button" class="secondary" data-pl="close-preview">Cancel</button>
          <button type="button" class="primary" data-pl="apply-import" ${S.importBusy ? 'disabled' : ''}>${total ? `Apply ${total} change${total === 1 ? '' : 's'}` : 'Apply (up to date)'}</button>
        </div>
      </div>
      <table class="pl-table"><thead><tr><th>Entity</th><th>New</th><th>Updated</th><th>Proposed (kept your edits)</th><th>Unchanged</th><th>Skipped</th></tr></thead><tbody>
        ${groups.map(([key, label]) => { const c = p.counts?.[key] || {}; return `<tr><td>${label}</td><td>${num(c.inserted)}</td><td>${num(c.updated)}</td><td>${num(c.proposed)}</td><td>${num(c.unchanged)}</td><td>${num(c.skipped)}</td></tr>`; }).join('')}
      </tbody></table>
      ${skipped.length ? `<details style="margin-top:.5rem"><summary>${skipped.length} profile${skipped.length === 1 ? '' : 's'} skipped</summary><ul>${skipped.slice(0, 40).map((s) => `<li>${esc(s.application)} · ${esc(s.name)} — ${esc(s.reason)}</li>`).join('')}</ul></details>` : ''}
      ${changes.length ? `<details style="margin-top:.5rem"><summary>${changes.length} changed entit${changes.length === 1 ? 'y' : 'ies'}${(p.changes || []).length > 25 ? ' (first 25)' : ''}</summary><ul>${changes.map((c) => `<li>${esc(c.type)} · ${esc(c.name || '')} — ${esc(c.action)}</li>`).join('')}</ul></details>` : ''}
      ${!total && !skipped.length ? '<p class="pl-small">Everything in the installed snapshot is already imported or matches local edits.</p>' : ''}
    </div>`;
  }

  function changesMarkup() {
    if (!S.changes.length) return '';
    return `<div class="pl-preview">
      <strong>Pending upstream changes</strong> <span class="pl-small">Your local edits were kept. Apply a proposed change or dismiss it.</span>
      ${S.changes.map((c) => `<div class="pl-row">
        <div><strong>${esc(c.entityName || '(unnamed)')}</strong> <span class="pl-tag">${esc(c.entityType)}</span> <span class="pl-small">field ${esc(c.field)} · revision ${esc(String(c.revision || '').slice(0, 10))}</span></div>
        <div class="pl-actions">
          <button type="button" class="secondary" data-pl="change-apply" data-id="${c.id}">Apply upstream</button>
          <button type="button" class="text-button" data-pl="change-dismiss" data-id="${c.id}">Dismiss</button>
        </div>
      </div>`).join('')}
    </div>`;
  }

  function profileBadges(p) {
    const b = [];
    b.push(`<span class="pl-badge ${p.database === 'local' ? 'local' : 'guide'}">${p.database === 'local' ? 'Local profile' : 'TRaSH Guides'}</span>`);
    if (p.userOwned) b.push('<span class="pl-badge user">local edits</span>');
    if (p.isDefault) b.push('<span class="pl-badge default">default</span>');
    if (p.stale) b.push('<span class="pl-badge stale">missing upstream</span>');
    if (num(p.pendingChanges)) b.push(`<span class="pl-badge user">${num(p.pendingChanges)} upstream change${num(p.pendingChanges) === 1 ? '' : 's'}</span>`);
    return `<div class="pl-badges">${b.join('')}</div>`;
  }

  function profilesMarkup() {
    const list = S.profiles.filter((p) => S.filter === 'all' || p.application === S.filter);
    return `<div class="panel-body">
      <div class="pl-inline">
        <strong>Quality profiles</strong>
        <div class="chips">${[['all', 'All'], ['radarr', 'Movies'], ['sonarr', 'TV & anime']].map(([v, l]) => `<button type="button" class="chip ${S.filter === v ? 'active' : ''}" data-pl="profile-filter" data-value="${v}">${l}</button>`).join('')}</div>
        <div class="pl-actions" style="margin-left:auto">
          <button type="button" class="secondary" data-pl="new-profile-toggle">${S.newProfile ? 'Cancel new profile' : 'New local profile'}</button>
        </div>
      </div>
      ${S.newProfile ? `<form id="pl-new-profile-form" class="pl-preview"><h4>New local profile</h4>
        <div class="pl-form-grid">
          <label>Name<input name="name" maxlength="80" required></label>
          <label>Applies to<select name="application"><option value="radarr">Movies</option><option value="sonarr">TV &amp; anime</option></select></label>
          <label>Start from<select name="fromProfileId"><option value="">Blank profile</option>${S.profiles.filter((p) => p.application === 'radarr' || p.application === 'sonarr').map((p) => `<option value="${p.id}">${esc(p.name)} (${p.application === 'radarr' ? 'movies' : 'TV'})</option>`).join('')}</select></label>
        </div>
        <div class="dialog-actions"><button type="submit" class="primary">Create profile</button></div>
      </form>` : ''}
      ${S.selectedId && S.detail ? profileEditorMarkup() : ''}
      <div class="pl-scroll" style="max-height:420px">
        ${list.length ? list.map((p) => `<div class="pl-row">
          <div>
            <strong>${esc(p.name)}</strong> <span class="pl-small">${p.application === 'radarr' ? 'Movies' : 'TV & anime'}</span>
            ${profileBadges(p)}
            <div class="pl-small">${esc(p.description || '')}</div>
            <div class="pl-small">${num(p.formatCount)} scored formats${p.cutoff ? ` · cutoff ${esc(p.cutoff)}` : ''}${p.revision ? ` · guide revision ${esc(String(p.revision).slice(0, 10))}` : ''}</div>
          </div>
          <div class="pl-actions">
            <button type="button" class="secondary" data-pl="profile-open" data-id="${p.id}">${S.selectedId === p.id ? 'Editing' : 'Open editor'}</button>
            <button type="button" class="text-button" data-pl="profile-delete" data-id="${p.id}" data-name="${esc(p.name)}">Delete</button>
          </div>
        </div>`).join('') : '<p class="pl-small">No profiles yet. Import TRaSH Guides or create a local profile.</p>'}
      </div>
    </div>`;
  }

  function profileEditorMarkup() {
    const p = S.detail;
    const d = S.draft;
    if (!p || !d) return '';
    const tiers = d.items || [];
    const allowedNames = tiers.filter((t) => t.allowed).map((t) => t.name);
    const formats = d.formats || [];
    return `<form id="pl-profile-form" class="pl-preview" data-id="${p.id}">
      <div class="pl-inline">
        <strong>Edit profile: ${esc(p.name)}</strong>
        ${profileBadges(p)}
        <div class="pl-actions" style="margin-left:auto"><button type="button" class="text-button" data-pl="profile-close">Close editor</button></div>
      </div>
      ${p.userOwned ? '<p class="pl-small">Local edits are protected. The next TRaSH import will propose changes instead of overwriting them.</p>' : ''}
      <div class="pl-form-grid">
        <label>Name<input name="name" maxlength="80" required value="${esc(p.name)}"></label>
        <label>Description<input name="description" maxlength="500" value="${esc(p.description || '')}"></label>
        <label>Cutoff quality<select name="cutoff">${allowedNames.map((n) => `<option value="${esc(n)}" ${n === p.cutoff ? 'selected' : ''}>${esc(n)}</option>`).join('')}</select></label>
        <label>Minimum format score<input name="minFormatScore" type="number" min="-1000000" max="1000000" step="1" value="${num(p.minFormatScore)}"></label>
        <label>Cutoff format score<input name="cutoffFormatScore" type="number" min="-1000000" max="1000000" step="1" value="${num(p.cutoffFormatScore)}"></label>
        <label>Minimum upgrade score<input name="minUpgradeFormatScore" type="number" min="-1000000" max="1000000" step="1" value="${num(p.minUpgradeFormatScore)}"></label>
        <label class="inline-check"><input name="upgradeAllowed" type="checkbox" ${p.upgradeAllowed ? 'checked' : ''}> Monitor for better copies</label>
      </div>
      <h4>Quality order</h4>
      <p class="pl-small">Allowed tiers count when scoring a release. Put better qualities higher. Cutoff stops upgrades once reached.</p>
      <div class="pl-scroll" style="max-height:260px">
        <table class="pl-table"><thead><tr><th>#</th><th>Tier</th><th>Allowed</th><th>Order</th></tr></thead><tbody>
          ${tiers.map((t, i) => `<tr>
            <td>${i + 1}</td>
            <td>${esc(t.name)}${(t.items || []).length ? `<div class="pl-small">${esc((t.items || []).slice(0, 6).join(', '))}${(t.items || []).length > 6 ? '…' : ''}</div>` : ''}</td>
            <td><input type="checkbox" aria-label="Allow ${esc(t.name)}" data-pl-tier="${i}" ${t.allowed ? 'checked' : ''}></td>
            <td><button type="button" class="text-button" data-pl="tier-up" data-index="${i}" ${i === 0 ? 'disabled' : ''}>↑</button> <button type="button" class="text-button" data-pl="tier-down" data-index="${i}" ${i === tiers.length - 1 ? 'disabled' : ''}>↓</button></td>
          </tr>`).join('')}
        </tbody></table>
      </div>
      <h4 style="margin-top:1rem">Custom format scores</h4>
      <p class="pl-small">${formats.length} formats scored on this profile. Scores add to a release's match score when its conditions match.</p>
      <div class="pl-scroll">
        <table class="pl-table"><thead><tr><th>Format</th><th>Score</th><th>Guide score</th></tr></thead><tbody>
          ${formats.map((f, i) => `<tr>
            <td>${esc(f.name)} <span class="pl-small">${num(f.conditionCount)} condition${num(f.conditionCount) === 1 ? '' : 's'}</span></td>
            <td><input type="number" aria-label="Score for ${esc(f.name)}" data-pl-score="${i}" min="-1000000" max="1000000" step="1" value="${num(f.score)}" style="width:7rem"></td>
            <td class="pl-small">${f.guideScore == null ? '—' : esc(String(f.guideScore))}${f.scoreSet ? ` · ${esc(f.scoreSet)}` : ''}</td>
          </tr>`).join('') || '<tr><td colspan="3" class="pl-small">This profile has no custom format scores yet. Edit a custom format below and add it through the profiles API, or duplicate a TRaSH profile.</td></tr>'}
        </tbody></table>
      </div>
      <div class="dialog-actions">
        <button type="submit" class="primary">Save profile</button>
      </div>
    </form>`;
  }

  function testerMarkup() {
    const t = S.tester;
    const result = t.result;
    return `<div class="panel-body">
      <h3>Custom format release tester</h3>
      <p class="pl-small">Paste a release name to see each condition pass or fail. Pattern conditions use the same evaluator as acquisition scoring.</p>
      <form id="pl-test-format-form" class="pl-preview">
        <div class="pl-form-grid">
          <label>Custom format
            <input name="formatName" list="pl-format-options" value="${esc(t.formatName)}" placeholder="Search formats…" autocomplete="off">
            <datalist id="pl-format-options">${(S.formatSearch.rows || []).map((f) => `<option value="${esc(f.name)}">${esc(f.application)}</option>`).join('')}</datalist>
            <input type="hidden" name="formatId" value="${t.formatId || ''}">
          </label>
          <label>Release name<input name="release" placeholder="Movie.2024.1080p.BluRay.HDR.x264-GRP" value="${esc(t.release || '')}"></label>
          <label>Application<select name="application"><option value="">Use format's application</option><option value="radarr">Movies</option><option value="sonarr">TV &amp; anime</option></select></label>
        </div>
        <div class="pl-inline">
          <div style="flex:1;min-width:220px">
            <input name="find" placeholder="Find custom formats (name or TRaSH id)" value="${esc(S.formatSearch.q)}">
          </div>
          <button type="button" class="secondary" data-pl="format-find">Search formats</button>
          <button type="submit" class="primary">Test release</button>
        </div>
        ${(S.formatSearch.rows || []).length ? `<div class="pl-scroll" style="max-height:150px;margin-top:.5rem">${S.formatSearch.rows.slice(0, 25).map((f) => `<div class="pl-row"><div><strong>${esc(f.name)}</strong> <span class="pl-small">${f.application === 'radarr' ? 'Movies' : 'TV & anime'} · ${esc(f.source)} · ${num(f.conditionCount ?? (f.conditions || []).length)} conditions</span></div><button type="button" class="text-button" data-pl="pick-format" data-id="${f.id}" data-name="${esc(f.name)}">Use</button></div>`).join('')}</div>` : ''}
      </form>
      ${t.error ? `<p class="pl-error">${esc(t.error)}</p>` : ''}
      ${result ? `<div class="pl-preview">
        <div><strong>${esc(result.format)}</strong> ${result.matched ? '<span class="pl-pass">MATCH</span>' : '<span class="pl-fail">NO MATCH</span>'} <span class="pl-tag">${esc(result.release)}</span> ${result.quality ? `<span class="pl-tag">${esc(result.quality)}</span>` : ''}</div>
        ${result.unverified ? '<p class="pl-error">One or more conditions could not be verified for this release; the format is treated as no match.</p>' : ''}
        <table class="pl-table"><thead><tr><th>Condition</th><th>Type</th><th>Value</th><th>Flags</th><th>Result</th></tr></thead><tbody>
          ${(result.conditions || []).map((c) => `<tr>
            <td>${esc(c.name)}</td>
            <td>${esc(c.type || c.implementation)}</td>
            <td class="pl-code">${esc(typeof c.value === 'object' ? JSON.stringify(c.value) : c.value)}</td>
            <td class="pl-small">${c.negate ? 'negated ' : ''}${c.required ? 'required' : 'optional'}</td>
            <td>${c.error ? `<span class="pl-error">unverified: ${esc(c.error)}</span>` : (c.passed ? '<span class="pl-pass">pass</span>' : '<span class="pl-fail">fail</span>')}</td>
          </tr>`).join('')}
        </tbody></table>
      </div>` : ''}
    </div>`;
  }

  function profileSimMarkup() {
    const sim = S.sim;
    const r = sim.result;
    const releases = S.releases || [];
    return `<div class="panel-body">
      <h3>Profile scoring simulation</h3>
      <p class="pl-small">Score a release against a profile using the same evaluator acquisition uses: quality order, minimum format score, cutoff and upgrade rules.</p>
      <form id="pl-sim-form" class="pl-preview">
        <div class="pl-form-grid">
          <label>Profile<select name="profileId" required>${S.profiles.map((p) => `<option value="${p.id}" ${sim.profileId == p.id ? 'selected' : ''}>${esc(p.name)} (${p.application === 'radarr' ? 'Movies' : 'TV'})</option>`).join('')}</select></label>
          <label>Release from library<select name="releaseId"><option value="">Paste a release name instead</option>${releases.map((rel) => `<option value="${rel.id}" ${sim.releaseId == String(rel.id) ? 'selected' : ''}>${esc(rel.title)}${rel.catalogTitle ? ' — ' + esc(rel.catalogTitle) : ''}</option>`).join('')}</select></label>
          <label>Release name<input name="release" placeholder="Paste a release name" value="${esc(sim.release || '')}"></label>
          <label>Size (GB, optional)<input name="sizeGB" type="number" min="0" step="0.01" value="${esc(sim.sizeGB ?? '')}"></label>
          <label class="inline-check"><input name="includeZero" type="checkbox" ${sim.includeZero ? 'checked' : ''}> Show zero-scored formats in the breakdown</label>
        </div>
        <div class="dialog-actions"><button type="submit" class="primary">Simulate scoring</button></div>
      </form>
      ${sim.error ? `<p class="pl-error">${esc(sim.error)}</p>` : ''}
      ${r ? `<div class="pl-preview">
        <div><strong>${esc(r.profile?.name || '')}</strong> → <span class="${r.eligible ? 'pl-ok' : 'pl-error'}">${esc(r.decision)}</span></div>
        <div class="pl-counts">
          <div class="pl-count"><strong>${esc(r.quality || 'Unknown')}</strong><span>detected quality${r.qualityAllowed ? ' · allowed' : ' · not allowed'}</span></div>
          <div class="pl-count"><strong>${num(r.customFormatScore)}</strong><span>format score (min ${num(r.minFormatScore)}, cutoff ${num(r.cutoffFormatScore)})</span></div>
          <div class="pl-count"><strong>${r.cutoffReached ? 'Yes' : 'No'}</strong><span>cutoff reached</span></div>
          <div class="pl-count"><strong>${r.upgradeAllowed ? 'Yes' : 'No'}</strong><span>upgrades allowed</span></div>
        </div>
        <div class="pl-small">Release: ${esc(r.release?.title || '')}${r.release?.sizeGB ? ` · ${Number(r.release.sizeGB).toFixed(2)} GB` : ''}</div>
        ${(r.reasons || []).length ? `<ul>${r.reasons.map((x) => `<li>${esc(x)}</li>`).join('')}</ul>` : ''}
        ${(r.matchedFormats || []).length ? `<p class="pl-small">Matched formats: ${esc((r.matchedFormats || []).map((f) => typeof f === 'string' ? f : (f.name || '')).join(', '))}</p>` : ''}
        <details ${(r.formats || []).length ? 'open' : ''}><summary>${(r.formats || []).length} scored formats evaluated</summary>
          <table class="pl-table"><thead><tr><th>Format</th><th>Score</th><th>Matched</th><th>Conditions</th></tr></thead><tbody>
            ${(r.formats || []).map((f) => `<tr>
              <td>${esc(f.name)}</td>
              <td>${num(f.score)}</td>
              <td>${f.unverified ? '<span class="pl-error">unverified</span>' : (f.matched ? '<span class="pl-pass">yes</span>' : 'no')}</td>
              <td class="pl-small">${(f.conditions || []).map((c) => `${esc(c.name)}: ${c.error ? 'error' : (c.passed ? 'pass' : 'fail')}`).join(' · ')}</td>
            </tr>`).join('')}
          </tbody></table>
        </details>
      </div>` : ''}
    </div>`;
  }

  function regexMarkup() {
    const rs = S.regexSearch;
    const d = S.regexDraft;
    return `<div class="panel-body">
      <h3>Regular expressions</h3>
      <p class="pl-small">Patterns extracted from TRaSH custom formats are reused by name; local patterns are yours. Editing a guide pattern flags it as a local edit.</p>
      <div class="pl-inline">
        <input name="regexQ" placeholder="Search name or pattern" value="${esc(rs.q)}" style="min-width:220px">
        <button type="button" class="secondary" data-pl="regex-find">Search</button>
        <button type="button" class="secondary" data-pl="regex-new">New pattern</button>
      </div>
      ${d ? `<form id="pl-regex-form" class="pl-preview" data-id="${d.id || ''}">
        <div class="pl-form-grid">
          <label>Name<input name="name" maxlength="160" required value="${esc(d.name || '')}"></label>
          <label>Pattern<input name="pattern" required value="${esc(d.pattern || '')}" class="pl-code"></label>
          <label>Description<input name="description" maxlength="500" value="${esc(d.description || '')}"></label>
        </div>
        ${S.regexValidation ? `<p class="${S.regexValidation.valid ? 'pl-ok' : 'pl-error'}">${S.regexValidation.valid ? 'Valid regular expression' : 'Invalid: ' + esc(S.regexValidation.error)}</p>` : ''}
        <div class="dialog-actions">
          <button type="button" class="secondary" data-pl="regex-validate">Validate</button>
          <button type="button" class="text-button" data-pl="regex-cancel">Cancel</button>
          <button type="submit" class="primary">Save pattern</button>
        </div>
      </form>` : ''}
      <div class="pl-scroll">
        ${(rs.rows || []).length ? rs.rows.map((r) => `<div class="pl-row">
          <div><strong>${esc(r.name)}</strong> <span class="pl-tag">${r.database === 'local' ? 'local' : esc(r.source)}</span>${r.userOwned ? ' <span class="pl-tag">local edit</span>' : ''} <span class="pl-small">used by ${num(r.usage)} condition${num(r.usage) === 1 ? '' : 's'}</span>
            <div class="pl-code">${esc(r.pattern)}</div>
            ${r.description ? `<div class="pl-small">${esc(r.description)}</div>` : ''}
          </div>
          <div class="pl-actions">
            <button type="button" class="text-button" data-pl="regex-open" data-id="${r.id}">Edit</button>
            <button type="button" class="text-button" data-pl="regex-delete" data-id="${r.id}" data-name="${esc(r.name)}">Delete</button>
          </div>
        </div>`).join('') : `<p class="pl-small">${rs.ran ? 'No patterns match.' : 'Search to browse patterns, or create one.'}</p>`}
      </div>
    </div>`;
  }

  function formatDraftMarkup() {
    const d = S.formatDraft;
    if (!d) return '';
    const conditions = d.conditions || [];
    return `<form id="pl-format-form" class="pl-preview" data-id="${d.id || ''}">
      <div class="pl-inline">
        <strong>${d.id ? `Edit custom format: ${esc(d.name)}` : 'New custom format'}</strong>
        ${d.source && d.source !== 'local' ? `<span class="pl-tag">${esc(d.source)}</span>${d.userOwned ? '<span class="pl-tag">local edit</span>' : ''}` : ''}
        <div class="pl-actions" style="margin-left:auto"><button type="button" class="text-button" data-pl="format-cancel">Close</button></div>
      </div>
      <div class="pl-form-grid">
        <label>Name<input name="name" maxlength="100" required value="${esc(d.name || '')}"></label>
        <label>Applies to<select name="application" ${d.id ? 'disabled' : ''}><option value="radarr" ${d.application === 'radarr' ? 'selected' : ''}>Movies</option><option value="sonarr" ${d.application === 'sonarr' ? 'selected' : ''}>TV &amp; anime</option></select></label>
        <label>Description<input name="description" maxlength="500" value="${esc(d.description || '')}"></label>
      </div>
      <h4>Conditions</h4>
      <div id="pl-format-conditions">
        ${conditions.map((c, i) => formatConditionRow(c, i)).join('')}
      </div>
      <div class="dialog-actions">
        <button type="button" class="secondary" data-pl="format-add-condition">Add condition</button>
        <button type="submit" class="primary">Save custom format</button>
      </div>
      <p class="pl-small">Condition types map to release attributes like Profilarr PCD. Changing an imported format keeps your edit and updates profiles that score it; the next guide import will propose further upstream changes.</p>
    </form>`;
  }

  function formatConditionRow(c, index) {
    const type = c.type || 'release_title';
    const args = c.args || {};
    const isPattern = PATTERN_TYPES.has(type);
    const isRange = type === 'size' || type === 'year';
    const detail = isPattern
      ? `<label>Pattern<input name="pattern" value="${esc(args.pattern ?? (c.type ? '' : (args.value ?? '')))}" placeholder="Regular expression" required></label>`
      : isRange
        ? `<label>Minimum<input name="min" type="number" step="${type === 'year' ? '1' : '0.01'}" value="${esc(args.min ?? '')}" required></label><label>Maximum<input name="max" type="number" step="${type === 'year' ? '1' : '0.01'}" value="${esc(args.max ?? '')}" required></label>`
        : `<label>${type === 'language' ? 'Language id' : 'Value'}<input name="value" type="number" step="1" value="${esc(args.value ?? args.language ?? '')}" required></label>`;
    return `<div class="pl-cond" data-pl-cond="${index}">
      <div class="pl-form-grid">
        <label>Name<input name="condName" maxlength="120" value="${esc(c.name || '')}"></label>
        <label>Type<select data-pl-cond-type="${index}">${TYPES.map(([v, l]) => `<option value="${v}" ${v === type ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
        ${detail}
        <label class="inline-check"><input name="negate" type="checkbox" ${c.negate ? 'checked' : ''}> Negate</label>
        <label class="inline-check"><input name="required" type="checkbox" ${c.required ? 'checked' : ''}> Required</label>
        <button type="button" class="text-button" data-pl="format-remove-condition" data-index="${index}">Remove</button>
      </div>
    </div>`;
  }

  function formatsMarkup() {
    const fs = S.formatSearch;
    return `<div class="panel-body">
      <h3>Guide custom formats</h3>
      <p class="pl-small">Search and edit materialised custom formats (TRaSH and local). Each format stores typed conditions and is scored per profile above.</p>
      <div class="pl-inline">
        <input name="formatListQ" placeholder="Search formats" value="${esc(fs.q)}" style="min-width:220px">
        <button type="button" class="secondary" data-pl="format-list-find">Search</button>
        <button type="button" class="secondary" data-pl="format-new">New custom format</button>
      </div>
      ${formatDraftMarkup()}
      <div class="pl-scroll">
        ${(fs.rows || []).length ? fs.rows.map((f) => `<div class="pl-row">
          <div><strong>${esc(f.name)}</strong> <span class="pl-tag">${f.source === 'local' ? 'local' : esc(f.source)}</span>${f.userOwned ? ' <span class="pl-tag">local edit</span>' : ''} <span class="pl-small">${f.application === 'radarr' ? 'Movies' : 'TV & anime'} · ${(f.conditions || []).length} condition${(f.conditions || []).length === 1 ? '' : 's'}</span>
            <ul class="cf-specs">${(f.conditions || []).slice(0, 4).map((c) => `<li>${esc(TYPE_LABEL[c.type] || c.type)}${c.negate ? ' (negated)' : ''}${c.required ? ' · required' : ''}${isPatternKind(c.type) ? ' · ' + esc(c.args?.pattern || '') : (c.type === 'size' || c.type === 'year') ? ` · ${esc(c.args?.min)}–${esc(c.args?.max)}` : ' · ' + esc(c.args?.value ?? c.args?.language ?? '')}</li>`).join('')}${(f.conditions || []).length > 4 ? `<li>… ${(f.conditions || []).length - 4} more</li>` : ''}</ul>
          </div>
          <div class="pl-actions">
            <button type="button" class="text-button" data-pl="format-open" data-id="${f.id}">Edit</button>
            <button type="button" class="text-button" data-pl="format-delete" data-id="${f.id}" data-name="${esc(f.name)}">Delete</button>
          </div>
        </div>`).join('') : `<p class="pl-small">${fs.ran ? 'No formats match.' : 'Search to browse custom formats, or create a local one.'}</p>`}
      </div>
    </div>`;
  }
  function isPatternKind(type) {
    return PATTERN_TYPES.has(type);
  }

  function render() {
    if (!root) return;
    // Preserve the mobile disclosure across updates; the shell is static.
    if (!root.querySelector('#profilarr-section')) {
      root.innerHTML = `${styles}
      <section class="setup-panel" id="profilarr-section">
        <div class="panel-heading"><div><h2>Profilarr database</h2><p>Native Profilarr-compatible database: regex patterns → custom formats → quality profiles, imported from the offline TRaSH Guides snapshot with provenance, guarded deltas and protected local edits.</p></div></div>
      </section>`;
    }
    const panel = root.querySelector('#profilarr-section');
    panel.replaceChildren(panel.firstElementChild);
    // Markup helpers escape dynamic text with esc().
    panel.insertAdjacentHTML('beforeend', `
        ${statusMarkup()}
        ${lifecycleMarkup()}
        ${profilesMarkup()}
        ${testerMarkup()}
        ${profileSimMarkup()}
        <details ${S.regexSearch.rows.length || S.regexDraft ? 'open' : ''}><summary style="cursor:pointer;padding:.5rem 0"><strong>Regular expressions (${num((S.status || {}).counts?.regexPatterns)})</strong></summary>${regexMarkup()}</details>
        <details ${S.formatDraft || S.formatSearch.rows.length ? 'open' : ''}><summary style="cursor:pointer;padding:.5rem 0"><strong>Guide custom formats (${num((S.status || {}).counts?.guideCustomFormats)})</strong></summary>${formatsMarkup()}</details>
      `);
  }

  // ---------------------------------------------------------------- actions
  async function guardBusy(button, work) {
    if (S.busy) return;
    S.busy = true;
    if (button) button.disabled = true;
    try { await work(); }
    catch (error) { toastSafe(error.message || 'The operation failed.'); }
    finally { S.busy = false; }
  }

  function readRegexForm() {
    const form = root.querySelector('#pl-regex-form');
    if (!form) return;
    S.regexDraft = {
      id: S.regexDraft?.id || null,
      name: form.elements.name.value.trim(),
      pattern: form.elements.pattern.value.trim(),
      description: form.elements.description.value.trim(),
    };
  }

  function readFormatForm() {
    const form = root.querySelector('#pl-format-form');
    if (!form || !S.formatDraft) return;
    const d = S.formatDraft;
    d.name = form.elements.name.value.trim();
    d.application = form.elements.application.value;
    d.description = form.elements.description.value.trim();
    const rows = form.querySelectorAll('[data-pl-cond]');
    d.conditions = Array.from(rows).map((row) => {
      const type = row.querySelector('[data-pl-cond-type]')?.value || 'release_title';
      const args = {};
      const pattern = row.querySelector('[name="pattern"]');
      const min = row.querySelector('[name="min"]');
      const max = row.querySelector('[name="max"]');
      const value = row.querySelector('[name="value"]');
      if (pattern) args.pattern = pattern.value.trim();
      if (min) args.min = num(min.value, 0);
      if (max) args.max = num(max.value, 0);
      if (value) {
        if (type === 'language') args.language = Number(value.value);
        else args.value = Number(value.value);
      }
      if (type === 'source' && args.value != null) args.value = Number(args.value);
      return {
        name: row.querySelector('[name="condName"]')?.value.trim() || TYPE_LABEL[type] || type,
        type,
        negate: !!row.querySelector('[name="negate"]')?.checked,
        required: !!row.querySelector('[name="required"]')?.checked,
        args,
      };
    });
  }

  async function openProfile(id) {
    const detail = await call(`/api/admin/profilarr/profiles/${id}`);
    const p = detail.profile;
    S.selectedId = id;
    S.detail = p;
    S.draft = {
      items: (p.items || []).map((t) => ({ name: t.name, allowed: !!t.allowed, items: t.items || [] })),
      formats: (p.formats || []).map((f) => ({ name: f.name, score: num(f.score), guideScore: f.guideScore, scoreSet: f.scoreSet, conditionCount: f.conditionCount })),
    };
    render();
    root.querySelector('#pl-profile-form')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }

  function bindEvents() {
    root.addEventListener('click', async (event) => {
      const target = event.target.closest('[data-pl]');
      if (!target || !root.contains(target)) return;
      const action = target.dataset.pl;
      const id = target.dataset.id;
      try {
        if (action === 'refresh') {
          await guardBusy(target, async () => { S.preview = null; await refreshAll(); render(); });
        } else if (action === 'preview-import') {
          await guardBusy(target, async () => {
            S.preview = await call('/api/admin/profilarr/import/preview', { method: 'POST', body: {} });
            render();
            root.querySelector('.pl-preview')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
          });
        } else if (action === 'close-preview') {
          S.preview = null; render();
        } else if (action === 'apply-import') {
          await guardBusy(target, async () => {
            const result = await call('/api/admin/profilarr/import', { method: 'POST', body: {} });
            S.preview = null;
            await refreshAll();
            render();
            toastSafe('TRaSH Guides import finished: ' + JSON.stringify(result.counts));
          });
        } else if (action === 'change-apply' || action === 'change-dismiss') {
          await guardBusy(target, async () => {
            const endpoint = action === 'change-apply' ? 'apply' : 'dismiss';
            const result = await call(`/api/admin/profilarr/changes/${id}/${endpoint}`, { method: 'POST', body: {} });
            await refreshAll();
            if (S.selectedId) { try { await openProfile(S.selectedId); } catch { /* keep list */ } }
            render();
            toastSafe(result.message || 'Updated.');
          });
        } else if (action === 'profile-filter') {
          S.filter = target.dataset.value; render();
        } else if (action === 'new-profile-toggle') {
          S.newProfile = !S.newProfile; render();
        } else if (action === 'profile-open') {
          await guardBusy(target, () => openProfile(Number(id)));
        } else if (action === 'profile-close') {
          S.selectedId = null; S.detail = null; S.draft = null; render();
        } else if (action === 'profile-delete') {
          if (!window.confirm(`Delete profile "${target.dataset.name}"? Existing files are kept.`)) return;
          await guardBusy(target, async () => {
            const result = await call(`/api/admin/profilarr/profiles/${id}`, { method: 'DELETE' });
            if (S.selectedId === Number(id)) { S.selectedId = null; S.detail = null; S.draft = null; }
            await refreshAll(); render(); toastSafe(result.message || 'Profile deleted.');
          });
        } else if (action === 'tier-up' || action === 'tier-down') {
          const index = Number(target.dataset.index);
          const items = S.draft.items;
          // Read the live checkboxes first, then move the tier.
          root.querySelectorAll('[data-pl-tier]').forEach((box) => { const i = Number(box.dataset.plTier); if (items[i]) items[i].allowed = box.checked; });
          const swap = action === 'tier-up' ? index - 1 : index + 1;
          if (swap < 0 || swap >= items.length) return;
          [items[index], items[swap]] = [items[swap], items[index]];
          render();
        } else if (action === 'format-find') {
          const form = root.querySelector('#pl-test-format-form');
          const q = form?.elements.find?.value.trim() || '';
          S.formatSearch.q = q;
          await guardBusy(target, async () => {
            const data = await call(`/api/admin/profilarr/formats?limit=30${q ? '&q=' + encodeURIComponent(q) : ''}`);
            S.formatSearch.rows = data.formats || []; S.formatSearch.ran = true; render();
          });
        } else if (action === 'pick-format') {
          S.tester.formatId = Number(id); S.tester.formatName = target.dataset.name;
          const form = root.querySelector('#pl-test-format-form');
          if (form) { form.elements.formatId.value = id; form.elements.formatName.value = target.dataset.name; form.elements.release?.focus(); }
        } else if (action === 'format-list-find') {
          const q = root.querySelector('[name="formatListQ"]')?.value.trim() || '';
          S.formatSearch.q = q;
          await guardBusy(target, async () => {
            const data = await call(`/api/admin/profilarr/formats?limit=50${q ? '&q=' + encodeURIComponent(q) : ''}`);
            S.formatSearch.rows = data.formats || []; S.formatSearch.ran = true; render();
            const section = root.querySelector('details[open] form#pl-format-form, #profilarr-section');
            if (section) section.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
          });
        } else if (action === 'format-new') {
          S.formatDraft = { id: null, name: '', application: 'radarr', description: '', conditions: [{ name: '', type: 'release_title', negate: false, required: true, args: {} }] };
          render();
        } else if (action === 'format-cancel') {
          S.formatDraft = null; render();
        } else if (action === 'format-open') {
          await guardBusy(target, async () => {
            const data = await call(`/api/admin/profilarr/formats/${id}`);
            const f = data.format;
            S.formatDetail = f;
            S.formatDraft = {
              id: f.id, name: f.name, application: f.application, description: f.description || '',
              source: f.source, userOwned: f.userOwned,
              conditions: (f.conditions || []).map((c) => ({ name: c.name, type: c.type, negate: !!c.negate, required: !!c.required, args: { ...(c.args || {}) } })),
            };
            render();
            root.querySelector('#pl-format-form')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
          });
        } else if (action === 'format-add-condition') {
          readFormatForm();
          S.formatDraft.conditions.push({ name: '', type: 'release_title', negate: false, required: false, args: {} });
          render();
        } else if (action === 'format-remove-condition') {
          readFormatForm();
          S.formatDraft.conditions.splice(Number(target.dataset.index), 1);
          render();
        } else if (action === 'format-delete') {
          if (!window.confirm(`Delete custom format "${target.dataset.name}"? Profiles that score it keep their other scores.`)) return;
          await guardBusy(target, async () => {
            const result = await call(`/api/admin/profilarr/formats/${id}`, { method: 'DELETE' });
            if (S.formatDraft?.id === Number(id)) S.formatDraft = null;
            await refreshAll(); render(); toastSafe(result.message || 'Custom format deleted.');
          });
        } else if (action === 'regex-find') {
          const q = root.querySelector('[name="regexQ"]')?.value.trim() || '';
          S.regexSearch.q = q;
          await guardBusy(target, async () => {
            const data = await call(`/api/admin/profilarr/regexes?limit=100${q ? '&q=' + encodeURIComponent(q) : ''}`);
            S.regexSearch.rows = data.regexes || []; S.regexSearch.ran = true; render();
          });
        } else if (action === 'regex-new') {
          S.regexDraft = { id: null, name: '', pattern: '', description: '' }; S.regexValidation = null; render();
        } else if (action === 'regex-cancel') {
          S.regexDraft = null; S.regexValidation = null; render();
        } else if (action === 'regex-open') {
          const row = (S.regexSearch.rows || []).find((r) => r.id === Number(id));
          if (row) { S.regexDraft = { id: row.id, name: row.name, pattern: row.pattern, description: row.description || '' }; S.regexValidation = null; render(); }
        } else if (action === 'regex-delete') {
          if (!window.confirm(`Delete regular expression "${target.dataset.name}"?`)) return;
          await guardBusy(target, async () => {
            const result = await call(`/api/admin/profilarr/regexes/${id}`, { method: 'DELETE' });
            S.regexSearch.rows = (S.regexSearch.rows || []).filter((r) => r.id !== Number(id));
            await refreshAll(); render(); toastSafe(result.message || 'Regular expression deleted.');
          });
        } else if (action === 'regex-validate') {
          readRegexForm();
          const result = await call('/api/admin/profilarr/validate-regex', { method: 'POST', body: { pattern: S.regexDraft.pattern } });
          S.regexValidation = result;
          render();
        } else if (action === 'lifecycle-diagnostics') {
          await guardBusy(target, async () => {
            S.diagnostics = await call('/api/admin/profilarr/diagnostics');
            render();
          });
        } else if (action === 'lifecycle-repair') {
          await guardBusy(target, async () => {
            const result = await call('/api/admin/profilarr/repair', { method: 'POST' });
            await refreshAll();
            S.diagnostics = await call('/api/admin/profilarr/diagnostics');
            render();
            toastSafe(result.message || 'Links repaired.');
          });
        } else if (action === 'run-rollback') {
          if (!window.confirm(`Roll back import run #${id}? This restores the Profilarr tables captured before that import.`)) return;
          await guardBusy(target, async () => {
            const result = await call(`/api/admin/profilarr/runs/${id}/rollback`, { method: 'POST' });
            await refreshAll();
            render();
            toastSafe(result.message || 'Import rolled back.');
          });
        }
      } catch (error) {
        toastSafe(error.message || 'The operation failed.');
      }
    });

    root.addEventListener('change', (event) => {
      const select = event.target.closest('[data-pl-cond-type]');
      if (select) {
        readFormatForm();
        const index = Number(select.dataset.plCondType);
        if (S.formatDraft?.conditions?.[index]) {
          S.formatDraft.conditions[index].type = select.value;
          S.formatDraft.conditions[index].args = {};
          render();
        }
        return;
      }
      const tier = event.target.closest('[data-pl-tier]');
      if (tier) {
        const index = Number(tier.dataset.plTier);
        if (S.draft?.items?.[index]) S.draft.items[index].allowed = tier.checked;
        // Update cutoff options without losing current selection.
        const form = root.querySelector('#pl-profile-form');
        if (form) {
          const cutoff = form.elements.cutoff;
          const current = cutoff.value;
          const allowed = S.draft.items.filter((t) => t.allowed).map((t) => t.name);
          cutoff.innerHTML = allowed.map((n) => `<option value="${esc(n)}">${esc(n)}</option>`).join('');
          cutoff.value = allowed.includes(current) ? current : (allowed[0] || '');
          S.detail.cutoff = allowed.includes(current) ? current : (allowed[0] || '');
        }
        return;
      }
      if (event.target.closest('#pl-sim-form')) {
        const form = root.querySelector('#pl-sim-form');
        if (form && event.target.name === 'releaseId') {
          S.sim.releaseId = form.elements.releaseId.value;
        }
      }
    });

    root.addEventListener('submit', async (event) => {
      const form = event.target.closest('form');
      if (!form || !root.contains(form)) return;
      event.preventDefault();
      try {
        if (form.id === 'pl-new-profile-form') {
          const body = {
            name: form.elements.name.value.trim(),
            application: form.elements.application.value,
            fromProfileId: form.elements.fromProfileId.value ? Number(form.elements.fromProfileId.value) : undefined,
          };
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            const data = await call('/api/admin/profilarr/profiles', { method: 'POST', body });
            S.newProfile = false;
            await refreshAll();
            await openProfile(data.profile.id);
            toastSafe(data.message || 'Profile created.');
          });
        } else if (form.id === 'pl-profile-form') {
          const body = {
            name: form.elements.name.value.trim(),
            description: form.elements.description.value.trim(),
            cutoff: form.elements.cutoff.value,
            upgradeAllowed: form.elements.upgradeAllowed.checked,
            minFormatScore: num(form.elements.minFormatScore.value),
            cutoffFormatScore: num(form.elements.cutoffFormatScore.value),
            minUpgradeFormatScore: num(form.elements.minUpgradeFormatScore.value),
            items: S.draft.items.map((t, i) => {
              const box = form.querySelector(`[data-pl-tier="${i}"]`);
              const tier = { name: t.name, allowed: box ? box.checked : !!t.allowed };
              if ((t.items || []).length) tier.items = t.items;
              return tier;
            }),
            formats: S.draft.formats.map((f, i) => {
              const input = form.querySelector(`[data-pl-score="${i}"]`);
              return { name: f.name, score: num(input ? input.value : f.score) };
            }),
          };
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            const data = await call(`/api/admin/profilarr/profiles/${S.detail.id}`, { method: 'PUT', body });
            const p = data.profile;
            S.detail = p;
            S.draft = {
              items: (p.items || []).map((t) => ({ name: t.name, allowed: !!t.allowed, items: t.items || [] })),
              formats: (p.formats || []).map((f) => ({ name: f.name, score: num(f.score), guideScore: f.guideScore, scoreSet: f.scoreSet, conditionCount: f.conditionCount })),
            };
            await refreshAll(); render(); toastSafe(data.message || 'Profile saved.');
          });
        } else if (form.id === 'pl-test-format-form') {
          const typedName = form.elements.formatName.value.trim();
          const pickedName = (S.tester.formatName || '').trim();
          const pickedId = form.elements.formatId.value ? Number(form.elements.formatId.value) : S.tester.formatId;
          const sameName = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
          let formatId = null;
          if (typedName) {
            // A typed name wins over a previously picked row: resolve it to the
            // exact (case-insensitive) format instead of testing the old choice.
            const findExact = (rows) => (rows || []).find((f) => sameName(f.name, typedName));
            let exact = findExact(S.formatSearch.rows);
            if (!exact && pickedId && sameName(pickedName, typedName)) {
              exact = { id: pickedId, name: pickedName };
            }
            if (!exact) {
              // Search wider than one row: substring matches sort around the
              // exact name (e.g. "FR HD Bluray Tier 01" before "HD Bluray Tier 01").
              const data = await call(`/api/admin/profilarr/formats?limit=50&q=${encodeURIComponent(typedName)}`);
              const rows = data.formats || [];
              exact = findExact(rows);
              if (!exact && rows.length === 1 && sameName(rows[0].name, typedName)) exact = rows[0];
            }
            if (exact) {
              formatId = exact.id;
              S.tester.formatId = exact.id;
              S.tester.formatName = exact.name;
            }
          } else if (pickedId) {
            formatId = pickedId;
          }
          S.tester.release = form.elements.release.value.trim();
          if (!formatId) { S.tester.error = 'Choose a custom format from the search results or type its exact name.'; S.tester.result = null; render(); return; }
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            try {
              const result = await call('/api/admin/profilarr/formats/test', {
                method: 'POST',
                body: { formatId, application: form.elements.application.value || undefined, release: S.tester.release },
              });
              S.tester.result = result; S.tester.error = '';
            } catch (error) {
              S.tester.result = null; S.tester.error = error.message || 'The test failed.';
            }
            render();
          });
        } else if (form.id === 'pl-sim-form') {
          const body = {
            profileId: Number(form.elements.profileId.value),
            releaseId: form.elements.releaseId.value ? Number(form.elements.releaseId.value) : undefined,
            release: form.elements.release.value.trim() || undefined,
            sizeGB: form.elements.sizeGB.value !== '' ? num(form.elements.sizeGB.value) : undefined,
            includeZero: form.elements.includeZero.checked,
          };
          S.sim.profileId = body.profileId;
          S.sim.releaseId = form.elements.releaseId.value;
          S.sim.release = body.release || '';
          S.sim.sizeGB = form.elements.sizeGB.value;
          S.sim.includeZero = body.includeZero;
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            try {
              const result = await call('/api/admin/profilarr/simulate', { method: 'POST', body });
              S.sim.result = result; S.sim.error = '';
            } catch (error) {
              S.sim.result = null; S.sim.error = error.message || 'The simulation failed.';
            }
            render();
          });
        } else if (form.id === 'pl-lifecycle-form') {
          const enabled = form.elements.scheduleEnabled.checked;
          const hours = num(form.elements.intervalHours.value, 24);
          const body = {
            conflictStrategy: form.elements.conflictStrategy.value,
            schedule: { enabled, intervalHours: hours },
          };
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            await call('/api/admin/profilarr/settings', { method: 'PUT', body });
            await refreshAll();
            render();
            toastSafe('Profilarr lifecycle settings saved.');
          });
        } else if (form.id === 'pl-regex-form') {
          readRegexForm();
          const body = { name: S.regexDraft.name, pattern: S.regexDraft.pattern, description: S.regexDraft.description };
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            const data = S.regexDraft.id
              ? await call(`/api/admin/profilarr/regexes/${S.regexDraft.id}`, { method: 'PUT', body })
              : await call('/api/admin/profilarr/regexes', { method: 'POST', body });
            S.regexDraft = null; S.regexValidation = null;
            const list = await call('/api/admin/profilarr/regexes?limit=100' + (S.regexSearch.q ? '&q=' + encodeURIComponent(S.regexSearch.q) : ''));
            S.regexSearch.rows = list.regexes || []; S.regexSearch.ran = true;
            await refreshAll(); render(); toastSafe(data.message || 'Regular expression saved.');
          });
        } else if (form.id === 'pl-format-form') {
          readFormatForm();
          const d = S.formatDraft;
          if (!d.conditions.length) { toastSafe('Add at least one condition.'); return; }
          const body = {
            name: d.name, application: d.application, description: d.description,
            conditions: d.conditions.map((c) => ({ name: c.name || TYPE_LABEL[c.type] || c.type, type: c.type, negate: !!c.negate, required: !!c.required, args: c.args || {} })),
          };
          await guardBusy(form.querySelector('button[type=submit]'), async () => {
            const data = d.id
              ? await call(`/api/admin/profilarr/formats/${d.id}`, { method: 'PUT', body })
              : await call('/api/admin/profilarr/formats', { method: 'POST', body });
            const f = data.format;
            S.formatDraft = {
              id: f.id, name: f.name, application: f.application, description: f.description || '',
              source: f.source, userOwned: f.userOwned,
              conditions: (f.conditions || []).map((c) => ({ name: c.name, type: c.type, negate: !!c.negate, required: !!c.required, args: { ...(c.args || {}) } })),
            };
            const q = S.formatSearch.q;
            const list = await call('/api/admin/profilarr/formats?limit=50' + (q ? '&q=' + encodeURIComponent(q) : ''));
            S.formatSearch.rows = list.formats || [];
            await refreshAll(); render(); toastSafe(data.message || 'Custom format saved.');
          });
        }
      } catch (error) {
        toastSafe(error.message || 'The operation failed.');
      }
    });
  }

  async function mount(element) {
    if (!element) return;
    reset();
    root = element;
    root.innerHTML = `${styles}<section class="setup-panel"><div class="panel-body"><p class="subtle">Loading Profilarr database…</p></div></section>`;
    bindEvents();
    try {
      await refreshAll();
      // Load a starter search so the tester and editors are usable right away.
      const [formatList, regexList, releaseList] = await Promise.all([
        call('/api/admin/profilarr/formats?limit=30').catch(() => ({ formats: [] })),
        call('/api/admin/profilarr/regexes?limit=50').catch(() => ({ regexes: [] })),
        call('/api/admin/profilarr/releases?limit=40').catch(() => ({ releases: [] })),
      ]);
      S.formatSearch.rows = formatList.formats || [];
      S.regexSearch.rows = regexList.regexes || [];
      S.releases = releaseList.releases || [];
      S.importBusy = false;
      render();
    } catch (error) {
      root.innerHTML = `${styles}<section class="setup-panel"><div class="panel-body"><p class="pl-error">The Profilarr database could not be loaded. ${esc(error.message || '')}</p></div></section>`;
    }
  }

  window.ProfilarrUI = { mount };
})();
