import { CLASSES_1_0, escapeHtml, formatAscendancyName } from '../core.js';
import { loadClassPortraitDataUrl } from '../game_assets.js';
import { bindPopoverFallbacks } from '../live_state.js';
import { MILESTONE_LABELS } from '../milestones.js';
import { mountActSplitBar } from './act_bar.js';
import { formatLiveZonePill } from './companion_zone.js';
import { bindFilterStrictness, renderBuildExportHtml, renderFilterExportHtml } from './header_export.js';
import {
  attachNativeModalBehavior,
  buildWorkbenchHeaderShellHtml,
  closeNativeModalDialog,
  openNativeModalDialog,
} from './live_dialogs.js';

const VALID_LAYOUT_MODES = Object.freeze(['tree', 'split', 'play']);

export function normalizeLayoutMode(mode) {
  const clean = String(mode || '').trim().toLowerCase();
  return VALID_LAYOUT_MODES.includes(clean) ? clean : 'split';
}

export function formatCharacterOptionLabel(char) {
  if (!char) return '';
  const name = char.display_name || char.slug || 'Unnamed';
  const level = char.current_level || 1;
  const ascName = formatAscendancyName(char.ascendancy);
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
    onResetLiveClick,
    onChangeMilestone,
    onChangeGuardrail,
    onExportBuild,
    onExportFilter,
    onChangeLayoutMode,
    onUpdateCharacterMeta,
  } = {}
) {
  const isOffline = mode === 'offline';
  let lastPortraitKey = '';
  let lastCharOptionsHtml = '';
  let lastMetaClass = '';

  container.innerHTML = buildWorkbenchHeaderShellHtml();

  const modeBadge = container.querySelector('[data-mode-badge]');
  const headerStatus = container.querySelector('[data-header-status]');
  const healthRev = container.querySelector('[data-health-rev]');
  const charPortrait = container.querySelector('[data-char-portrait]');
  const charSelect = container.querySelector('[data-char-select]');
  const btnNewChar = container.querySelector('[data-action="open-new-char"]');
  const layoutBtns = container.querySelectorAll('[data-layout-btn]');
  const actSplitSlot = container.querySelector('[data-act-split-slot]');
  const actSplitBar = mountActSplitBar(actSplitSlot, {
    mode,
    onSelectMilestone: onChangeMilestone,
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
  const btnResetLive = container.querySelector('[data-action="reset-live"]');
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

  const hideBuildMenu = bindPopoverFallbacks(buildPopover, buildTrigger);
  buildCloseBtn.addEventListener('click', () => hideBuildMenu({ restoreFocus: true }));

  if (isOffline) {
    modeBadge.textContent = 'OFFLINE';
    modeBadge.className = 'mode-badge mode-offline';
    modeBadge.title = 'Read-only Offline Snapshot bundle';
    for (const el of [
      btnNewChar, btnCopyPob, btnInstallBuild, btnExportFilter, btnResetLive, guardrailSelect,
      levelInput, ascInput, ignInput, metaSaveBtn,
    ]) {
      el.disabled = true;
      el.title = 'Disabled in Offline Snapshot mode';
    }
  }

  function populateNewCharAscendancy() {
    newAscSelect.innerHTML = buildAscendancyOptionsHtml(newClassSelect.value);
  }
  newClassSelect.addEventListener('change', populateNewCharAscendancy);
  populateNewCharAscendancy();

  attachNativeModalBehavior(modal);
  attachNativeModalBehavior(exportModal);

  function openNewCharacterModal() {
    if (isOffline) return;
    hideBuildMenu();
    newCharErr.classList.add('hidden');
    openNativeModalDialog(modal);
  }
  btnNewChar.addEventListener('click', openNewCharacterModal);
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
    if (charSelect.value) onSwitchCharacter?.(charSelect.value);
  });

  metaForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (isOffline) return;
    const in_game_name = ignInput.value.trim();
    const rawLevel = Number(levelInput.value || 1);
    const current_level = Number.isFinite(rawLevel) ? Math.max(1, Math.min(100, Math.round(rawLevel))) : 1;
    const ascendancy = ascInput.value.trim();
    try {
      await onUpdateCharacterMeta?.({ in_game_name, current_level, ascendancy });
      hideBuildMenu();
    } catch {}
  });

  btnResetLive.addEventListener('click', () => {
    if (isOffline) return;
    hideBuildMenu();
    onResetLiveClick?.();
  });

  layoutBtns.forEach((btn) => {
    btn.addEventListener('click', () => onChangeLayoutMode?.(btn.dataset.layoutBtn));
  });
  guardrailSelect.addEventListener('change', () => {
    if (!isOffline && onChangeGuardrail) {
      hideBuildMenu();
      onChangeGuardrail(guardrailSelect.value);
    }
  });

  function showExportReport(html) {
    exportBody.innerHTML = html;
    openNativeModalDialog(exportModal);
  }

  function showExportError(message) {
    showExportReport(`<div class="alert alert-bad" role="alert">${escapeHtml(message)}</div>`);
  }

  async function handleExport(install) {
    if (isOffline || !onExportBuild) return;
    hideBuildMenu();
    try {
      const res = await onExportBuild({ install, create_dir: install });
      if (!res) return;
      if (!install && res.share_code && navigator.clipboard?.writeText) {
        try { await navigator.clipboard.writeText(res.share_code); } catch {}
      }
      showExportReport(renderBuildExportHtml(res));
    } catch (err) {
      showExportError(err.message || 'Export failed');
    }
  }

  async function handleExportFilter(install) {
    if (isOffline || !onExportFilter) return;
    hideBuildMenu();
    try {
      const res = await onExportFilter({ install, create_dir: install });
      if (!res) return;
      showExportReport(renderFilterExportHtml(res));
      exportBody.querySelector('[data-action="copy-filter-text"]')?.addEventListener('click', async () => {
        if (res.filter_text && navigator.clipboard?.writeText) {
          try { await navigator.clipboard.writeText(res.filter_text); } catch {}
        }
      });
      exportBody.querySelector('[data-action="install-filter-file"]')?.addEventListener('click', () => handleExportFilter(true));
      bindFilterStrictness(exportBody, () => handleExportFilter(false));
    } catch (err) {
      showExportError(err.message || 'Loot filter export failed');
    }
  }

  btnCopyPob.addEventListener('click', () => handleExport(false));
  btnInstallBuild.addEventListener('click', () => handleExport(true));
  btnExportFilter.addEventListener('click', () => handleExportFilter(false));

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
      milestone,
      guardrailProfile,
      layoutMode = 'split',
      stagedMilestones = [],
      availableMilestones = null,
      milestoneLoading = false,
    }) {
      if (health) {
        const pob = health.pob2_rev ? String(health.pob2_rev).slice(0, 7) : '—';
        const tree = health.skilltree_rev ? String(health.skilltree_rev).slice(0, 7) : '—';
        const ver = health.server_version || '1.0';
        healthRev.textContent = `PoB2 ${pob} · Tree ${tree}`;
        const modeLabel = isOffline ? 'Offline Snapshot' : 'Live Workbench';
        headerStatus.title = `${modeLabel} · PoB2 ${health.pob2_rev || '—'} · Tree ${health.skilltree_rev || '—'} · v${ver}`;
      }
      const chars = charactersResp?.characters || [];
      const activeChar = chars.find((c) => c.slug === activeSlug) || null;
      const optsHtml = chars
        .map((c) => `<option value="${escapeHtml(c.slug)}">${escapeHtml(formatCharacterOptionLabel(c))}</option>`)
        .join('') || '<option value="">(No characters yet)</option>';
      if (lastCharOptionsHtml !== optsHtml) { charSelect.innerHTML = optsHtml; lastCharOptionsHtml = optsHtml; }
      charSelect.disabled = chars.length === 0 || (isOffline && chars.length <= 1);
      if (chars.length && activeSlug) charSelect.value = activeSlug;
      ignInput.value = activeChar?.in_game_name || '';
      levelInput.value = String(activeChar?.current_level || 1);
      const clsName = activeChar?.class || '';
      if (clsName !== lastMetaClass) {
        lastMetaClass = clsName;
        ascInput.innerHTML = buildAscendancyOptionsHtml(clsName);
      }
      ascInput.value = activeChar?.ascendancy || '';
      const portraitKey = activeChar?.class ? `${activeChar.class}|${activeChar.ascendancy || ''}` : '';
      if (portraitKey !== lastPortraitKey) {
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
      if (milestone) {
        actSplitBar.update({
          milestone,
          liveMilestone: activeChar?.current_milestone || null,
          stagedMilestones,
          availableMilestones,
          loading: milestoneLoading,
        });
        if (!isOffline) {
          const msLabel = MILESTONE_LABELS[milestone] || milestone;
          btnCopyPob.textContent = `Copy PoB2 Code (${msLabel})`;
          btnCopyPob.title = `Generate and copy PoB2 Share Code for ${msLabel}`;
        }
      }
      if (guardrailProfile) guardrailSelect.value = guardrailProfile;
      syncLayoutButtons(layoutMode);
    },
    setLayoutMode: syncLayoutButtons,
    setCurrentZone(zone) {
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
    openNewCharacterModal,
    getCompanionTriggerMount() {
      return container.querySelector('[data-companion-trigger-slot]');
    },
  };
}
