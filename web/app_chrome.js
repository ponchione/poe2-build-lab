import { escapeHtml } from './core.js';

export function renderLoadingOverlay(emptyMount, message = 'Loading passive skill tree and PoB2 evaluation...') {
  if (!emptyMount) return;
  emptyMount.classList.remove('hidden');
  emptyMount.innerHTML = `<div class="loading-card" role="status" aria-live="polite"><div class="loading-spinner" aria-hidden="true"></div><div class="loading-title">Loading Workbench</div><div class="loading-sub">${escapeHtml(message)}</div></div>`;
}

export function createToastDisplay(toastMount) {
  return function showToast(message, tone = 'info', action = null) {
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
  };
}

export function readSavedLayoutMode(mode, normalizeLayoutModeFn) {
  if (mode === 'offline') return 'split';
  try {
    return normalizeLayoutModeFn(window.localStorage?.getItem('poe2lab.layoutMode'));
  } catch {
    return 'split';
  }
}

export function writeSavedLayoutMode(mode, value) {
  if (mode === 'offline') return;
  try { window.localStorage?.setItem('poe2lab.layoutMode', value); } catch {}
}

export function upsertDeathInOverview(overview, entry, targetId = null) {
  if (!entry || !overview) return false;
  const key = targetId || entry.id || entry.timestamp_utc;
  const raw = overview.deaths;
  const list = Array.isArray(raw) ? raw : Array.isArray(raw?.entries) ? raw.entries : [];
  const exists = key && list.some((d) => (d.id || d.timestamp_utc) === key);
  const next = exists ? list.map((d) => ((d.id || d.timestamp_utc) === key ? entry : d)) : [entry, ...list];
  if (Array.isArray(raw?.entries)) overview.deaths.entries = next;
  else overview.deaths = next;
  return true;
}

export function scheduleIdleTask(fn) {
  if (typeof window !== 'undefined' && typeof window.requestIdleCallback === 'function') {
    window.requestIdleCallback(fn, { timeout: 1200 });
  } else {
    setTimeout(fn, 200);
  }
}

export function renderEmptyWorkbenchState(emptyMount, isEmpty, isBooting, onCreateClick) {
  if (!emptyMount) return;
  emptyMount.classList.toggle('hidden', !isEmpty);
  if (isEmpty) {
    emptyMount.innerHTML = `<div class="empty-card"><h2>Welcome to poe2-build-lab</h2><p>No character profiles exist yet. Create your first Path of Exile 2 v1.0 character to unlock the live skill-tree workbench, 6-pass audit, and co-pilot.</p><button type="button" class="btn btn-primary" data-empty-create>+ Create Character</button></div>`;
    emptyMount.querySelector('[data-empty-create]')?.addEventListener('click', () => onCreateClick?.());
  } else if (!isBooting) {
    emptyMount.innerHTML = '';
  }
}

export function applyWorkbenchLayoutDom({ workspaceGrid, toggleDockBtn, layoutMode }) {
  if (workspaceGrid) {
    workspaceGrid.dataset.layoutMode = layoutMode;
    workspaceGrid.classList.toggle('dock-collapsed', layoutMode === 'tree');
    workspaceGrid.classList.toggle('tree-collapsed', layoutMode === 'play');
  }
  if (toggleDockBtn) {
    const dockHidden = layoutMode === 'tree';
    const label = dockHidden ? 'Expand inspector dock' : 'Collapse inspector dock';
    toggleDockBtn.setAttribute('aria-expanded', String(!dockHidden));
    toggleDockBtn.setAttribute('aria-label', label);
    toggleDockBtn.title = `${label} (])`;
    toggleDockBtn.innerHTML = `<span aria-hidden="true">${dockHidden ? '⟨' : '⟩'}</span>`;
  }
}

export function bindWorkbenchTabList({ tablistEl, tabBtns, inspectorBody, getActiveTab, onSelectTab, resolveRovingIndexFn }) {
  tabBtns.forEach((btn) => btn.addEventListener('click', () => onSelectTab(btn.dataset.workbenchTab)));
  if (tablistEl) {
    if ('focusGroup' in HTMLElement.prototype) {
      tablistEl.addEventListener('focusin', (e) => {
        const tabName = e.target?.dataset?.workbenchTab;
        if (tabName && tabName !== getActiveTab()) onSelectTab(tabName);
      });
    } else {
      tablistEl.addEventListener('keydown', (e) => {
        const idx = tabBtns.indexOf(document.activeElement);
        if (idx < 0) return;
        const rtl = getComputedStyle(tablistEl).direction === 'rtl';
        const next = resolveRovingIndexFn(idx, tabBtns.length, e.key, { rtl, wrap: true });
        if (next < 0) return;
        e.preventDefault();
        onSelectTab(tabBtns[next].dataset.workbenchTab, { moveFocus: true });
      });
    }
  }
  inspectorBody?.addEventListener('beforematch', (e) => {
    const panel = e.target?.closest?.('[data-tab-panel]');
    if (panel?.dataset?.tabPanel) onSelectTab(panel.dataset.tabPanel);
  });
}

export function createWorkbenchDataCache(api) {
  const geometryCache = new Map();
  const overviewCache = new Map();
  const inflightGeometry = new Map();
  const inflightOverview = new Map();

  function fetchGeometryOnce(cls, asc = '') {
    const key = `${cls || ''}:${asc || ''}`;
    if (geometryCache.has(key)) return Promise.resolve(geometryCache.get(key));
    if (inflightGeometry.has(key)) return inflightGeometry.get(key);
    const promise = api.getTreeGeometry(cls, asc || '')
      .then((g) => (g && geometryCache.set(key, g), g))
      .finally(() => inflightGeometry.delete(key));
    inflightGeometry.set(key, promise);
    return promise;
  }

  function fetchOverviewOnce(slug, spec, milestone, guardrailProfile, { force = false } = {}) {
    const key = `${slug}|${spec}|${milestone}|${guardrailProfile}`;
    if (!force && overviewCache.has(key)) return Promise.resolve(overviewCache.get(key));
    if (!force && inflightOverview.has(key)) return inflightOverview.get(key);
    const promise = api.getOverview(slug, { spec, milestone })
      .then((ov) => (ov && overviewCache.set(key, ov), ov))
      .finally(() => { if (inflightOverview.get(key) === promise) inflightOverview.delete(key); });
    inflightOverview.set(key, promise);
    return promise;
  }

  function setOverviewCache(slug, spec, milestone, guardrailProfile, overview) {
    if (overview) overviewCache.set(`${slug}|${spec}|${milestone}|${guardrailProfile}`, overview);
  }

  function invalidateOverviewCache(slug) {
    for (const k of overviewCache.keys()) if (!slug || k.startsWith(`${slug}|`)) overviewCache.delete(k);
  }

  function patchOverviewCacheForSlug(slug, mutator) {
    if (!slug || typeof mutator !== 'function') return;
    for (const [k, ov] of overviewCache.entries()) {
      if (k.startsWith(`${slug}|`) && ov) mutator(ov);
    }
  }

  function invalidateAllCaches() {
    overviewCache.clear();
    geometryCache.clear();
  }

  return {
    fetchGeometryOnce,
    fetchOverviewOnce,
    setOverviewCache,
    invalidateOverviewCache,
    patchOverviewCacheForSlug,
    invalidateAllCaches,
  };
}

export function bindWorkbenchShortcuts({
  checkEditableTarget,
  onFitAllocated,
  onToggleStepsDrawer,
  onToggleInspectorDock,
  onToggleTreePane,
  onEscape,
} = {}) {
  if (typeof window === 'undefined' || typeof document === 'undefined') return;
  window.addEventListener('keydown', (e) => {
    if (checkEditableTarget?.(e.target) || e.ctrlKey || e.metaKey || e.altKey) return;
    if (document.querySelector('dialog:modal, dialog[open], .companion-popover.is-open, .build-menu-popover.is-open')) return;
    try {
      if (
        document.getElementById('companion-popover')?.matches(':popover-open') ||
        document.getElementById('build-menu-popover')?.matches(':popover-open')
      ) return;
    } catch {}
    if (e.key === '/') {
      const searchEl = document.querySelector('[data-tree-search]');
      if (searchEl) { e.preventDefault(); searchEl.focus(); searchEl.select?.(); }
    } else if (e.key === 'f' || e.key === 'F') {
      e.preventDefault();
      onFitAllocated?.();
    } else if (e.key === 'p' || e.key === 'P') {
      e.preventDefault();
      onToggleStepsDrawer?.();
    } else if (e.key === ']') {
      e.preventDefault();
      onToggleInspectorDock?.();
    } else if (e.key === '[') {
      e.preventDefault();
      onToggleTreePane?.();
    } else if (e.key === 'Escape') {
      const searchEl = document.querySelector('[data-tree-search]');
      if (searchEl?.value) {
        searchEl.value = '';
        searchEl.dispatchEvent(new Event('input', { bubbles: true }));
      }
      onEscape?.();
    }
  });
}
