/**
 * Top Workbench Header Panel: mode badge, character profile switcher, New Character modal,
 * Planned/Live spec toggle, milestone & guardrail selectors, and PoB2 / .build export triggers.
 */

import {
  CLASSES_1_0,
  GUARDRAIL_PROFILES,
  MILESTONES_ORDER,
  MILESTONE_LABELS,
  escapeHtml,
} from '../core.js';

export function mountHeaderPanel(container, {
  mode = 'live',
  onSwitchCharacter,
  onCreateCharacter,
  onChangeSpecSource,
  onChangeMilestone,
  onChangeGuardrail,
  onExportBuild,
} = {}) {
  const isOffline = mode === 'offline';

  container.innerHTML = `
    <header class="workbench-header">
      <div class="brand-cluster">
        <div class="brand-mark" aria-hidden="true">⚔</div>
        <div class="brand-text">
          <div class="brand-title">poe2lab <span class="brand-sub">Conquerors of Wraeclast 1.0</span></div>
          <div class="brand-rev mono" data-health-rev>Connecting...</div>
        </div>
        <span class="mode-badge" data-mode-badge></span>
      </div>

      <div class="header-controls">
        <label class="control-group">
          <span class="control-label">Character</span>
          <div class="inline-join">
            <select class="select select-sm" data-char-select aria-label="Active character profile"></select>
            <button type="button" class="btn btn-sm" data-action="open-new-char" title="Create new character profile">+ New</button>
          </div>
        </label>

        <div class="control-group">
          <span class="control-label">Spec</span>
          <div class="segmented" role="group" aria-label="Spec source">
            <button type="button" class="seg-btn active" data-spec-btn="planned">Planned</button>
            <button type="button" class="seg-btn" data-spec-btn="live">Live</button>
          </div>
        </div>

        <label class="control-group">
          <span class="control-label">Milestone</span>
          <select class="select select-sm" data-milestone-select aria-label="Target milestone">
            ${MILESTONES_ORDER.map((m) => `<option value="${m}">${escapeHtml(MILESTONE_LABELS[m])}</option>`).join('')}
          </select>
        </label>

        <label class="control-group">
          <span class="control-label">Guardrail</span>
          <select class="select select-sm" data-guardrail-select aria-label="Guardrail profile">
            ${GUARDRAIL_PROFILES.map((p) => `<option value="${p}">${escapeHtml(p[0].toUpperCase() + p.slice(1))}</option>`).join('')}
          </select>
        </label>

        <div class="header-actions">
          <button type="button" class="btn btn-sm" data-action="copy-pob2" title="Generate and copy PoB2 Share Code">Copy PoB2 Code</button>
          <button type="button" class="btn btn-sm btn-gold" data-action="install-build" title="Export & install .build files into Windows BuildPlanner">Install .build</button>
        </div>
      </div>
    </header>

    <div class="modal-backdrop hidden" data-new-char-modal role="dialog" aria-modal="true" aria-labelledby="new-char-title">
      <div class="modal-card">
        <div class="modal-header">
          <h2 id="new-char-title">Create Character Profile</h2>
          <button type="button" class="btn-icon" data-action="close-new-char" aria-label="Close">✕</button>
        </div>
        <form data-new-char-form class="modal-form">
          <div class="form-grid">
            <label class="field">
              <span>Slug (folder id)</span>
              <input type="text" name="slug" class="input" required pattern="[a-z0-9_-]+" placeholder="e.g. blood-mage-alt" />
            </label>
            <label class="field">
              <span>Display Name</span>
              <input type="text" name="display_name" class="input" placeholder="e.g. Sanguine Weaver" />
            </label>
            <label class="field">
              <span>Class</span>
              <select name="class" class="select" data-new-class>
                ${CLASSES_1_0.map((c) => `<option value="${escapeHtml(c.name)}">${escapeHtml(c.name)}</option>`).join('')}
              </select>
            </label>
            <label class="field">
              <span>Ascendancy</span>
              <select name="ascendancy" class="select" data-new-asc></select>
            </label>
            <label class="field">
              <span>Level</span>
              <input type="number" name="current_level" class="input" min="1" max="100" value="1" />
            </label>
            <label class="field">
              <span>Milestone</span>
              <select name="current_milestone" class="select">
                ${MILESTONES_ORDER.map((m) => `<option value="${m}">${escapeHtml(MILESTONE_LABELS[m])}</option>`).join('')}
              </select>
            </label>
            <label class="field">
              <span>Guardrail Profile</span>
              <select name="guardrail_profile" class="select">
                ${GUARDRAIL_PROFILES.map((p) => `<option value="${p}">${escapeHtml(p)}</option>`).join('')}
              </select>
            </label>
          </div>
          <div class="form-error hidden" data-new-char-err></div>
          <div class="modal-footer">
            <button type="button" class="btn" data-action="close-new-char">Cancel</button>
            <button type="submit" class="btn btn-primary">Create Profile</button>
          </div>
        </form>
      </div>
    </div>

    <div class="modal-backdrop hidden" data-export-modal role="dialog" aria-modal="true" aria-labelledby="export-modal-title">
      <div class="modal-card">
        <div class="modal-header">
          <h2 id="export-modal-title">Export Report</h2>
          <button type="button" class="btn-icon" data-action="close-export-modal" aria-label="Close">✕</button>
        </div>
        <div class="export-modal-body" data-export-body></div>
      </div>
    </div>
  `;

  const modeBadge = container.querySelector('[data-mode-badge]');
  const healthRev = container.querySelector('[data-health-rev]');
  const charSelect = container.querySelector('[data-char-select]');
  const btnNewChar = container.querySelector('[data-action="open-new-char"]');
  const specBtns = container.querySelectorAll('[data-spec-btn]');
  const milestoneSelect = container.querySelector('[data-milestone-select]');
  const guardrailSelect = container.querySelector('[data-guardrail-select]');
  const btnCopyPob = container.querySelector('[data-action="copy-pob2"]');
  const btnInstallBuild = container.querySelector('[data-action="install-build"]');

  const modal = container.querySelector('[data-new-char-modal]');
  const newCharForm = container.querySelector('[data-new-char-form]');
  const newClassSelect = container.querySelector('[data-new-class]');
  const newAscSelect = container.querySelector('[data-new-asc]');
  const newCharErr = container.querySelector('[data-new-char-err]');

  const exportModal = container.querySelector('[data-export-modal]');
  const exportBody = container.querySelector('[data-export-body]');

  if (mode === 'offline') {
    modeBadge.textContent = 'OFFLINE SNAPSHOT';
    modeBadge.className = 'mode-badge mode-offline';
    btnNewChar.disabled = true;
    btnCopyPob.disabled = true;
    btnInstallBuild.disabled = true;
    guardrailSelect.disabled = true;
    milestoneSelect.disabled = true;
    specBtns.forEach((b) => {
      b.disabled = true;
    });
    btnNewChar.title = 'Disabled in Offline Snapshot mode';
    btnCopyPob.title = 'Disabled in Offline Snapshot mode';
    btnInstallBuild.title = 'Disabled in Offline Snapshot mode';
  } else if (mode === 'demo') {
    modeBadge.textContent = 'DEMO (?demo=1)';
    modeBadge.className = 'mode-badge mode-demo';
  } else {
    modeBadge.textContent = 'LIVE WORKBENCH';
    modeBadge.className = 'mode-badge mode-live';
  }

  function populateAscendancyOptions() {
    const cls = CLASSES_1_0.find((c) => c.name === newClassSelect.value);
    const opts = [`<option value="">None (Base Class)</option>`];
    if (cls) {
      for (const a of cls.ascendancies) {
        opts.push(`<option value="${escapeHtml(a.id)}">${escapeHtml(a.name)} (${escapeHtml(a.id)})</option>`);
      }
    }
    newAscSelect.innerHTML = opts.join('');
  }
  newClassSelect.addEventListener('change', populateAscendancyOptions);
  populateAscendancyOptions();

  btnNewChar.addEventListener('click', () => {
    if (isOffline) return;
    newCharErr.classList.add('hidden');
    modal.classList.remove('hidden');
  });
  container.querySelectorAll('[data-action="close-new-char"]').forEach((btn) => {
    btn.addEventListener('click', () => modal.classList.add('hidden'));
  });
  container.querySelector('[data-action="close-export-modal"]').addEventListener('click', () => {
    exportModal.classList.add('hidden');
  });

  newCharForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!onCreateCharacter) return;
    const fd = new FormData(newCharForm);
    const payload = {
      slug: String(fd.get('slug') || '').trim(),
      display_name: String(fd.get('display_name') || '').trim() || undefined,
      class: String(fd.get('class') || 'Witch'),
      ascendancy: String(fd.get('ascendancy') || '') || undefined,
      current_level: Number(fd.get('current_level') || 1),
      current_milestone: String(fd.get('current_milestone') || 'act1'),
      guardrail_profile: String(fd.get('guardrail_profile') || 'balanced'),
    };
    try {
      newCharErr.classList.add('hidden');
      await onCreateCharacter(payload);
      modal.classList.add('hidden');
      newCharForm.reset();
      populateAscendancyOptions();
    } catch (err) {
      newCharErr.textContent = err.message || 'Failed to create character';
      newCharErr.classList.remove('hidden');
    }
  });

  charSelect.addEventListener('change', () => {
    if (!isOffline && onSwitchCharacter && charSelect.value) {
      onSwitchCharacter(charSelect.value);
    }
  });

  specBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (isOffline) return;
      const spec = btn.dataset.specBtn;
      if (onChangeSpecSource) onChangeSpecSource(spec);
    });
  });

  milestoneSelect.addEventListener('change', () => {
    if (!isOffline && onChangeMilestone) {
      onChangeMilestone(milestoneSelect.value);
    }
  });

  guardrailSelect.addEventListener('change', () => {
    if (!isOffline && onChangeGuardrail) {
      onChangeGuardrail(guardrailSelect.value);
    }
  });

  async function handleExport(install) {
    if (isOffline || !onExportBuild) return;
    try {
      const res = await onExportBuild({ install, create_dir: install });
      if (!res) return;
      if (!install && res.share_code && navigator.clipboard?.writeText) {
        try {
          await navigator.clipboard.writeText(res.share_code);
        } catch {
          // clipboard permission optional; modal still shows code cleanly
        }
      }
      const filesHtml = (res.files || [])
        .map((f) => `<li><code>${escapeHtml(typeof f === 'string' ? f : f.filename || f.path || JSON.stringify(f))}</code></li>`)
        .join('');
      const installedHtml = (res.installed_paths || [])
        .map((p) => `<li><code>${escapeHtml(p)}</code></li>`)
        .join('');
      const warningsHtml = (res.warnings || [])
        .map((w) => `<li>${escapeHtml(typeof w === 'string' ? w : w.message || JSON.stringify(w))}</li>`)
        .join('');

      exportBody.innerHTML = `
        <div class="export-block">
          <div class="field-label">PoB2 Share Code</div>
          <textarea class="textarea mono" rows="4" readonly>${escapeHtml(res.share_code || '')}</textarea>
        </div>
        ${filesHtml ? `<div class="export-block"><div class="field-label">Staged .build Files</div><ul class="compact-list">${filesHtml}</ul></div>` : ''}
        ${installedHtml ? `<div class="export-block"><div class="field-label">Installed to BuildPlanner</div><ul class="compact-list">${installedHtml}</ul></div>` : ''}
        ${warningsHtml ? `<div class="export-block warn-box"><div class="field-label">Export Warnings</div><ul class="compact-list">${warningsHtml}</ul></div>` : ''}
      `;
      exportModal.classList.remove('hidden');
    } catch (err) {
      exportBody.innerHTML = `<div class="error-box">${escapeHtml(err.message || 'Export failed')}</div>`;
      exportModal.classList.remove('hidden');
    }
  }

  btnCopyPob.addEventListener('click', () => handleExport(false));
  btnInstallBuild.addEventListener('click', () => handleExport(true));

  return {
    update({ health, charactersResp, activeSlug, specSource, milestone, guardrailProfile }) {
      if (health) {
        const pob = health.pob2_rev ? String(health.pob2_rev).slice(0, 7) : '—';
        const tree = health.skilltree_rev ? String(health.skilltree_rev).slice(0, 7) : '—';
        healthRev.textContent = `PoB2 ${pob} · Tree ${tree} · v${health.server_version || '1.0'}`;
      }

      const chars = charactersResp?.characters || [];
      if (chars.length === 0) {
        charSelect.innerHTML = `<option value="">(No characters yet)</option>`;
        charSelect.disabled = true;
      } else {
        charSelect.disabled = isOffline;
        charSelect.innerHTML = chars
          .map((c) => {
            const label = `${c.display_name || c.slug} (Lv${c.current_level || 1} ${c.class}${c.ascendancy ? `/${c.ascendancy}` : ''})`;
            return `<option value="${escapeHtml(c.slug)}" ${c.slug === activeSlug ? 'selected' : ''}>${escapeHtml(label)}</option>`;
          })
          .join('');
      }

      specBtns.forEach((btn) => {
        const active = btn.dataset.specBtn === (specSource || 'planned');
        btn.classList.toggle('active', active);
        btn.setAttribute('aria-pressed', String(active));
      });

      if (milestone) milestoneSelect.value = milestone;
      if (guardrailProfile) guardrailSelect.value = guardrailProfile;
    },

    openNewCharacterModal() {
      if (isOffline) return;
      newCharErr.classList.add('hidden');
      modal.classList.remove('hidden');
    },
  };
}
