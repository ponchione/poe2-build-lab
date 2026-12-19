import {
  buildProgressionStepByNodeMap,
  isTreeStepChecked,
  loadSavedTreeChecks,
  renderTreeProgressionHtml,
  resolveTreeProgression,
  saveTreeChecks,
} from './tree_progression_view.js';

const DRAWER_PREF_KEY = 'poe2lab.treeStepsDrawerOpen';
const BADGES_PREF_KEY = 'poe2lab.treeStepBadges';

function readBoolPref(key, fallback) {
  try {
    const raw = globalThis.window?.localStorage?.getItem(key);
    if (raw === '1') return true;
    if (raw === '0') return false;
  } catch {}
  return fallback;
}

function writeBoolPref(key, value) {
  try {
    globalThis.window?.localStorage?.setItem(key, value ? '1' : '0');
  } catch {}
}

export function createTreeProgressionController({
  drawerMount = null,
  panelMount = null,
  isOffline = false,
  onFocusNode = null,
  onOverlayChange = null,
  onDrawerToggle = null,
  onToggleLiveNode = null,
} = {}) {
  const supportsHas = Boolean(
    typeof globalThis.CSS !== 'undefined' && typeof globalThis.CSS.supports === 'function'
      ? globalThis.CSS.supports('selector(:has(*))')
      : true
  );

  const state = {
    overview: null,
    geometry: null,
    progression: null,
    stepByNodeId: new Map(),
    slug: null,
    drawerOpen: !isOffline && readBoolPref(DRAWER_PREF_KEY, false),
    grouped: true,
    showBadges: readBoolPref(BADGES_PREF_KEY, true),
    showAllActs: true,
    hideDone: false,
    scrubStepIndex: null,
    selectedNodeId: null,
    overrides: {},
    openClusters: new Set(),
  };

  function getCanvasOverlay() {
    const steps = state.progression?.steps || [];
    const hasLive = Boolean(state.progression?.has_live_spec);
    let targetStep = null;
    if (state.scrubStepIndex != null && state.scrubStepIndex > 0) {
      targetStep = steps[state.scrubStepIndex - 1] || null;
    } else {
      targetStep = steps.find((s) => !isTreeStepChecked(s, state.overrides, hasLive)) || null;
    }
    return {
      stepByNodeId: state.stepByNodeId,
      steps,
      scrubStepIndex: state.scrubStepIndex,
      showBadges: state.showBadges,
      targetNodeId: targetStep ? Number(targetStep.node_id) : null,
    };
  }

  function emitOverlay() {
    onOverlayChange?.(getCanvasOverlay());
  }

  function syncSliderCssVars(root) {
    const slider = root?.querySelector?.('[data-tp-scrubber]');
    if (!slider) return;
    slider.style.setProperty('--attr-min', slider.min || '0');
    slider.style.setProperty('--attr-max', slider.max || '100');
    slider.style.setProperty('--control-value', slider.value || '0');
  }

  function renderHost(host, variant, instanceId) {
    if (!host) return;
    if (variant === 'drawer' && !state.drawerOpen) {
      host.classList.add('hidden');
      host.innerHTML = '';
      return;
    }
    if (variant === 'drawer') host.classList.remove('hidden');
    if (!state.overview) {
      host.innerHTML = `<div class="panel-muted">Load a character to view passive tree progression.</div>`;
      return;
    }
    const scrollEl = host.querySelector('.tp-scroll');
    const prevScrollTop = scrollEl ? scrollEl.scrollTop : 0;
    host.innerHTML = renderTreeProgressionHtml(state.progression, {
      instanceId,
      variant,
      grouped: state.grouped,
      showBadges: state.showBadges,
      showAllActs: state.showAllActs,
      hideDone: state.hideDone,
      activeMilestone: state.overview?.milestone || null,
      scrubStepIndex: state.scrubStepIndex,
      selectedNodeId: state.selectedNodeId,
      overrides: state.overrides,
      openClusters: state.openClusters,
      supportsHas,
    });
    syncSliderCssVars(host);
    const nextScrollEl = host.querySelector('.tp-scroll');
    if (nextScrollEl && prevScrollTop > 0) nextScrollEl.scrollTop = prevScrollTop;
  }

  let scrubRafId = null;
  let pendingScrubHost = null;

  function renderAll({ renderPanel = true } = {}) {
    renderHost(drawerMount, 'drawer', 1);
    if (renderPanel && !panelMount?.hidden) renderHost(panelMount, 'panel', 2);
  }

  function patchSelectedRowClass(host, nid) {
    if (!host?.querySelectorAll) return false;
    const prev = host.querySelectorAll('.tp-step-row.is-selected');
    prev.forEach((el) => el.classList.remove('is-selected'));
    if (nid == null) return true;
    const targets = host.querySelectorAll(`[data-tp-focus-node="${nid}"]`);
    if (targets.length === 0) return false;
    targets.forEach((btn) => btn.closest?.('.tp-step-row')?.classList?.add('is-selected'));
    return true;
  }

  function stepBy(delta) {
    const total = state.progression?.steps?.length || 0;
    if (total === 0) return;
    const base = state.scrubStepIndex == null ? total : state.scrubStepIndex;
    const next = Math.max(0, Math.min(total, base + delta));
    state.scrubStepIndex = next;
    const step = next > 0 ? state.progression.steps[next - 1] : null;
    state.selectedNodeId = step ? Number(step.node_id) : null;
    if (step) {
      const key = `${step.milestone}:${step.pool}:${step.cluster_name || 'Passive Path'}`;
      state.openClusters.add(key);
      onFocusNode?.(step.node_id);
    }
    emitOverlay();
    renderAll();
  }

  function clearScrub() {
    if (state.scrubStepIndex == null) return;
    state.scrubStepIndex = null;
    emitOverlay();
    renderAll();
  }

  function toggleDrawer(next = !state.drawerOpen) {
    state.drawerOpen = Boolean(next);
    if (!isOffline) writeBoolPref(DRAWER_PREF_KEY, state.drawerOpen);
    onDrawerToggle?.(state.drawerOpen);
    renderHost(drawerMount, 'drawer', 1);
  }

  function bindHostEvents(host) {
    if (!host) return;

    host.addEventListener('change', async (e) => {
      const checkEl = e.target.closest?.('[data-tp-check]');
      if (checkEl) {
        const key = String(checkEl.dataset.tpCheck);
        const hasLive = Boolean(state.progression?.has_live_spec);
        if (hasLive && !isOffline && onToggleLiveNode) {
          const nid = Number(key);
          const rowIdx = Number(checkEl.closest?.('[data-tp-step-row]')?.dataset?.tpStepRow || 0);
          const step =
            (rowIdx > 0 ? state.progression?.steps?.[rowIdx - 1] : null) ||
            state.stepByNodeId.get(nid) ||
            { node_id: nid, pool: 'set0', action: 'allocate' };
          const checked = Boolean(checkEl.checked);
          const allocated = step.action === 'respec' ? !checked : checked;
          checkEl.disabled = true;
          try {
            await onToggleLiveNode(step, allocated);
          } catch {
            checkEl.checked = !checked;
          } finally {
            checkEl.disabled = false;
          }
          return;
        }
        state.overrides = { ...state.overrides, [key]: Boolean(checkEl.checked) };
        if (state.slug) saveTreeChecks(state.slug, state.overrides);
        emitOverlay();
        renderAll();
        return;
      }
      if (e.target.matches?.('[data-tp-grouped]')) {
        state.grouped = Boolean(e.target.checked);
        renderAll();
        return;
      }
      if (e.target.matches?.('[data-tp-badges]')) {
        state.showBadges = Boolean(e.target.checked);
        if (!isOffline) writeBoolPref(BADGES_PREF_KEY, state.showBadges);
        emitOverlay();
        renderAll();
        return;
      }
      if (e.target.matches?.('[data-tp-all-acts]')) {
        state.showAllActs = Boolean(e.target.checked);
        renderAll();
        return;
      }
      if (e.target.matches?.('[data-tp-hide-done]')) {
        state.hideDone = Boolean(e.target.checked);
        renderAll();
      }
    });

    host.addEventListener('input', (e) => {
      const slider = e.target.closest?.('[data-tp-scrubber]');
      if (!slider) return;
      const total = state.progression?.steps?.length || 0;
      const val = Math.max(0, Math.min(total, Number(slider.value || 0)));
      state.scrubStepIndex = val;
      const step = val > 0 ? state.progression.steps[val - 1] : null;
      state.selectedNodeId = step ? Number(step.node_id) : null;
      syncSliderCssVars(host);
      const readout = host.querySelector('[data-tp-scrubber-readout]');
      if (readout) {
        readout.textContent = step
          ? `Step ${val}/${total} · ${step.source_label}`
          : `Step 0/${total} · Start`;
      }
      slider.setAttribute(
        'aria-valuetext',
        step ? `Step ${val} of ${total}, ${step.source_label}, ${step.name}` : `Step 0 of ${total}, Class Start`
      );
      pendingScrubHost = host;
      const flushScrub = () => {
        scrubRafId = null;
        const src = pendingScrubHost;
        pendingScrubHost = null;
        emitOverlay();
        if (src === drawerMount) {
          if (!panelMount?.hidden) renderHost(panelMount, 'panel', 2);
        } else {
          renderHost(drawerMount, 'drawer', 1);
        }
      };
      if (typeof requestAnimationFrame === 'function') {
        if (scrubRafId === null) scrubRafId = requestAnimationFrame(flushScrub);
      } else {
        flushScrub();
      }
    });

    host.addEventListener('click', (e) => {
      if (e.target.closest?.('[data-tp-close-drawer]')) {
        toggleDrawer(false);
        return;
      }
      if (e.target.closest?.('[data-tp-clear-scrub]')) {
        clearScrub();
        return;
      }
      const stepDeltaBtn = e.target.closest?.('[data-tp-step]');
      if (stepDeltaBtn) {
        stepBy(Number(stepDeltaBtn.dataset.tpStep || 0));
        return;
      }
      const focusBtn = e.target.closest?.('[data-tp-focus-node]');
      if (focusBtn) {
        const nid = Number(focusBtn.dataset.tpFocusNode);
        const sIdx = Number(focusBtn.dataset.tpFocusStep);
        state.selectedNodeId = nid;
        if (state.scrubStepIndex != null && Number.isFinite(sIdx)) {
          state.scrubStepIndex = sIdx;
        }
        onFocusNode?.(nid);
        emitOverlay();
        renderAll();
      }
    });

    host.addEventListener(
      'toggle',
      (e) => {
        const det = e.target;
        if (!det?.matches?.('details[data-tp-cluster]')) return;
        const key = det.dataset.tpCluster;
        if (!key) return;
        if (det.open) state.openClusters.add(key);
        else state.openClusters.delete(key);
      },
      { capture: true }
    );
  }

  bindHostEvents(drawerMount);
  bindHostEvents(panelMount);

  return {
    update(overview, geometry, { renderPanel = true, emit = true } = {}) {
      const nextSlug = overview?.character?.slug || null;
      if (nextSlug !== state.slug) {
        state.slug = nextSlug;
        state.overrides = loadSavedTreeChecks(nextSlug);
        state.scrubStepIndex = null;
        state.selectedNodeId = null;
        state.openClusters = new Set();
      }
      state.overview = overview || null;
      state.geometry = geometry || null;
      state.progression = resolveTreeProgression(overview, geometry);
      state.stepByNodeId = buildProgressionStepByNodeMap(state.progression);
      if (state.scrubStepIndex != null) {
        const maxSteps = state.progression?.steps?.length || 0;
        if (state.scrubStepIndex > maxSteps) state.scrubStepIndex = null;
      }
      if (emit) emitOverlay();
      onDrawerToggle?.(state.drawerOpen);
      renderAll({ renderPanel });
    },
    renderPanel() {
      renderHost(panelMount, 'panel', 2);
    },
    toggleDrawer,
    isDrawerOpen: () => state.drawerOpen,
    selectNode(nodeId) {
      const nid = nodeId != null ? Number(nodeId) : null;
      if (nid === state.selectedNodeId) return;
      state.selectedNodeId = nid;
      const step = nid != null ? state.stepByNodeId.get(nid) : null;
      let openedNewCluster = false;
      if (step) {
        const key = `${step.milestone}:${step.pool}:${step.cluster_name || 'Passive Path'}`;
        if (!state.openClusters.has(key)) {
          state.openClusters.add(key);
          openedNewCluster = true;
        }
      }
      if (openedNewCluster) {
        renderAll();
      } else {
        if (state.drawerOpen && !patchSelectedRowClass(drawerMount, nid)) renderHost(drawerMount, 'drawer', 1);
        if (!panelMount?.hidden && !patchSelectedRowClass(panelMount, nid)) renderHost(panelMount, 'panel', 2);
      }
    },
    clearScrub,
    stepBy,
    getCanvasOverlay,
  };
}
