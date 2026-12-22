import { readStorage, writeStorage } from '../core.js';
import { supportsCssHas } from '../live_state.js';
import {
  buildProgressionStepByNodeMap,
  formatProgressionClusterKey,
  formatScrubStepStatus,
  isTreeStepChecked,
  loadSavedTreeChecks,
  renderTreeProgressionHtml,
  resolveTreeProgression,
  saveTreeChecks,
} from './tree_progression_view.js';

const BADGES_PREF_KEY = 'poe2lab.treeStepBadges';

function readBoolPref(key, fallback) {
  const raw = readStorage(key);
  return raw === '1' ? true : raw === '0' ? false : fallback;
}

function writeBoolPref(key, value) {
  writeStorage(key, value ? '1' : '0');
}

export function createTreeProgressionController({
  panelMount,
  isOffline = false,
  onFocusNode = null,
  onOverlayChange = null,
  onToggleLiveNode = null,
} = {}) {
  const supportsHas = supportsCssHas();

  const state = {
    overview: null,
    geometry: null,
    progression: null,
    stepByNodeId: new Map(),
    slug: null,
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

  function syncSliderCssVars() {
    const slider = panelMount.querySelector('[data-tp-scrubber]');
    if (!slider) return;
    slider.style.setProperty('--attr-min', slider.min || '0');
    slider.style.setProperty('--attr-max', slider.max || '100');
    slider.style.setProperty('--control-value', slider.value || '0');
  }

  function renderPanel() {
    if (!state.overview) {
      panelMount.innerHTML = `<div class="panel-muted">Load a character to view passive tree progression.</div>`;
      return;
    }
    panelMount.innerHTML = renderTreeProgressionHtml(state.progression, {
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
    syncSliderCssVars();
  }

  let scrubRafId = null;

  function renderVisiblePanel() {
    if (!panelMount.hidden) renderPanel();
  }

  function patchSelectedRowClass(nid) {
    const prev = panelMount.querySelectorAll('.tp-step-row.is-selected');
    prev.forEach((el) => el.classList.remove('is-selected'));
    if (nid == null) return true;
    const targets = panelMount.querySelectorAll(`[data-tp-focus-node="${nid}"]`);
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
      state.openClusters.add(formatProgressionClusterKey(step));
      onFocusNode?.(step.node_id);
    }
    emitOverlay();
    renderVisiblePanel();
  }

  function clearScrub() {
    if (state.scrubStepIndex == null) return;
    state.scrubStepIndex = null;
    emitOverlay();
    renderVisiblePanel();
  }

  function bindPanelEvents() {
    panelMount.addEventListener('change', async (e) => {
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
        renderVisiblePanel();
        return;
      }
      if (e.target.matches?.('[data-tp-grouped]')) {
        state.grouped = Boolean(e.target.checked);
        renderVisiblePanel();
        return;
      }
      if (e.target.matches?.('[data-tp-badges]')) {
        state.showBadges = Boolean(e.target.checked);
        if (!isOffline) writeBoolPref(BADGES_PREF_KEY, state.showBadges);
        emitOverlay();
        renderVisiblePanel();
        return;
      }
      if (e.target.matches?.('[data-tp-all-acts]')) {
        state.showAllActs = Boolean(e.target.checked);
        renderVisiblePanel();
        return;
      }
      if (e.target.matches?.('[data-tp-hide-done]')) {
        state.hideDone = Boolean(e.target.checked);
        renderVisiblePanel();
      }
    });

    panelMount.addEventListener('input', (e) => {
      const slider = e.target.closest?.('[data-tp-scrubber]');
      if (!slider) return;
      const total = state.progression?.steps?.length || 0;
      const val = Math.max(0, Math.min(total, Number(slider.value || 0)));
      state.scrubStepIndex = val;
      const step = val > 0 ? state.progression.steps[val - 1] : null;
      state.selectedNodeId = step ? Number(step.node_id) : null;
      syncSliderCssVars();
      const { label, aria } = formatScrubStepStatus(step, val, total);
      const readout = panelMount.querySelector('[data-tp-scrubber-readout]');
      if (readout) readout.textContent = label;
      slider.setAttribute('aria-valuetext', aria);
      const flushScrub = () => {
        scrubRafId = null;
        emitOverlay();
      };
      if (typeof requestAnimationFrame === 'function') {
        if (scrubRafId === null) scrubRafId = requestAnimationFrame(flushScrub);
      } else {
        flushScrub();
      }
    });

    panelMount.addEventListener('click', (e) => {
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
        renderVisiblePanel();
      }
    });

    panelMount.addEventListener(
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

  bindPanelEvents();

  return {
    update(overview, geometry, { emit = true } = {}) {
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
      renderVisiblePanel();
    },
    renderPanel,
    selectNode(nodeId) {
      const nid = nodeId != null ? Number(nodeId) : null;
      if (nid === state.selectedNodeId) return;
      state.selectedNodeId = nid;
      const step = nid != null ? state.stepByNodeId.get(nid) : null;
      let openedNewCluster = false;
      if (step) {
        const key = formatProgressionClusterKey(step);
        if (!state.openClusters.has(key)) {
          state.openClusters.add(key);
          openedNewCluster = true;
        }
      }
      if (openedNewCluster || !patchSelectedRowClass(nid)) renderVisiblePanel();
    },
    clearScrub,
    stepBy,
    getCanvasOverlay,
  };
}
