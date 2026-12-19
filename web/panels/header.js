import { CLASSES_1_0, escapeHtml, formatAscendancyName } from '../core.js';
import { loadClassPortraitDataUrl } from '../game_assets.js';
import { MILESTONE_LABELS } from '../milestones.js';
import { mountActSplitBar } from './act_bar.js';
import { formatLiveZonePill } from './companion_zone.js';
import { renderBuildExportHtml, renderFilterExportHtml } from './header_export.js';
import {
  attachNativeModalBehavior,
  buildWorkbenchHeaderShellHtml,
  closeNativeModalDialog,
  openNativeModalDialog,
} from './live_dialogs.js';

export const VALID_LAYOUT_MODES = Object.freeze(['tree', 'split', 'play']);

export function normalizeLayoutMode(mode) {
  const clean = String(mode || '').trim().toLowerCase();
  return VALID_LAYOUT_MODES.includes(clean) ? clean : 'split';
}

export function formatCharacterOptionLabel(char) {
  if (!char) return '';
  const name = char.display_name || char.slug || 'Unnamed';
  const level = char.current_level || 1;
  const ascName = formatAscendancyName(char.ascendancy, char.class);
  const classPart = ascName || char.class || '';
  return classPart ? `${name} (Lv${level} · ${classPart})` : `${name} (Lv${level})`;
}

function buildAscendancyOptionsHtml(className) {
  const cls = CLASSES_1_0.find((c) => c.name === className);
  const opts = [`<option value="">None (Base Class)</option>`];
  if (cls) {
    for (const a of cls.ascendancies) {
      opts.push(`<option value="${escapeHtml(a.id)}">${escapeHtml(a.name)}</option>`);
    }
  }
  return opts.join('');
}

export function mountHeaderPanel(
  container,
  {
    mode = 'live',
    bootstrap = null,
    onSwitchCharacter,
    onCreateCharacter,
    onChangeSpecSource,
    onStartLiveClick,
    onChangeMilestone,
    onChangeGuardrail,
    onExportBuild,
    onExportFilter,
    onChangeLayoutMode,
    onUpdateInGameName,
    onUpdateCharacterMeta,
  } = {}
) {
  const isOffline = mode === 'offline';
  let isSyncing = false;
  let lastPortraitKey = '';
  let lastCharOptionsHtml = '';
  let lastMetaClass = '';
  let currentHasLiveSpec = false;

  container.innerHTML = buildWorkbenchHeaderShellHtml();

  const modeBadge = container.querySelector('[data-mode-badge]');
  const headerStatus = container.querySelector('[data-header-status]');
  const healthRev = container.querySelector('[data-health-rev]');
  const charPortrait = container.querySelector('[data-char-portrait]');
  const charSelect = container.querySelector('[data-char-select]');
  const btnNewChar = container.querySelector('[data-action="open-new-char"]');
  const specBtns = container.querySelectorAll('[data-spec-btn]');
  const layoutBtns = container.querySelectorAll('[data-layout-btn]');
  const actSplitSlot = container.querySelector('[data-act-split-slot]');
  const actSplitBar = mountActSplitBar(actSplitSlot, {
    mode,
    onSelectMilestone: (ms) => {
      if (!isSyncing && onChangeMilestone) onChangeMilestone(ms);
    },
  });
  const guardrailSelect = container.querySelector('[data-guardrail-select]');
  const metaForm = container.querySelector('[data-profile-meta-form]');
  const levelInput = container.querySelector('[data-level-input]');
  const ascInput = container.querySelector('[data-asc-input]');
  const ignInput = container.querySelector('[data-ign-input]');
  const metaSaveBtn = container.querySelector('[data-meta-save]');
  const btnCopyPob = container.querySelector('[data-action="copy-pob2"]');
  const btnInstallBuild = container.querySelector('[data-action="install-build"]');
  const btnExportFilter = container.querySelector('[data-action="export-filter"]');
  const liveZonePill = container.querySelector('[data-live-zone-pill]');
  const buildTrigger = container.querySelector('[data-action="build-menu-toggle"]');
  const buildPopover = container.querySelector('#build-menu-popover');
  const buildCloseBtn = container.querySelector('[data-build-menu-close]');

  const modal = container.querySelector('[data-new-char-modal]');
  const newCharForm = container.querySelector('[data-new-char-form]');
  const newClassSelect = container.querySelector('[data-new-class]');
  const newAscSelect = container.querySelector('[data-new-asc]');
  const newCharErr = container.querySelector('[data-new-char-err]');
  const exportModal = container.querySelector('[data-export-modal]');
  const exportBody = container.querySelector('[data-export-body]');

  const supportsNativePopover =
    typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');
  const hideBuildMenu = ({ restoreFocus = false } = {}) => {
    if (!buildPopover) return;
    if (supportsNativePopover && typeof buildPopover.hidePopover === 'function') {
      try { buildPopover.hidePopover(); } catch {}
    } else {
      buildPopover.classList.remove('is-open');
    }
    if (restoreFocus) buildTrigger?.focus();
  };

  if (buildPopover && !supportsNativePopover && buildTrigger) {
    buildTrigger.addEventListener('click', () => buildPopover.classList.toggle('is-open'));
    document.addEventListener('pointerdown', (e) => {
      if (buildPopover.classList.contains('is-open') && !buildPopover.contains(e.target) && !buildTrigger.contains(e.target)) {
        hideBuildMenu();
      }
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && buildPopover.classList.contains('is-open')) hideBuildMenu({ restoreFocus: true });
    });
  }
  buildCloseBtn?.addEventListener('click', () => hideBuildMenu({ restoreFocus: true }));

  if (mode === 'offline') {
    modeBadge.textContent = 'OFFLINE';
    modeBadge.className = 'mode-badge mode-offline';
    modeBadge.title = 'Read-only Offline Snapshot bundle';
    for (const el of [
      btnNewChar, btnCopyPob, btnInstallBuild, btnExportFilter, guardrailSelect,
      levelInput, ascInput, ignInput, metaSaveBtn, ...specBtns,
    ]) {
      if (el) { el.disabled = true; el.title = 'Disabled in Offline Snapshot mode'; }
    }
  } else {
    modeBadge.textContent = '';
    modeBadge.className = 'mode-badge hidden';
  }

  function populateNewCharAscendancy() {
    newAscSelect.innerHTML = buildAscendancyOptionsHtml(newClassSelect.value);
  }
  newClassSelect.addEventListener('change', populateNewCharAscendancy);
  populateNewCharAscendancy();

  attachNativeModalBehavior(modal);
  attachNativeModalBehavior(exportModal);

  btnNewChar.addEventListener('click', () => {
    if (isOffline) return;
    hideBuildMenu();
    newCharErr.classList.add('hidden');
    openNativeModalDialog(modal);
  });
  container.querySelectorAll('[data-action="close-new-char"]').forEach((btn) => {
    btn.addEventListener('click', () => closeNativeModalDialog(modal));
  });
  container.querySelector('[data-action="close-export-modal"]').addEventListener('click', () => {
    closeNativeModalDialog(exportModal);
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
      await closeNativeModalDialog(modal);
      newCharForm.reset();
      populateNewCharAscendancy();
    } catch (err) {
      newCharErr.textContent = err.message || 'Failed to create character';
      newCharErr.classList.remove('hidden');
    }
  });

  charSelect.addEventListener('change', () => {
    if (!isSyncing && onSwitchCharacter && charSelect.value) onSwitchCharacter(charSelect.value);
  });

  metaForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (isOffline) return;
    const in_game_name = String(ignInput?.value || '').trim();
    const rawLevel = Number(levelInput?.value || 1);
    const current_level = Number.isFinite(rawLevel) ? Math.max(1, Math.min(100, Math.round(rawLevel))) : 1;
    const ascendancy = String(ascInput?.value || '').trim();
    try {
      if (onUpdateCharacterMeta) {
        await onUpdateCharacterMeta({ in_game_name, current_level, ascendancy });
      } else if (onUpdateInGameName) {
        await onUpdateInGameName(in_game_name);
      }
      hideBuildMenu();
    } catch {}
  });

  specBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (isSyncing || isOffline || btn.disabled) return;
      if (btn.dataset.specBtn === 'live' && !currentHasLiveSpec) {
        onStartLiveClick?.();
        return;
      }
      onChangeSpecSource?.(btn.dataset.specBtn);
    });
  });

  layoutBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!isSyncing && onChangeLayoutMode) onChangeLayoutMode(normalizeLayoutMode(btn.dataset.layoutBtn));
    });
  });
  guardrailSelect.addEventListener('change', () => {
    if (!isSyncing && !isOffline && onChangeGuardrail) {
      hideBuildMenu();
      onChangeGuardrail(guardrailSelect.value);
    }
  });

  async function handleExport(install) {
    if (isOffline || !onExportBuild) return;
    hideBuildMenu();
    try {
      const res = await onExportBuild({ install, create_dir: install });
      if (!res) return;
      if (!install && res.share_code && navigator.clipboard?.writeText) {
        try { await navigator.clipboard.writeText(res.share_code); } catch {}
      }
      exportBody.innerHTML = renderBuildExportHtml(res);
      openNativeModalDialog(exportModal);
    } catch (err) {
      exportBody.innerHTML = `<div class="alert alert-bad" role="alert">${escapeHtml(err.message || 'Export failed')}</div>`;
      openNativeModalDialog(exportModal);
    }
  }

  async function handleExportFilter(install) {
    if (isOffline || !onExportFilter) return;
    hideBuildMenu();
    try {
      const res = await onExportFilter({ install, create_dir: install });
      if (!res) return;
      exportBody.innerHTML = renderFilterExportHtml(res, { canInstall: !isOffline });
      exportBody.querySelector('[data-action="copy-filter-text"]')?.addEventListener('click', async () => {
        if (res.filter_text && navigator.clipboard?.writeText) {
          try { await navigator.clipboard.writeText(res.filter_text); } catch {}
        }
      });
      exportBody.querySelector('[data-action="install-filter-file"]')?.addEventListener('click', () => handleExportFilter(true));
      openNativeModalDialog(exportModal);
    } catch (err) {
      exportBody.innerHTML = `<div class="alert alert-bad" role="alert">${escapeHtml(err.message || 'Loot filter export failed')}</div>`;
      openNativeModalDialog(exportModal);
    }
  }

  btnCopyPob.addEventListener('click', () => handleExport(false));
  btnInstallBuild.addEventListener('click', () => handleExport(true));
  btnExportFilter?.addEventListener('click', () => handleExportFilter(false));

  function syncLayoutButtons(layoutMode) {
    const clean = normalizeLayoutMode(layoutMode);
    layoutBtns.forEach((btn) => {
      const active = btn.dataset.layoutBtn === clean;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-pressed', String(active));
    });
  }

  return {
    update({
      health,
      charactersResp,
      activeSlug,
      specSource,
      milestone,
      guardrailProfile,
      hasLiveSnapshot = false,
      layoutMode = 'split',
      stagedMilestones = [],
      availableMilestones = null,
      milestoneLoading = false,
    }) {
      isSyncing = true;
      try {
        if (health) {
          const pob = health.pob2_rev ? String(health.pob2_rev).slice(0, 7) : '—';
          const tree = health.skilltree_rev ? String(health.skilltree_rev).slice(0, 7) : '—';
          const ver = health.server_version || '1.0';
          healthRev.textContent = `PoB2 ${pob} · Tree ${tree}`;
          if (headerStatus) {
            const modeLabel = mode === 'offline' ? 'Offline Snapshot' : 'Live Workbench';
            headerStatus.title = `${modeLabel} · PoB2 ${health.pob2_rev || '—'} · Tree ${health.skilltree_rev || '—'} · v${ver}`;
          }
        }
        const chars = charactersResp?.characters || [];
        const activeChar = chars.find((c) => c.slug === activeSlug) || null;
        if (chars.length === 0) {
          const emptyHtml = `<option value="">(No characters yet)</option>`;
          if (lastCharOptionsHtml !== emptyHtml) { charSelect.innerHTML = emptyHtml; lastCharOptionsHtml = emptyHtml; }
          charSelect.disabled = true;
        } else {
          charSelect.disabled = isOffline && chars.length <= 1;
          const optsHtml = chars
            .map((c) => `<option value="${escapeHtml(c.slug)}">${escapeHtml(formatCharacterOptionLabel(c))}</option>`)
            .join('');
          if (lastCharOptionsHtml !== optsHtml) { charSelect.innerHTML = optsHtml; lastCharOptionsHtml = optsHtml; }
          if (activeSlug) charSelect.value = activeSlug;
        }
        if (ignInput) ignInput.value = activeChar?.in_game_name || '';
        if (levelInput) levelInput.value = String(activeChar?.current_level || 1);
        if (ascInput) {
          const clsName = activeChar?.class || '';
          if (clsName !== lastMetaClass) {
            lastMetaClass = clsName;
            ascInput.innerHTML = buildAscendancyOptionsHtml(clsName);
          }
          ascInput.value = activeChar?.ascendancy || '';
        }
        const portraitKey = activeChar?.class ? `${activeChar.class}|${activeChar.ascendancy || ''}` : '';
        if (charPortrait && portraitKey !== lastPortraitKey) {
          lastPortraitKey = portraitKey;
          if (!portraitKey) {
            charPortrait.classList.add('hidden');
            charPortrait.innerHTML = '';
          } else {
            loadClassPortraitDataUrl(activeChar.class, activeChar.ascendancy || '', { mode, bootstrap }).then((url) => {
              if (lastPortraitKey !== portraitKey) return;
              if (url) {
                charPortrait.innerHTML = `<img class="header-portrait-img" src="${escapeHtml(url)}" alt="" />`;
                charPortrait.classList.remove('hidden');
              } else {
                charPortrait.classList.add('hidden');
              }
            });
          }
        }
        const hasLiveSpec =
          typeof activeChar?.has_live_spec === 'boolean' ? activeChar.has_live_spec : Boolean(hasLiveSnapshot);
        currentHasLiveSpec = hasLiveSpec;
        specBtns.forEach((btn) => {
          const isLiveBtn = btn.dataset.specBtn === 'live';
          const active = btn.dataset.specBtn === (specSource || 'planned');
          btn.classList.toggle('active', active);
          btn.setAttribute('aria-pressed', String(active));
          btn.classList.toggle('is-start-live', !isOffline && isLiveBtn && !hasLiveSpec);
          if (isOffline) {
            btn.disabled = true;
            btn.title = 'Disabled in Offline Snapshot mode';
            if (isLiveBtn) btn.textContent = 'Live';
          } else if (isLiveBtn && !hasLiveSpec) {
            btn.disabled = false;
            btn.textContent = 'Start Live';
            btn.title = 'Initialize live.toml to track your real in-game gear, passives, and gems';
          } else {
            btn.disabled = false;
            if (isLiveBtn) btn.textContent = 'Live';
            btn.title = isLiveBtn
              ? 'Inspect & edit live character sheet (live.toml)'
              : 'Inspect planned build specification (spec.toml)';
          }
        });
        if (milestone) {
          actSplitBar?.update({
            milestone,
            liveMilestone: activeChar?.current_milestone || null,
            stagedMilestones,
            availableMilestones,
            loading: milestoneLoading,
          });
          if (btnCopyPob && !isOffline) {
            const msLabel = MILESTONE_LABELS[milestone] || milestone;
            btnCopyPob.textContent = `Copy PoB2 Code (${msLabel})`;
            btnCopyPob.title = `Generate and copy PoB2 Share Code for ${msLabel}`;
          }
        }
        if (guardrailProfile) guardrailSelect.value = guardrailProfile;
        syncLayoutButtons(layoutMode);
      } finally {
        isSyncing = false;
      }
    },
    setLayoutMode: syncLayoutButtons,
    setCurrentZone(zone) {
      if (!liveZonePill) return;
      const info = formatLiveZonePill(zone);
      if (!info) {
        liveZonePill.textContent = '';
        liveZonePill.title = '';
        liveZonePill.className = 'header-zone-pill hidden';
        return;
      }
      liveZonePill.textContent = info.text;
      liveZonePill.title = info.title;
      liveZonePill.className = `header-zone-pill tone-${info.tone}`;
    },
    openNewCharacterModal() {
      if (isOffline) return;
      hideBuildMenu();
      newCharErr.classList.add('hidden');
      openNativeModalDialog(modal);
    },
    getCompanionTriggerMount() {
      return container.querySelector('[data-companion-trigger-slot]');
    },
  };
}
