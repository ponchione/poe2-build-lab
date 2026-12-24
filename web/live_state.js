import { escapeHtml, resolveRovingIndex } from './core.js';
import { MILESTONE_LABELS } from './milestones.js';
import { readFilterStrictness } from './panels/header_export.js';

export function supportsCssHas() {
  return Boolean(
    typeof globalThis.CSS !== 'undefined' && typeof globalThis.CSS.supports === 'function'
      ? globalThis.CSS.supports('selector(:has(*))')
      : true
  );
}

export function applySwitchRoleFallback(inputs) {
  if (typeof HTMLInputElement !== 'undefined' && !('switch' in HTMLInputElement.prototype)) {
    inputs.forEach((input) => input.setAttribute('role', 'switch'));
  }
}

export function bindRovingFocus(root, getItems, { onSelect = null } = {}) {
  if (!root || (typeof HTMLElement !== 'undefined' && 'focusGroup' in HTMLElement.prototype)) {
    return;
  }
  root.addEventListener('keydown', (e) => {
    const items = getItems();
    const idx = items.indexOf(document.activeElement);
    if (idx < 0) return;
    const rtl = typeof getComputedStyle === 'function' && getComputedStyle(root).direction === 'rtl';
    const next = resolveRovingIndex(idx, items.length, e.key, { rtl, wrap: true });
    if (next < 0) return;
    e.preventDefault();
    if (onSelect) onSelect(items[next], next);
    else items[next]?.focus?.();
  });
}

export function bindPopoverFallbacks(popoverEl, triggerEl, { canOpen = () => true } = {}) {
  const supportsNative = typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');
  const hide = ({ restoreFocus = false } = {}) => {
    if (!popoverEl) return;
    if (supportsNative && typeof popoverEl.hidePopover === 'function') { try { popoverEl.hidePopover(); } catch {} }
    else popoverEl.classList.remove('is-open');
    if (restoreFocus) triggerEl?.focus();
  };
  if (popoverEl && !supportsNative && triggerEl) {
    triggerEl.addEventListener('click', () => { if (canOpen()) popoverEl.classList.toggle('is-open'); });
    document.addEventListener('pointerdown', (e) => {
      if (popoverEl.classList.contains('is-open') && !popoverEl.contains(e.target) && !triggerEl.contains(e.target)) hide();
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && popoverEl.classList.contains('is-open')) hide({ restoreFocus: true });
    });
  }
  return hide;
}

export function formatBaselineProvenance({ baselineSource = null, baselineLevel = null } = {}) {
  const src = String(baselineSource || '').trim().toLowerCase();
  const lvl = baselineLevel != null && Number.isFinite(Number(baselineLevel)) && Number(baselineLevel) > 0
    ? Number(baselineLevel)
    : null;
  if (src === 'live') {
    return {
      label: lvl ? `vs Live Lv ${lvl}` : 'vs Live',
      tone: 'good',
      title: lvl ? `Evaluated against live.toml (Level ${lvl})` : 'Evaluated against live.toml',
    };
  }
  if (src === 'planned') {
    return {
      label: lvl ? `vs Planned Lv ${lvl}` : 'vs Planned',
      tone: 'info',
      title: lvl ? `Evaluated against Planned spec (Level ${lvl})` : 'Evaluated against Planned spec',
    };
  }
  return null;
}

export function renderBaselineBadgeHtml(opts) {
  const info = formatBaselineProvenance(opts);
  if (!info) return '';
  return `<span class="badge badge-${info.tone}" title="${escapeHtml(info.title)}">${escapeHtml(info.label)}</span>`;
}

function formatUptimeToast(slot, uptime) {
  const label = slot || 'Slot';
  if (uptime == null) return `${label} off on the live sheet`;
  return `${label} counted at ${Math.round(Number(uptime) * 100)}% uptime`;
}

export function formatLiveUpdatedToast(payload) {
  if (!payload || typeof payload !== 'object') return 'Live character state updated';
  const kind = String(payload.kind || '').toLowerCase();
  if (kind === 'equip') {
    const item = payload.item_name || 'Item';
    const slot = payload.slot || 'slot';
    const replaced = payload.replaced_item ? `, replaced ${payload.replaced_item}` : '';
    return `Equipped ${item} → ${slot}${replaced}`;
  }
  if (kind === 'unequip') {
    return `Unequipped ${payload.replaced_item || payload.slot || 'slot'}`;
  }
  if (kind === 'uptime') {
    return formatUptimeToast(payload.slot, payload.uptime);
  }
  if (kind === 'init') {
    const modeLabel = payload.mode === 'from_planned' ? 'seeded from Planned' : 'fresh empty sheet';
    return `Live tracking active (${modeLabel}, Lv ${payload.level || '?'})`;
  }
  if (kind === 'milestone') {
    const ms = payload.milestone || '';
    return `Live act → ${MILESTONE_LABELS[ms] || ms || '?'} (Client.txt zone)`;
  }
  if (kind === 'passive') {
    const names = Array.isArray(payload.names) ? payload.names.filter(Boolean) : [];
    if (names.length) return `Allocated ${names.join(', ')} on live tree (Client.txt)`;
    if (payload.unconfirmed > 0) return 'Attribute passive needs confirmation';
    return 'Allocated live passives (Client.txt)';
  }
  if (kind === 'attributes') {
    return `Confirmed ${payload.count ?? 0} attribute pick(s)`;
  }
  if (kind === 'tree_out_of_sync') return 'Live tree out of sync: see the banner';
  if (kind === 'tree_resync') return 'Resynced live tree from PoB2 code';
  if (kind === 'quest') {
    const label = payload.label || payload.quest_id || 'Quest reward';
    return payload.stat ? `Recorded ${label} (${payload.stat}) from Client.txt` : `Recorded ${label} from Client.txt`;
  }
  if (kind === 'tree') return 'Saved live passive tree (live.toml)';
  if (kind === 'skills') return 'Updated live skill gems (live.toml)';
  if (kind === 'snapshot') return 'Saved PoB2 snapshot to live.toml';
  return 'Live character state updated';
}

export function createLiveActionsController({
  appState,
  api,
  hotReload,
  dataCache,
  getCompanion,
  syncAllPanels,
  loadOverviewOnly,
  loadActiveCharacter,
  showToast,
}) {
  const commitLiveOverview = async (overview) => {
    const slug = appState.activeSlug;
    if (!slug) return;
    dataCache.invalidateOverviewCache(slug);
    appState.charactersResp = await api.listCharacters();
    if (overview) {
      appState.overview = overview;
      const ms = overview.milestone || appState.milestone;
      dataCache.setOverviewCache(slug, ms, appState.guardrailProfile, overview);
      syncAllPanels({ preserveCamera: true });
    } else {
      await loadOverviewOnly({ preserveCamera: true, force: true });
    }
  };

  let ownEditKind = '';

  const saveLiveEdit = async (kind, request) => {
    if (!appState.activeSlug || api.isOffline) return null;
    hotReload.markLocalMutation();
    ownEditKind = kind;
    try {
      const res = await request(appState.activeSlug, appState.milestone);
      await commitLiveOverview(res?.overview ?? res);
      return res;
    } catch (err) {
      if (!ownEditKind) await loadOverviewOnly({ preserveCamera: true, force: true });
      throw err;
    } finally {
      ownEditKind = '';
    }
  };

  const startScanGear = async () => {
    if (!appState.activeSlug || api.isOffline) return;
    await getCompanion()?.setClipboardMode?.('equip', { enableWatch: true });
    showToast('Ctrl+C now saves gear you wear. Press Done when finished, or drops will not be judged', 'good');
  };

  return {
    startScanGear,
    takeOwnEdit(kind) {
      if (!kind || kind !== ownEditKind) return false;
      ownEditKind = '';
      return true;
    },
    async initLive({ mode = 'fresh', scanGear = false } = {}) {
      await saveLiveEdit('init', (slug, milestone) => api.initLiveSpec(slug, { mode, milestone }));
      if (scanGear) await startScanGear();
    },
    equipLive: (payload) =>
      saveLiveEdit(payload.unequip ? 'unequip' : 'equip', (slug, milestone) => api.equipLiveItem(slug, { milestone, ...payload })),
    setLiveUptime: ({ slot, uptime }) =>
      saveLiveEdit('uptime', (slug, milestone) => api.setLiveUptime(slug, { milestone, slot, uptime })),
    async toggleLiveNode(step, allocated) {
      const poolMap = { ws1: 'ws1', ws2: 'ws2', ws3: 'ws3', asc: 'set0', set0: 'set0' };
      try {
        await saveLiveEdit('tree', (slug, milestone) => api.saveLiveTree(slug, {
          milestone,
          toggle_node: {
            node_id: Number(step.node_id),
            allocated: Boolean(allocated),
            pool: poolMap[step.pool] || 'set0',
            attribute: step.attribute_choice || undefined,
          },
        }));
      } catch (err) {
        showToast(err?.message || 'Illegal passive tree change for live.toml', 'bad');
      }
    },
    updateLiveSkills: (action) =>
      saveLiveEdit('skills', (slug, milestone) => api.updateLiveSkills(slug, { milestone, ...action })),
    toggleLiveSkillStep: (stepId, completed) =>
      saveLiveEdit('skills', (slug, milestone) => api.updateLiveSkills(slug, {
        milestone, action: 'apply_roadmap_step', step_id: stepId, completed: Boolean(completed),
      })),
    confirmLiveAttributes: (choices) =>
      saveLiveEdit('attributes', (slug, milestone) => api.confirmLiveAttributes(slug, { choices, milestone })),
    resyncLiveTree: (code = null) =>
      saveLiveEdit('tree_resync', (slug, milestone) => api.resyncLiveTree(slug, code ? { code, milestone } : { milestone })),
    async inspectClipboard(body) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      return api.inspectClipboard(appState.activeSlug, { milestone: appState.milestone, ...body });
    },
    async updateCharacterMeta({ in_game_name, current_level, ascendancy }) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      await api.patchCharacter(appState.activeSlug, { in_game_name, current_level, ascendancy });
      dataCache.invalidateOverviewCache(appState.activeSlug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast(`Updated character profile (Lv ${current_level})`, 'good');
    },
    async exportBuild({ install, create_dir }) {
      if (!appState.activeSlug) return null;
      const ms = appState.milestone;
      const res = await api.exportBuild(appState.activeSlug, { install, create_dir, milestone: install ? undefined : ms });
      showToast(install ? 'Installed .build files' : `Generated PoB2 share code (${MILESTONE_LABELS[ms] || ms})`, 'good');
      return res;
    },
    async exportFilter({ install, create_dir } = {}) {
      if (!appState.activeSlug) return null;
      const res = await api.exportFilter(appState.activeSlug, {
        install: Boolean(install), create_dir: Boolean(create_dir), strictness: readFilterStrictness(),
      });
      showToast(res?.installed_path ? `Installed ${res.filename} to PoE 2` : `Generated ${res?.filename || 'loot filter'} (${res?.rule_blocks_count || 0} rules)`, 'good');
      return res;
    },
    async updateQuestReward(body) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      const res = await api.updateCharacterQuest(appState.activeSlug, body);
      dataCache.invalidateOverviewCache(appState.activeSlug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast('Updated permanent quest reward & recalculated PoB2 stats', 'good');
      return res;
    },
    async switchCharacter(slug) {
      if (!slug || slug === appState.activeSlug) return;
      hotReload.markLocalMutation();
      if (!api.isOffline) await api.setActiveCharacter(slug);
      appState.activeSlug = slug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Switched to ${slug}`, 'good');
    },
    async createCharacter(payload) {
      hotReload.markLocalMutation();
      const created = await api.createCharacter({ ...payload, activate: true });
      const nextSlug = created?.slug || payload.slug;
      dataCache.invalidateOverviewCache(nextSlug);
      appState.charactersResp = await api.listCharacters();
      appState.activeSlug = nextSlug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Created profile ${nextSlug}`, 'good');
    },
    async changeGuardrail(profile) {
      if (!profile || profile === appState.guardrailProfile) return;
      hotReload.markLocalMutation();
      appState.guardrailProfile = profile;
      if (appState.activeSlug && !api.isOffline) {
        await api.patchCharacter(appState.activeSlug, { guardrail_profile: profile });
        dataCache.invalidateOverviewCache(appState.activeSlug);
      }
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast(`Guardrail profile: ${profile}`, 'info');
    },
  };
}

export function ensureLiveDialogsHost(appRoot) {
  const existing = document.getElementById('live-dialogs-mount');
  if (existing) return existing;
  const el = document.createElement('div');
  el.id = 'live-dialogs-mount';
  appRoot?.appendChild(el);
  return el;
}
