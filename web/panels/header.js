/**
 * Top Workbench Header Panel: mode badge, character profile switcher, New Character modal,
 * Planned/Live spec toggle, milestone & guardrail selectors, and PoB2 / .build export triggers.
 */

import { CLASSES_1_0, GUARDRAIL_PROFILES, MILESTONES_ORDER, MILESTONE_LABELS, escapeHtml } from '../core.js';

export function formatAscendancyName(ascendancy, className = '') {
  const raw = String(ascendancy || '').trim();
  if (!raw) return '';
  const cls = className ? CLASSES_1_0.find((c) => c.name === className) : null;
  if (cls) {
    const match = cls.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  for (const entry of CLASSES_1_0) {
    const match = entry.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  return raw;
}

export function formatCharacterOptionLabel(char) {
  if (!char) return '';
  const name = char.display_name || char.slug || 'Unnamed';
  const level = char.current_level || 1;
  const ascName = formatAscendancyName(char.ascendancy, char.class);
  const classPart = ascName || char.class || '';
  return classPart ? `${name} (Lv${level} · ${classPart})` : `${name} (Lv${level})`;
}

export function isPointerOutsideRect(rect, clientX, clientY) {
  if (!rect) return false;
  return clientX < rect.left || clientX > rect.right || clientY < rect.top || clientY > rect.bottom;
}

let cachedDisplayTransition;
function canTransitionDisplay() {
  if (cachedDisplayTransition !== undefined) return cachedDisplayTransition;
  if (typeof document === 'undefined' || !window.CSS?.supports?.('transition-behavior', 'allow-discrete') || !document.body) {
    return false;
  }
  const probe = document.createElement('div');
  probe.style.cssText = 'transition: display 1s allow-discrete !important; display: block;';
  document.body.appendChild(probe);
  getComputedStyle(probe).display;
  probe.style.display = 'none';
  cachedDisplayTransition = getComputedStyle(probe).display === 'block';
  probe.remove();
  return cachedDisplayTransition;
}

function supportsTopLayerExit() {
  return Boolean(typeof window !== 'undefined' && window.CSS?.supports?.('overlay', 'auto') && canTransitionDisplay());
}

function openModalDialog(dialog) {
  if (!dialog || dialog.open) return;
  dialog.removeAttribute('data-closing');
  if (typeof dialog.showModal === 'function') dialog.showModal();
  else dialog.setAttribute('open', '');
}

async function closeModalDialog(dialog) {
  if (!dialog || !dialog.open) return;
  if (!supportsTopLayerExit()) {
    dialog.setAttribute('data-closing', '');
    const anims = typeof dialog.getAnimations === 'function' ? dialog.getAnimations({ subtree: true }) : [];
    if (anims.length > 0) {
      await Promise.race([Promise.allSettled(anims.map((a) => a.finished)), new Promise((r) => setTimeout(r, 400))]);
    }
    if (!dialog.hasAttribute('data-closing')) return;
    dialog.removeAttribute('data-closing');
  }
  if (typeof dialog.close === 'function') dialog.close();
  else dialog.removeAttribute('open');
}

function attachModalBehavior(dialog) {
  if (!dialog) return;
  dialog.addEventListener('close', () => {
    dialog.removeAttribute('data-closing');
    dialog.returnValue = '';
  });
  dialog.addEventListener('cancel', (e) => {
    if (!supportsTopLayerExit()) {
      e.preventDefault();
      closeModalDialog(dialog);
    }
  });
  if (typeof HTMLDialogElement !== 'undefined' && !('closedBy' in HTMLDialogElement.prototype)) {
    let pressedOutside = false;
    dialog.addEventListener('pointerdown', (e) => {
      pressedOutside = isPointerOutsideRect(dialog.getBoundingClientRect(), e.clientX, e.clientY);
    });
    dialog.addEventListener('pointerup', (e) => {
      if (pressedOutside && isPointerOutsideRect(dialog.getBoundingClientRect(), e.clientX, e.clientY)) closeModalDialog(dialog);
      pressedOutside = false;
    });
  }
}

export function mountHeaderPanel(container, { mode = 'live', onSwitchCharacter, onCreateCharacter, onChangeSpecSource, onChangeMilestone, onChangeGuardrail, onExportBuild } = {}) {
  const isOffline = mode === 'offline';
  let isSyncing = false;

  container.innerHTML = `
    <header class="workbench-header">
      <div class="brand-cluster">
        <div class="brand-mark" aria-hidden="true">⚔</div>
        <div class="brand-text">
          <h1 class="brand-title">poe2lab <span class="brand-sub">1.0</span></h1>
        </div>
        <div class="header-status" data-header-status title="Connecting to poe2lab workbench...">
          <span class="status-dot" aria-hidden="true"></span>
          <span class="brand-rev mono" data-health-rev>Connecting...</span>
        </div>
        <span class="mode-badge hidden" data-mode-badge></span>
      </div>

      <div class="header-controls">
        <label class="control-group">
          <span class="control-label">Character</span>
          <div class="inline-join">
            <select class="select select-sm char-select" data-char-select aria-label="Active character profile"></select>
            <button type="button" class="btn btn-sm" data-action="open-new-char" title="Create new character profile">+ New</button>
          </div>
        </label>

        <div class="control-group">
          <span class="control-label">Spec</span>
          <div class="segmented" role="group" aria-label="Spec source">
            <button type="button" class="seg-btn active" data-spec-btn="planned" title="Inspect planned build specification (spec.toml)">Planned</button>
            <button type="button" class="seg-btn" data-spec-btn="live" title="Inspect live character snapshot (live.toml)">Live</button>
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
          <button type="button" class="btn btn-sm" data-action="copy-pob2" title="Generate and copy PoB2 Share Code">Copy PoB2</button>
          <button type="button" class="btn btn-sm btn-gold" data-action="install-build" title="Export & install .build files into Windows BuildPlanner">Install .build</button>
          <span class="companion-trigger-slot" data-companion-trigger-slot></span>
        </div>
      </div>
    </header>

    <dialog class="modal-dialog" closedby="any" data-new-char-modal aria-labelledby="new-char-title">
      <div class="modal-header">
        <h2 id="new-char-title">Create Character Profile</h2>
        <button type="button" class="btn-icon" data-action="close-new-char" aria-label="Close">✕</button>
      </div>
      <form data-new-char-form class="modal-form">
        <div class="form-grid">
          <label class="field">
            <span>Slug (folder id)</span>
            <input type="text" name="slug" class="input" required autofocus pattern="[a-z0-9_-]+" placeholder="e.g. blood-mage-alt" />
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
        <div class="form-error hidden" data-new-char-err role="alert"></div>
        <div class="modal-footer">
          <button type="button" class="btn" data-action="close-new-char">Cancel</button>
          <button type="submit" class="btn btn-primary">Create Profile</button>
        </div>
      </form>
    </dialog>

    <dialog class="modal-dialog" closedby="any" data-export-modal aria-labelledby="export-modal-title">
      <div class="modal-header">
        <h2 id="export-modal-title">Export Report</h2>
        <button type="button" class="btn-icon" data-action="close-export-modal" aria-label="Close" autofocus>✕</button>
      </div>
      <div class="export-modal-body" data-export-body></div>
    </dialog>
  `;

  const modeBadge = container.querySelector('[data-mode-badge]');
  const headerStatus = container.querySelector('[data-header-status]');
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
    modeBadge.textContent = 'OFFLINE';
    modeBadge.className = 'mode-badge mode-offline';
    modeBadge.title = 'Read-only Offline Snapshot bundle';
    for (const el of [btnNewChar, btnCopyPob, btnInstallBuild, guardrailSelect, milestoneSelect, ...specBtns]) {
      el.disabled = true;
      el.title = 'Disabled in Offline Snapshot mode';
    }
  } else if (mode === 'demo') {
    modeBadge.textContent = 'DEMO';
    modeBadge.className = 'mode-badge mode-demo';
    modeBadge.title = 'Interactive Demo fixture mode (?demo=1)';
  } else {
    modeBadge.textContent = '';
    modeBadge.className = 'mode-badge hidden';
  }

  function populateAscendancyOptions() {
    const cls = CLASSES_1_0.find((c) => c.name === newClassSelect.value);
    const opts = [`<option value="">None (Base Class)</option>`];
    if (cls) {
      for (const a of cls.ascendancies) {
        opts.push(`<option value="${escapeHtml(a.id)}">${escapeHtml(a.name)}</option>`);
      }
    }
    newAscSelect.innerHTML = opts.join('');
  }
  newClassSelect.addEventListener('change', populateAscendancyOptions);
  populateAscendancyOptions();

  attachModalBehavior(modal);
  attachModalBehavior(exportModal);

  btnNewChar.addEventListener('click', () => {
    if (isOffline) return;
    newCharErr.classList.add('hidden');
    openModalDialog(modal);
  });
  container.querySelectorAll('[data-action="close-new-char"]').forEach((btn) => {
    btn.addEventListener('click', () => closeModalDialog(modal));
  });
  container.querySelector('[data-action="close-export-modal"]').addEventListener('click', () => {
    closeModalDialog(exportModal);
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
      await closeModalDialog(modal);
      newCharForm.reset();
      populateAscendancyOptions();
    } catch (err) {
      newCharErr.textContent = err.message || 'Failed to create character';
      newCharErr.classList.remove('hidden');
    }
  });

  charSelect.addEventListener('change', () => {
    if (!isSyncing && !isOffline && onSwitchCharacter && charSelect.value) onSwitchCharacter(charSelect.value);
  });
  specBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!isSyncing && !isOffline && !btn.disabled && onChangeSpecSource) onChangeSpecSource(btn.dataset.specBtn);
    });
  });
  milestoneSelect.addEventListener('change', () => {
    if (!isSyncing && !isOffline && onChangeMilestone) onChangeMilestone(milestoneSelect.value);
  });
  guardrailSelect.addEventListener('change', () => {
    if (!isSyncing && !isOffline && onChangeGuardrail) onChangeGuardrail(guardrailSelect.value);
  });

  async function handleExport(install) {
    if (isOffline || !onExportBuild) return;
    try {
      const res = await onExportBuild({ install, create_dir: install });
      if (!res) return;
      if (!install && res.share_code && navigator.clipboard?.writeText) {
        try {
          await navigator.clipboard.writeText(res.share_code);
        } catch {}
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
        ${warningsHtml ? `<div class="export-block alert alert-warn"><div class="field-label">Export Warnings</div><ul class="compact-list">${warningsHtml}</ul></div>` : ''}
      `;
      openModalDialog(exportModal);
    } catch (err) {
      exportBody.innerHTML = `<div class="alert alert-bad" role="alert">${escapeHtml(err.message || 'Export failed')}</div>`;
      openModalDialog(exportModal);
    }
  }

  btnCopyPob.addEventListener('click', () => handleExport(false));
  btnInstallBuild.addEventListener('click', () => handleExport(true));

  return {
    update({ health, charactersResp, activeSlug, specSource, milestone, guardrailProfile, hasLiveSnapshot = false }) {
      isSyncing = true;
      try {
        if (health) {
          const pob = health.pob2_rev ? String(health.pob2_rev).slice(0, 7) : '—';
          const tree = health.skilltree_rev ? String(health.skilltree_rev).slice(0, 7) : '—';
          const ver = health.server_version || '1.0';
          healthRev.textContent = `PoB2 ${pob} · Tree ${tree}`;
          if (headerStatus) {
            const modeLabel = mode === 'offline' ? 'Offline Snapshot' : mode === 'demo' ? 'Demo Mode' : 'Live Workbench';
            headerStatus.title = `${modeLabel} · PoB2 ${health.pob2_rev || '—'} · Tree ${health.skilltree_rev || '—'} · v${ver}`;
          }
        }

        const chars = charactersResp?.characters || [];
        const activeChar = chars.find((c) => c.slug === activeSlug) || null;
        if (chars.length === 0) {
          charSelect.innerHTML = `<option value="">(No characters yet)</option>`;
          charSelect.disabled = true;
        } else {
          charSelect.disabled = isOffline;
          charSelect.innerHTML = chars
            .map((c) => {
              const label = formatCharacterOptionLabel(c);
              return `<option value="${escapeHtml(c.slug)}" ${c.slug === activeSlug ? 'selected' : ''}>${escapeHtml(label)}</option>`;
            })
            .join('');
          if (activeSlug) charSelect.value = activeSlug;
        }

        const hasLiveSpec =
          typeof activeChar?.has_live_spec === 'boolean'
            ? activeChar.has_live_spec
            : Boolean(hasLiveSnapshot);

        specBtns.forEach((btn) => {
          const isLiveBtn = btn.dataset.specBtn === 'live';
          const active = btn.dataset.specBtn === (specSource || 'planned');
          btn.classList.toggle('active', active);
          btn.setAttribute('aria-pressed', String(active));
          if (isOffline) {
            btn.disabled = true;
            btn.title = 'Disabled in Offline Snapshot mode';
          } else if (isLiveBtn && !hasLiveSpec) {
            btn.disabled = true;
            btn.title = 'No live.toml snapshot yet — run `poe2lab char snapshot` to compare your live character';
          } else if (isLiveBtn) {
            btn.disabled = false;
            btn.title = 'Inspect live character snapshot (live.toml)';
          } else {
            btn.disabled = false;
            btn.title = 'Inspect planned build specification (spec.toml)';
          }
        });

        if (milestone) milestoneSelect.value = milestone;
        if (guardrailProfile) guardrailSelect.value = guardrailProfile;
      } finally {
        isSyncing = false;
      }
    },

    openNewCharacterModal() {
      if (isOffline) return;
      newCharErr.classList.add('hidden');
      openModalDialog(modal);
    },

    getCompanionTriggerMount() {
      return container.querySelector('[data-companion-trigger-slot]');
    },
  };
}
