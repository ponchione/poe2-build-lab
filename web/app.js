import { createApiClient, detectBootstrapMode } from './api.js';
import {
  applyWorkbenchLayoutDom,
  bindWorkbenchShortcuts,
  bindWorkbenchTabList,
  createToastDisplay,
  createWorkbenchDataCache,
  readSavedLayoutMode,
  renderEmptyWorkbenchState,
  renderLoadingOverlay,
  scheduleIdleTask,
  writeSavedLayoutMode,
} from './app_chrome.js';
import { createClientLogger, installGlobalClientLogger, setActiveClientLogger } from './client_log.js';
import { resolveRovingIndex } from './core.js';
import {
  ensureGameAssetsLoaded,
  loadGameAssets,
  onGameAssetsReady,
  registerPortraitSpriteProvider,
  resetGameAssetsCache,
} from './game_assets.js';
import { createHotReloadController } from './hot_reload.js';
import {
  createLiveActionsController,
  ensureLiveDialogsHost,
  upsertDeathInOverview,
} from './live_state.js';
import { wireCompanionWorkbench } from './panels/companion_bar.js';
import { mountCopilotPanel } from './panels/copilot.js';
import { mountExplorerPanel } from './panels/explorer.js';
import { mountHeaderPanel, normalizeLayoutMode } from './panels/header.js';
import { mountAttributePicksBanner } from './panels/live_attribute_picks.js';
import { mountLiveDialogs } from './panels/live_dialogs.js';
import { mountSpiritGapBanner } from './panels/live_spirit_gap.js';
import { mountTreeResyncBanner } from './panels/live_tree_resync.js';
import { mountSkillsGearPanel } from './panels/skills_gear.js';
import { mountStatsPanel } from './panels/stats.js';
import { createTreeProgressionController } from './panels/tree_progression.js';
import { mountSkillTreeCanvas } from './tree-canvas.js';

export function isEditableTarget(target) {
  if (!target) return false;
  const tag = String(target.tagName || '').toUpperCase();
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target.isContentEditable) return true;
  const ce = typeof target.getAttribute === 'function' ? target.getAttribute('contenteditable') : null;
  return ce === '' || ce === 'true' || ce === 'plaintext-only';
}

export async function bootstrapApp() {
  const appRoot = document.getElementById('app');
  if (appRoot?.dataset.booting === '1' || appRoot?.dataset.booted === '1') return;
  if (appRoot) appRoot.dataset.booting = '1';

  const { mode, bootstrap } = detectBootstrapMode(window);
  if (mode === 'offline') loadGameAssets({ mode, bootstrap });
  const clientLogger = setActiveClientLogger(createClientLogger({ mode }));
  installGlobalClientLogger(clientLogger);
  const api = createApiClient({ mode, bootstrap });

  const headerMount = document.getElementById('header-mount'), treeMount = document.getElementById('tree-mount');
  const emptyMount = document.getElementById('empty-state-mount'), toastMount = document.getElementById('toast-mount');
  const workspaceGrid = document.querySelector('.workspace-grid'), inspectorBody = document.querySelector('.inspector-body');
  const toggleDockBtn = document.querySelector('[data-toggle-dock]'), tablistEl = document.querySelector('.inspector-tabs');
  const tabBtns = Array.from(document.querySelectorAll('[data-workbench-tab]'));
  const tabPanels = Array.from(document.querySelectorAll('[data-tab-panel]'));
  const showToast = createToastDisplay(toastMount);

  const appState = {
    booting: true, health: null, charactersResp: { active_slug: null, characters: [] },
    activeSlug: null, milestone: null, guardrailProfile: 'balanced',
    geometry: null, overview: null, activeTab: 'stats', layoutMode: readSavedLayoutMode(mode, normalizeLayoutMode),
  };

  const dataCache = createWorkbenchDataCache(api);
  const {
    fetchGeometryOnce,
    fetchOverviewOnce,
    invalidateOverviewCache,
    patchOverviewCacheForSlug,
    invalidateAllCaches,
  } = dataCache;
  const dirtyTabs = new Set();
  let activeLoadSeq = 0;

  function flushTabIfDirty(tabName) {
    if (!dirtyTabs.has(tabName)) return;
    dirtyTabs.delete(tabName);
    if (tabName === 'stats') statsPanel?.render(appState.overview);
    else if (tabName === 'progression') treeProgression?.renderPanel();
    else if (tabName === 'skills') skillsPanel?.update(appState.overview);
    else if (tabName === 'copilot') copilotPanel?.update(appState.overview);
    else if (tabName === 'explorer') explorerPanel?.render();
  }

  function setWorkbenchTab(tabName, { moveFocus = false } = {}) {
    appState.activeTab = tabName;
    if (mode !== 'offline' && (tabName === 'skills' || tabName === 'copilot' || tabName === 'explorer')) {
      ensureGameAssetsLoaded({ mode, bootstrap });
    }
    let activeBtn = null;
    tabBtns.forEach((btn) => {
      const active = btn.dataset.workbenchTab === tabName;
      btn.setAttribute('aria-selected', String(active));
      btn.toggleAttribute('focusgroupstart', active);
      btn.tabIndex = active ? 0 : -1;
      if (active) activeBtn = btn;
    });
    tabPanels.forEach((panel) => { panel.hidden = panel.dataset.tabPanel === tabName ? false : 'until-found'; });
    flushTabIfDirty(tabName);
    if (activeBtn) { activeBtn.scrollIntoView?.({ block: 'nearest', inline: 'nearest', container: 'nearest' }); if (moveFocus) activeBtn.focus(); }
    if (inspectorBody) inspectorBody.scrollTop = 0;
  }

  function setLayoutMode(nextMode, { persist = true } = {}) {
    const clean = normalizeLayoutMode(nextMode);
    appState.layoutMode = clean;
    applyWorkbenchLayoutDom({ workspaceGrid, toggleDockBtn, layoutMode: clean });
    headerPanel?.setLayoutMode?.(clean);
    if (persist) writeSavedLayoutMode(mode, clean);
  }
  const toggleInspectorDock = () => setLayoutMode(appState.layoutMode === 'tree' ? 'split' : 'tree');
  const toggleTreePane = () => setLayoutMode(appState.layoutMode === 'play' ? 'split' : 'play');

  function upsertOverviewDeath(entry, targetId = null) {
    if (!entry) return false;
    patchOverviewCacheForSlug(appState.activeSlug, (ov) => upsertDeathInOverview(ov, entry, targetId));
    if (!upsertDeathInOverview(appState.overview, entry, targetId)) return false;
    if (appState.activeTab === 'copilot') copilotPanel.update(appState.overview);
    else dirtyTabs.add('copilot');
    return true;
  }

  renderLoadingOverlay(emptyMount);
  bindWorkbenchTabList({
    tablistEl, tabBtns, inspectorBody,
    getActiveTab: () => appState.activeTab,
    onSelectTab: setWorkbenchTab,
    resolveRovingIndexFn: resolveRovingIndex,
  });
  toggleDockBtn?.addEventListener('click', () => toggleInspectorDock());

  let headerPanel = null, statsPanel = null, skillsPanel = null, copilotPanel = null, explorerPanel = null;
  let treeCanvas = null, treeProgression = null, companion = null, liveDialogs = null;

  const hotReload = createHotReloadController({
    mode,
    onToast: showToast,
    getViewState: () => ({
      activeTab: appState.activeTab, activeSlug: appState.activeSlug, milestone: appState.milestone,
      camera: treeCanvas?.getCamera?.() || null, selectedNodeId: treeCanvas?.getSelectedNodeId?.() ?? null,
    }),
    onDataReload: async (payload) => {
      invalidateOverviewCache(payload?.slug || undefined);
      try {
        appState.charactersResp = await api.listCharacters();
        if (!payload?.slug || payload.slug === appState.activeSlug) await loadOverviewOnly({ preserveCamera: true, force: true });
        else pushHeaderState(false);
        showToast('Build data updated (hot reload)', 'info');
      } catch {}
    },
    onAssetsReload: async () => {
      invalidateAllCaches();
      resetGameAssetsCache();
      treeCanvas?.reloadAssets?.();
      try {
        appState.health = await api.getHealth();
        await loadGameAssets({ mode, bootstrap, force: true });
        await loadActiveCharacter({ preserveCamera: true });
        showToast('Game assets & data hot-reloaded', 'good');
      } catch {}
    },
  });

  const liveActions = createLiveActionsController({
    appState, api, hotReload, dataCache,
    getCompanion: () => companion,
    syncAllPanels: (opts) => syncAllPanels(opts),
    loadOverviewOnly: (opts) => loadOverviewOnly(opts),
    loadActiveCharacter: (opts) => loadActiveCharacter(opts),
    showToast,
  });

  const openStartLiveDialog = () => {
    const chars = appState.charactersResp?.characters || [];
    const activeChar = chars.find((c) => c.slug === appState.activeSlug) || appState.overview?.character;
    liveDialogs?.openLiveInitDialog({
      charName: activeChar?.display_name || activeChar?.slug || 'Character',
      level: activeChar?.current_level || 1,
      milestone: activeChar?.current_milestone || appState.milestone,
    });
  };

  const switchMilestone = async (milestone) => {
    if (!milestone || milestone === appState.milestone) return;
    appState.milestone = milestone;
    pushHeaderState(true);
    treeProgression?.clearScrub();
    explorerPanel.setMilestone?.(milestone);
    await loadOverviewOnly({ preserveCamera: true });
  };

  headerPanel = mountHeaderPanel(headerMount, {
    mode,
    bootstrap,
    onSwitchCharacter: (slug) => liveActions.switchCharacter(slug),
    onCreateCharacter: (payload) => liveActions.createCharacter(payload),
    onResetLiveClick: openStartLiveDialog,
    onChangeMilestone: switchMilestone,
    onChangeGuardrail: (profile) => liveActions.changeGuardrail(profile),
    onChangeLayoutMode: (nextMode) => setLayoutMode(nextMode),
    onUpdateCharacterMeta: (meta) => liveActions.updateCharacterMeta(meta),
    onExportBuild: (opts) => liveActions.exportBuild(opts),
    onExportFilter: (opts) => liveActions.exportFilter(opts),
  });

  statsPanel = mountStatsPanel(document.getElementById('panel-stats'));
  skillsPanel = mountSkillsGearPanel(document.getElementById('panel-skills'), {
    isOffline: api.isOffline,
    onRankSupports: (body) => (appState.activeSlug ? api.rankSupports(appState.activeSlug, { milestone: appState.milestone, ...body }) : null),
    onRunSensitivity: (body) => (appState.activeSlug ? api.runSensitivity(appState.activeSlug, { milestone: appState.milestone, ...(body || {}) }) : null),
    onEvalItem: async (body) => {
      const resp = await liveActions.inspectClipboardWithCache(body, {
        onCopilotDirty: () => { if (appState.activeTab === 'copilot') copilotPanel.update(appState.overview); else dirtyTabs.add('copilot'); },
        onInsight: (insight) => copilotPanel.addClipboardInsight?.(insight),
      });
      return resp?.result_kind === 'item' ? resp.item_eval : resp;
    },
    onEquipLive: (payload) => liveActions.equipLive(payload),
    onOpenSlotDialog: (ctx) => liveDialogs?.openSlotActionDialog({ ...ctx, overview: appState.overview }),
    onStartScanGear: () => liveActions.startScanGear(),
    onToggleLiveSkillStep: (stepId, completed) => liveActions.toggleLiveSkillStep(stepId, completed),
    onUpdateLiveSkills: (action) => liveActions.updateLiveSkills(action),
  });

  copilotPanel = mountCopilotPanel(document.getElementById('panel-copilot'), {
    isOffline: api.isOffline,
    onDismissPendingDeath: () => companion?.clearPendingDeath(),
    onEquipLootRecord: (rec) => liveActions.equipLive({ raw_text: rec.raw_text, slot: rec.slot || undefined, unequip: false }),
    getDeathScreenshotUrl: (deathId) => api.getDeathScreenshotUrl(appState.activeSlug, deathId),
    onUpdateQuest: (body) => liveActions.updateQuestReward(body),
    onUpdateDeath: (deathId, body) => liveActions.updateDeath(deathId, body, upsertOverviewDeath),
    onLogDeath: (body) => liveActions.logDeath(body, upsertOverviewDeath),
    onInspectClipboard: (body) => liveActions.inspectClipboardWithCache(body, {
      onCopilotDirty: () => { if (appState.activeTab === 'copilot') copilotPanel.update(appState.overview); else dirtyTabs.add('copilot'); },
    }),
  });

  liveDialogs = mountLiveDialogs(ensureLiveDialogsHost(appRoot), {
    onInitLive: (opts) => liveActions.initLive(opts),
    onEquipLive: (payload) => liveActions.equipLive(payload),
    onSetUptime: (body) => liveActions.setLiveUptime(body),
    onTestSlot: ({ slot, rawText }) => {
      setWorkbenchTab('skills');
      skillsPanel.prefillItemTester({ slot, rawText });
    },
  });

  treeCanvas = mountSkillTreeCanvas(treeMount, {
    isOffline: api.isOffline,
    treeAssets: bootstrap?.tree_assets || null,
    onToggleStepsDrawer: () => treeProgression?.toggleDrawer(),
    onNodeSelect: (id) => treeProgression?.selectNode(id),
    onPreviewEvaluate: async (body, opts) => (appState.activeSlug ? api.evalPreview(appState.activeSlug, body, opts) : null),
    onTreeSave: (body) => liveActions.saveTreeEdits(body),
  });
  registerPortraitSpriteProvider((atlasName, frameKey) => treeCanvas.getSprite(atlasName, frameKey));
  treeProgression = createTreeProgressionController({
    drawerMount: treeCanvas.getStepsDrawerMount(), panelMount: document.getElementById('panel-progression'), isOffline: api.isOffline,
    onFocusNode: (id) => treeCanvas.focusNode(id), onOverlayChange: (ov) => treeCanvas.setProgressionOverlay(ov),
    onDrawerToggle: (open) => treeCanvas.setStepsDrawerOpen(open),
    onToggleLiveNode: (step, allocated) => liveActions.toggleLiveNode(step, allocated),
  });

  explorerPanel = mountExplorerPanel(document.getElementById('panel-explorer'), { isOffline: api.isOffline, onSearch: (o) => api.searchIndex(o), onSynergy: (o) => api.querySynergy(o), onFocusNode: (id) => treeCanvas.focusNode(id) });

  onGameAssetsReady(() => {
    dirtyTabs.add('skills'); dirtyTabs.add('copilot'); dirtyTabs.add('explorer');
    flushTabIfDirty(appState.activeTab);
  });

  companion = wireCompanionWorkbench({
    mode, headerPanel, copilotPanel, appState, api, hotReload,
    invalidateOverviewCache, patchOverviewCacheForSlug, invalidateAllCaches,
    loadOverviewOnly, loadActiveCharacter, syncAllPanels, setWorkbenchTab, showToast,
    onEquipLootRecord: (rec) => liveActions.equipLive({ raw_text: rec.raw_text, slot: rec.slot || undefined, unequip: false }),
    onSwitchMilestone: switchMilestone,
  });
  const spiritGapBanner = mountSpiritGapBanner({
    host: document.querySelector('[data-spirit-gap-banner]'),
    isOffline: api.isOffline,
    onClaimQuest: (quest_id) => liveActions.updateQuestReward({ quest_id, claimed: true }),
    onDisableGroup: (group_index) => liveActions.updateLiveSkills({ action: 'toggle_group', group_index, enabled: false }),
    onToast: showToast,
  });
  const attrPicksBanner = mountAttributePicksBanner({
    host: document.querySelector('[data-attr-picks-banner]'), dialogHost: document.getElementById('companion-overlay-mount'),
    isOffline: api.isOffline,
    onConfirm: (choices) => liveActions.confirmLiveAttributes(choices),
    onFocusNode: (id) => treeCanvas.focusNode(id),
    onToast: showToast,
  });
  const treeResyncBanner = mountTreeResyncBanner({
    host: document.querySelector('[data-tree-resync-banner]'),
    isOffline: api.isOffline,
    onResync: () => liveActions.resyncLiveTree(),
    onFocusNode: (id) => treeCanvas.focusNode(id),
    onToast: showToast,
  });

  setLayoutMode(appState.layoutMode, { persist: false });
  bindWorkbenchShortcuts({
    checkEditableTarget: isEditableTarget,
    onFitAllocated: () => treeCanvas.fitAllocated(),
    onToggleStepsDrawer: () => treeProgression?.toggleDrawer(),
    onToggleInspectorDock: toggleInspectorDock,
    onToggleTreePane: toggleTreePane,
    onEscape: () => { treeCanvas.clearPreview(); treeProgression?.clearScrub(); },
  });

  function pushHeaderState(milestoneLoading = false) {
    headerPanel.update({
      health: appState.health, charactersResp: appState.charactersResp, activeSlug: appState.activeSlug,
      milestone: appState.milestone, guardrailProfile: appState.guardrailProfile, layoutMode: appState.layoutMode,
      stagedMilestones: appState.overview?.staged_milestones || [],
      availableMilestones: api.getAvailableOfflineMilestones(appState.activeSlug), milestoneLoading,
    });
  }

  function syncAllPanels({ preserveCamera = false, updateSkillsPanel = true } = {}) {
    const chars = appState.charactersResp?.characters || [];
    const activeChar = chars.find((c) => c.slug === appState.activeSlug) || appState.overview?.character || null;
    if (activeChar) {
      appState.milestone = appState.overview?.milestone || appState.milestone || activeChar.current_milestone || 'endgame';
      appState.guardrailProfile = activeChar.guardrail_profile || appState.guardrailProfile;
    }
    pushHeaderState(false);
    explorerPanel.setMilestone?.(appState.milestone);

    renderEmptyWorkbenchState(
      emptyMount,
      !appState.booting && chars.length === 0 && !appState.overview,
      appState.booting,
      () => headerPanel.openNewCharacterModal()
    );

    treeProgression.update(appState.overview, appState.geometry, { renderPanel: appState.activeTab === 'progression', emit: false });
    treeCanvas.setData({ geometry: appState.geometry, overview: appState.overview, preserveCamera, progOverlay: treeProgression.getCanvasOverlay() });
    spiritGapBanner.render(appState.overview?.live_spirit_gap || null);
    attrPicksBanner.render(appState.overview?.unconfirmed_attributes || []);
    treeResyncBanner.render(appState.overview?.live_tree_out_of_sync || null);
    dirtyTabs.add('stats');
    if (appState.activeTab !== 'progression') dirtyTabs.add('progression');
    if (updateSkillsPanel) dirtyTabs.add('skills');
    dirtyTabs.add('copilot');
    flushTabIfDirty(appState.activeTab);
  }

  async function loadOverviewOnly({ preserveCamera = true, updateSkillsPanel = true, force = false } = {}) {
    if (!appState.activeSlug) return;
    const seq = ++activeLoadSeq;
    try {
      const overview = await fetchOverviewOnce(appState.activeSlug, appState.milestone, appState.guardrailProfile, { force });
      if (seq !== activeLoadSeq) return;
      appState.overview = overview;
      const cls = overview?.spec?.character?.class || overview?.character?.class || appState.geometry?.class;
      const asc = overview?.spec?.character?.ascendancy ?? overview?.character?.ascendancy ?? '';
      if (cls && (!appState.geometry || appState.geometry.class !== cls || (appState.geometry.ascendancy || '') !== asc)) {
        const geometry = await fetchGeometryOnce(cls, asc);
        if (seq !== activeLoadSeq) return;
        appState.geometry = geometry;
      }
      syncAllPanels({ preserveCamera, updateSkillsPanel });
    } catch (err) {
      clientLogger.report({ level: 'error', kind: 'overview_error', message: err?.message || 'Failed to load build overview', stack: err?.stack, code: err?.code, status: err?.status });
      if (seq === activeLoadSeq) { pushHeaderState(false); showToast(err.message || 'Failed to load build overview', 'bad'); }
    }
  }

  async function loadActiveCharacter({ preserveCamera = false } = {}) {
    const seq = ++activeLoadSeq;
    const chars = appState.charactersResp?.characters || [];
    if (chars.length === 0) {
      appState.booting = false; appState.overview = null; appState.geometry = null;
      syncAllPanels({ preserveCamera }); return;
    }

    const activeChar = chars.find((c) => c.slug === appState.activeSlug) || chars[0];
    appState.activeSlug = activeChar.slug;
    if (!preserveCamera) {
      appState.milestone = activeChar.current_milestone || null;
    }
    appState.guardrailProfile = activeChar.guardrail_profile || 'balanced';
    let overviewSettled = false;
    const [overview, geometry] = await Promise.all([
      fetchOverviewOnce(appState.activeSlug, appState.milestone, appState.guardrailProfile).then((ov) => ((overviewSettled = true), ov)),
      fetchGeometryOnce(activeChar.class, activeChar.ascendancy || '').then((geom) => {
        if (seq === activeLoadSeq && !overviewSettled && geom) { appState.geometry = geom; treeCanvas.setData({ geometry: geom, overview: null, preserveCamera: false }); }
        return geom;
      }),
    ]);
    if (seq !== activeLoadSeq) return;
    appState.booting = false;
    appState.overview = overview;
    const specCls = overview?.spec?.character?.class || activeChar.class;
    const specAsc = overview?.spec?.character?.ascendancy ?? activeChar.ascendancy ?? '';
    appState.geometry = specCls !== activeChar.class || specAsc !== (activeChar.ascendancy || '') ? await fetchGeometryOnce(specCls, specAsc) : geometry;
    if (seq !== activeLoadSeq) return;
    syncAllPanels({ preserveCamera });
  }

  try {
    const restoredView = hotReload.consumeSavedState();
    const healthPromise = api.getHealth().then((h) => {
      appState.health = h;
      hotReload.noteBootId(h?.boot_id, h?.asset_rev);
      pushHeaderState(false);
      return h;
    });
    const charactersResp = await api.listCharacters();
    appState.charactersResp = charactersResp || { active_slug: null, characters: [] };
    if (restoredView?.activeSlug && appState.charactersResp.characters?.some((c) => c.slug === restoredView.activeSlug)) {
      appState.activeSlug = restoredView.activeSlug;
      if (restoredView.milestone) appState.milestone = restoredView.milestone;
    } else {
      appState.activeSlug = appState.charactersResp.active_slug || appState.charactersResp.characters?.[0]?.slug || null;
    }
    await loadActiveCharacter({ preserveCamera: Boolean(restoredView?.milestone) });
    if (restoredView) {
      if (restoredView.activeTab) setWorkbenchTab(restoredView.activeTab);
      if (restoredView.camera) treeCanvas.setCamera(restoredView.camera);
      if (restoredView.selectedNodeId != null) treeCanvas.setSelectedNodeId(restoredView.selectedNodeId);
    }
    await healthPromise;
  } catch (err) {
    appState.booting = false;
    clientLogger.report({ level: 'error', kind: 'bootstrap_error', message: err?.message || String(err), stack: err?.stack, code: err?.code, status: err?.status });
    showToast(`Bootstrap error: ${err.message || String(err)}`, 'bad');
    syncAllPanels();
  } finally {
    appState.booting = false;
    if (appRoot) { delete appRoot.dataset.booting; appRoot.dataset.booted = '1'; }
    if (mode !== 'offline') scheduleIdleTask(() => ensureGameAssetsLoaded({ mode, bootstrap }));
  }
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', () => bootstrapApp(), { once: true });
  else bootstrapApp();
}
