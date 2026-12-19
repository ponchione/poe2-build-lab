import { createApiClient, detectBootstrapMode } from './api.js';
import { createClientLogger, installGlobalClientLogger, setActiveClientLogger } from './client_log.js';
import { escapeHtml, resolveRovingIndex } from './core.js';
import { loadGameAssets } from './game_assets.js';
import { MILESTONE_LABELS, readSavedActSplit, writeSavedActSplit } from './milestones.js';
import { wireCompanionWorkbench } from './panels/companion_bar.js';
import { mountCopilotPanel } from './panels/copilot.js';
import { mountExplorerPanel } from './panels/explorer.js';
import { mountHeaderPanel, normalizeLayoutMode } from './panels/header.js';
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
  loadGameAssets({ mode, bootstrap });
  const clientLogger = setActiveClientLogger(createClientLogger({ mode }));
  installGlobalClientLogger(clientLogger);
  const api = createApiClient({ mode, bootstrap });

  const headerMount = document.getElementById('header-mount'), treeMount = document.getElementById('tree-mount');
  const emptyMount = document.getElementById('empty-state-mount'), toastMount = document.getElementById('toast-mount');
  const workspaceGrid = document.querySelector('.workspace-grid'), inspectorBody = document.querySelector('.inspector-body');
  const toggleDockBtn = document.querySelector('[data-toggle-dock]'), tablistEl = document.querySelector('.inspector-tabs');
  const tabBtns = Array.from(document.querySelectorAll('[data-workbench-tab]'));
  const tabPanels = Array.from(document.querySelectorAll('[data-tab-panel]'));

  let savedLayoutMode = 'split';
  if (mode !== 'offline') {
    try { savedLayoutMode = normalizeLayoutMode(window.localStorage?.getItem('poe2lab.layoutMode')); } catch {}
  }

  const appState = {
    booting: true, health: null, charactersResp: { active_slug: null, characters: [] },
    activeSlug: null, specSource: 'planned', milestone: 'endgame', guardrailProfile: 'balanced',
    geometry: null, overview: null, activeTab: 'stats', layoutMode: savedLayoutMode,
  };

  const geometryCache = new Map(), overviewCache = new Map();
  const inflightGeometry = new Map(), inflightOverview = new Map(), dirtyTabs = new Set();
  let activeLoadSeq = 0;

  function flushTabIfDirty(tabName) {
    if (!dirtyTabs.has(tabName)) return;
    dirtyTabs.delete(tabName);
    if (tabName === 'stats') statsPanel.render(appState.overview);
    else if (tabName === 'progression') treeProgression.renderPanel();
    else if (tabName === 'skills') skillsPanel.update(appState.overview);
    else if (tabName === 'copilot') copilotPanel.update(appState.overview);
  }

  function invalidateOverviewCache(slug) {
    for (const k of overviewCache.keys()) if (!slug || k.startsWith(`${slug}|`)) overviewCache.delete(k);
  }
  function invalidateAllCaches() { overviewCache.clear(); geometryCache.clear(); }

  function showLoadingOverlay(message = 'Loading passive skill tree and PoB2 evaluation...') {
    if (!emptyMount) return;
    emptyMount.classList.remove('hidden');
    emptyMount.innerHTML = `<div class="loading-card" role="status" aria-live="polite"><div class="loading-spinner" aria-hidden="true"></div><div class="loading-title">Loading Workbench</div><div class="loading-sub">${escapeHtml(message)}</div></div>`;
  }

  function showToast(message, tone = 'info', action = null) {
    if (!toastMount) return;
    const item = Object.assign(document.createElement('div'), { className: `toast toast-${tone}` });
    const textEl = Object.assign(document.createElement('span'), { textContent: message });
    const closeBtn = Object.assign(document.createElement('button'), { type: 'button', className: 'toast-close', textContent: '✕' });
    closeBtn.setAttribute('aria-label', 'Dismiss notification');
    let timer = null;
    const dismiss = () => { clearTimeout(timer); item.remove(); };
    if (action?.label && typeof action.onClick === 'function') {
      const actBtn = Object.assign(document.createElement('button'), { type: 'button', className: 'btn btn-xs toast-action', textContent: action.label });
      actBtn.addEventListener('click', () => { dismiss(); action.onClick(); });
      item.append(textEl, actBtn, closeBtn);
    } else item.append(textEl, closeBtn);
    toastMount.appendChild(item);
    if (typeof document.ariaNotify === 'function') document.ariaNotify(action?.label ? `${message}. Actions available` : message);
    const arm = () => { clearTimeout(timer); timer = setTimeout(dismiss, action?.label ? 6000 : 3600); };
    closeBtn.addEventListener('click', dismiss);
    item.addEventListener('mouseenter', () => clearTimeout(timer));
    item.addEventListener('mouseleave', () => { if (!item.contains(document.activeElement)) arm(); });
    item.addEventListener('focusin', () => clearTimeout(timer));
    item.addEventListener('focusout', (e) => { if (!item.contains(e.relatedTarget)) arm(); });
    arm();
  }

  function setWorkbenchTab(tabName, { moveFocus = false } = {}) {
    appState.activeTab = tabName;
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
    if (workspaceGrid) {
      workspaceGrid.dataset.layoutMode = clean;
      workspaceGrid.classList.toggle('dock-collapsed', clean === 'tree');
      workspaceGrid.classList.toggle('tree-collapsed', clean === 'play');
    }
    if (toggleDockBtn) {
      const dockHidden = clean === 'tree';
      const label = dockHidden ? 'Expand inspector dock' : 'Collapse inspector dock';
      toggleDockBtn.setAttribute('aria-expanded', String(!dockHidden));
      toggleDockBtn.setAttribute('aria-label', label);
      toggleDockBtn.title = `${label} (])`;
      toggleDockBtn.innerHTML = `<span aria-hidden="true">${dockHidden ? '⟨' : '⟩'}</span>`;
    }
    headerPanel?.setLayoutMode?.(clean);
    if (persist && mode !== 'offline') { try { window.localStorage?.setItem('poe2lab.layoutMode', clean); } catch {} }
  }
  const toggleInspectorDock = () => setLayoutMode(appState.layoutMode === 'tree' ? 'split' : 'tree');
  const toggleTreePane = () => setLayoutMode(appState.layoutMode === 'play' ? 'split' : 'play');

  function upsertOverviewDeath(entry, targetId = null) {
    if (!entry || !appState.overview) return false;
    const key = targetId || entry.id || entry.timestamp_utc;
    const raw = appState.overview.deaths;
    const list = Array.isArray(raw) ? raw : Array.isArray(raw?.entries) ? raw.entries : [];
    const exists = key && list.some((d) => (d.id || d.timestamp_utc) === key);
    const next = exists ? list.map((d) => ((d.id || d.timestamp_utc) === key ? entry : d)) : [entry, ...list];
    if (Array.isArray(raw?.entries)) appState.overview.deaths.entries = next;
    else appState.overview.deaths = next;
    copilotPanel.update(appState.overview);
    return true;
  }

  showLoadingOverlay();
  tabBtns.forEach((btn) => btn.addEventListener('click', () => setWorkbenchTab(btn.dataset.workbenchTab)));
  if (tablistEl) {
    if ('focusGroup' in HTMLElement.prototype) {
      tablistEl.addEventListener('focusin', (e) => {
        const tabName = e.target?.dataset?.workbenchTab;
        if (tabName && tabName !== appState.activeTab) setWorkbenchTab(tabName);
      });
    } else {
      tablistEl.addEventListener('keydown', (e) => {
        const idx = tabBtns.indexOf(document.activeElement);
        if (idx < 0) return;
        const rtl = getComputedStyle(tablistEl).direction === 'rtl';
        const next = resolveRovingIndex(idx, tabBtns.length, e.key, { rtl, wrap: true });
        if (next < 0) return;
        e.preventDefault();
        setWorkbenchTab(tabBtns[next].dataset.workbenchTab, { moveFocus: true });
      });
    }
  }
  inspectorBody?.addEventListener('beforematch', (e) => {
    const panel = e.target?.closest?.('[data-tab-panel]');
    if (panel?.dataset?.tabPanel) setWorkbenchTab(panel.dataset.tabPanel);
  });
  toggleDockBtn?.addEventListener('click', () => toggleInspectorDock());

  function fetchGeometryOnce(cls, asc = '') {
    const key = `${cls || ''}:${asc || ''}`;
    if (geometryCache.has(key)) return Promise.resolve(geometryCache.get(key));
    if (inflightGeometry.has(key)) return inflightGeometry.get(key);
    const promise = api.getTreeGeometry(cls, asc || '').then((g) => (g && geometryCache.set(key, g), g)).finally(() => inflightGeometry.delete(key));
    inflightGeometry.set(key, promise);
    return promise;
  }

  function fetchOverviewOnce(slug, spec, milestone, guardrailProfile, { force = false } = {}) {
    const key = `${slug}|${spec}|${milestone}|${guardrailProfile}`;
    if (!force && overviewCache.has(key)) return Promise.resolve(overviewCache.get(key));
    if (!force && inflightOverview.has(key)) return inflightOverview.get(key);
    const promise = api.getOverview(slug, { spec, milestone }).then((ov) => (ov && overviewCache.set(key, ov), ov))
      .finally(() => { if (inflightOverview.get(key) === promise) inflightOverview.delete(key); });
    inflightOverview.set(key, promise);
    return promise;
  }

  const headerPanel = mountHeaderPanel(headerMount, {
    mode,
    bootstrap,
    onSwitchCharacter: async (slug) => {
      if (!slug || slug === appState.activeSlug) return;
      if (!api.isOffline) await api.setActiveCharacter(slug);
      appState.activeSlug = slug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Switched to ${slug}`, 'good');
    },
    onCreateCharacter: async (payload) => {
      const created = await api.createCharacter({ ...payload, activate: true });
      const nextSlug = created?.slug || payload.slug;
      invalidateOverviewCache(nextSlug);
      appState.charactersResp = await api.listCharacters();
      appState.activeSlug = nextSlug; appState.specSource = 'planned';
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Created profile ${nextSlug}`, 'good');
    },
    onChangeSpecSource: async (spec) => { if (spec && spec !== appState.specSource) { appState.specSource = spec; await loadOverviewOnly({ preserveCamera: true }); } },
    onChangeMilestone: async (milestone) => {
      if (!milestone || milestone === appState.milestone) return;
      appState.milestone = milestone;
      if (!api.isOffline) writeSavedActSplit(appState.activeSlug, milestone);
      pushHeaderState(true);
      treeProgression?.clearScrub(); treeCanvas.previewMilestone?.(milestone); explorerPanel.setMilestone?.(milestone);
      await loadOverviewOnly({ preserveCamera: true });
    },
    onChangeGuardrail: async (profile) => {
      if (!profile || profile === appState.guardrailProfile) return;
      appState.guardrailProfile = profile;
      if (appState.activeSlug && !api.isOffline) { await api.patchCharacter(appState.activeSlug, { guardrail_profile: profile }); invalidateOverviewCache(appState.activeSlug); }
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast(`Guardrail profile: ${profile}`, 'info');
    },
    onChangeLayoutMode: (nextMode) => setLayoutMode(nextMode),
    onUpdateInGameName: async (in_game_name) => {
      if (!appState.activeSlug || api.isOffline) return;
      const updated = await api.patchCharacter(appState.activeSlug, { in_game_name });
      appState.charactersResp = await api.listCharacters();
      if (appState.overview?.character && updated) appState.overview.character = updated;
      syncAllPanels({ preserveCamera: true, updateSkillsPanel: false });
      showToast(in_game_name ? `Bound IGN: ${in_game_name}` : 'Cleared character IGN', 'good');
    },
    onExportBuild: async ({ install, create_dir }) => {
      if (!appState.activeSlug) return null;
      const ms = appState.milestone;
      const res = await api.exportBuild(appState.activeSlug, { install, create_dir, milestone: install ? undefined : ms });
      showToast(install ? 'Installed .build files' : `Generated PoB2 share code (${MILESTONE_LABELS[ms] || ms})`, 'good');
      return res;
    },
  });

  const statsPanel = mountStatsPanel(document.getElementById('panel-stats'));

  const skillsPanel = mountSkillsGearPanel(document.getElementById('panel-skills'), {
    isOffline: api.isOffline,
    onRankSupports: async (body) => (appState.activeSlug ? api.rankSupports(appState.activeSlug, { milestone: appState.milestone, ...body }) : null),
    onRunSensitivity: async (body) => (appState.activeSlug ? api.runSensitivity(appState.activeSlug, { milestone: appState.milestone, ...(body || {}) }) : null),
    onEvalItem: async (body) => {
      if (!appState.activeSlug) return null;
      const res = await api.evalItem(appState.activeSlug, { milestone: appState.milestone, spec_source: appState.specSource, ...body });
      if (res?.record && appState.overview) {
        appState.overview.loot_evals = [res.record, ...(appState.overview.loot_evals || [])];
        copilotPanel.update(appState.overview);
        return res;
      }
      invalidateOverviewCache(appState.activeSlug);
      await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false, force: true });
      return res;
    },
  });

  let companion = null;
  const copilotPanel = mountCopilotPanel(document.getElementById('panel-copilot'), {
    isOffline: api.isOffline,
    onDismissPendingDeath: () => companion?.clearPendingDeath(),
    onUpdateDeath: async (deathId, body) => {
      if (!appState.activeSlug || !deathId) return null;
      const res = await api.updateDeath(appState.activeSlug, deathId, body);
      if (!upsertOverviewDeath(res?.entry, deathId)) { invalidateOverviewCache(appState.activeSlug); await loadOverviewOnly({ preserveCamera: true, force: true }); }
      showToast('Updated death tag & Pass 4 floor check', 'good'); return res;
    },
    onLogDeath: async (body) => {
      if (!appState.activeSlug) return null;
      const res = await api.logDeath(appState.activeSlug, { milestone: appState.milestone, spec_source: appState.specSource, ...body });
      if (!upsertOverviewDeath(res?.entry)) { invalidateOverviewCache(appState.activeSlug); await loadOverviewOnly({ preserveCamera: true, force: true }); }
      showToast(`Logged ${MILESTONE_LABELS[appState.milestone] || appState.milestone} death recap & checked floors`, 'warn'); return res;
    },
  });

  let treeProgression = null;
  const treeCanvas = mountSkillTreeCanvas(treeMount, {
    isOffline: api.isOffline,
    treeAssets: bootstrap?.tree_assets || null,
    onToggleStepsDrawer: () => treeProgression?.toggleDrawer(),
    onNodeSelect: (id) => treeProgression?.selectNode(id),
    onPreviewEvaluate: async (body, opts) => (appState.activeSlug ? api.evalPreview(appState.activeSlug, { spec_source: appState.specSource, ...body }, opts) : null),
    onTreeSave: async (body) => {
      if (!appState.activeSlug) return;
      invalidateOverviewCache(appState.activeSlug);
      appState.overview = await api.saveTree(appState.activeSlug, { milestone: appState.milestone, ...body });
      const savedMs = appState.overview?.milestone || appState.milestone;
      if (appState.overview) overviewCache.set(`${appState.activeSlug}|${appState.specSource}|${savedMs}|${appState.guardrailProfile}`, appState.overview);
      syncAllPanels({ preserveCamera: true });
      const isOverride = appState.overview?.milestone_source && typeof appState.overview.milestone_source === 'object' && 'override_file' in appState.overview.milestone_source;
      showToast(isOverride ? `Saved ${MILESTONE_LABELS[savedMs] || savedMs} split tree (spec.${savedMs}.toml)` : 'Saved updated passive tree to spec.toml', 'good');
    },
  });
  treeProgression = createTreeProgressionController({
    drawerMount: treeCanvas.getStepsDrawerMount(), panelMount: document.getElementById('panel-progression'), isOffline: api.isOffline,
    onFocusNode: (id) => treeCanvas.focusNode(id), onOverlayChange: (ov) => treeCanvas.setProgressionOverlay(ov),
    onDrawerToggle: (open) => treeCanvas.setStepsDrawerOpen(open),
  });

  const explorerPanel = mountExplorerPanel(document.getElementById('panel-explorer'), { isOffline: api.isOffline, onSearch: (o) => api.searchIndex(o), onSynergy: (o) => api.querySynergy(o), onFocusNode: (id) => treeCanvas.focusNode(id) });

  companion = wireCompanionWorkbench({
    mode, headerPanel, copilotPanel, appState, api,
    invalidateOverviewCache, invalidateAllCaches, loadOverviewOnly, loadActiveCharacter, syncAllPanels, setWorkbenchTab, showToast,
  });

  setLayoutMode(appState.layoutMode, { persist: false });

  window.addEventListener('keydown', (e) => {
    if (isEditableTarget(e.target) || e.ctrlKey || e.metaKey || e.altKey) return;
    if (document.querySelector('dialog:modal, dialog[open], .companion-popover.is-open, .build-menu-popover.is-open')) return;
    try { if (document.getElementById('companion-popover')?.matches(':popover-open') || document.getElementById('build-menu-popover')?.matches(':popover-open')) return; } catch {}
    if (e.key === '/') {
      const searchEl = document.querySelector('[data-tree-search]');
      if (searchEl) { e.preventDefault(); searchEl.focus(); searchEl.select?.(); }
    } else if (e.key === 'f' || e.key === 'F') { e.preventDefault(); treeCanvas.fitAllocated();
    } else if (e.key === 'p' || e.key === 'P') { e.preventDefault(); treeProgression?.toggleDrawer();
    } else if (e.key === ']') { e.preventDefault(); toggleInspectorDock();
    } else if (e.key === '[') { e.preventDefault(); toggleTreePane();
    } else if (e.key === 'Escape') {
      const searchEl = document.querySelector('[data-tree-search]');
      if (searchEl?.value) { searchEl.value = ''; searchEl.dispatchEvent(new Event('input', { bubbles: true })); }
      treeCanvas.clearPreview();
      treeProgression?.clearScrub();
    }
  });

  function pushHeaderState(milestoneLoading = false) {
    headerPanel.update({
      health: appState.health, charactersResp: appState.charactersResp, activeSlug: appState.activeSlug,
      specSource: appState.specSource, milestone: appState.milestone, guardrailProfile: appState.guardrailProfile,
      hasLiveSnapshot: Boolean(appState.overview?.live_tree_diff), layoutMode: appState.layoutMode,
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

    if (emptyMount) {
      const isEmpty = !appState.booting && chars.length === 0 && !appState.overview;
      emptyMount.classList.toggle('hidden', !isEmpty);
      if (isEmpty) {
        emptyMount.innerHTML = `<div class="empty-card"><h2>Welcome to poe2-build-lab</h2><p>No character profiles exist yet. Create your first Path of Exile 2 v1.0 character to unlock the live skill-tree workbench, 6-pass audit, and co-pilot.</p><button type="button" class="btn btn-primary" data-empty-create>+ Create Character</button></div>`;
        emptyMount.querySelector('[data-empty-create]')?.addEventListener('click', () => headerPanel.openNewCharacterModal());
      } else if (!appState.booting) emptyMount.innerHTML = '';
    }

    treeCanvas.setData({ geometry: appState.geometry, overview: appState.overview, preserveCamera });
    treeProgression.update(appState.overview, appState.geometry, { renderPanel: appState.activeTab === 'progression' });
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
      const overview = await fetchOverviewOnce(appState.activeSlug, appState.specSource, appState.milestone, appState.guardrailProfile, { force });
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
    appState.milestone = (!api.isOffline && readSavedActSplit(activeChar.slug)) || activeChar.current_milestone || 'endgame';
    appState.guardrailProfile = activeChar.guardrail_profile || 'balanced';
    if (activeChar.has_live_spec === false && appState.specSource === 'live') appState.specSource = 'planned';
    let overviewSettled = false;
    const [overview, geometry] = await Promise.all([
      fetchOverviewOnce(appState.activeSlug, appState.specSource, appState.milestone, appState.guardrailProfile).then((ov) => ((overviewSettled = true), ov)),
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
    const [health, charactersResp] = await Promise.all([api.getHealth(), api.listCharacters()]);
    appState.health = health;
    appState.charactersResp = charactersResp || { active_slug: null, characters: [] };
    appState.activeSlug = appState.charactersResp.active_slug || health?.active_character || appState.charactersResp.characters?.[0]?.slug || null;
    await loadActiveCharacter({ preserveCamera: false });
  } catch (err) {
    appState.booting = false;
    clientLogger.report({ level: 'error', kind: 'bootstrap_error', message: err?.message || String(err), stack: err?.stack, code: err?.code, status: err?.status });
    showToast(`Bootstrap error: ${err.message || String(err)}`, 'bad');
    syncAllPanels();
  } finally {
    appState.booting = false;
    if (appRoot) { delete appRoot.dataset.booting; appRoot.dataset.booted = '1'; }
  }
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', () => bootstrapApp(), { once: true });
  else bootstrapApp();
}
