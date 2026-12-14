/**
 * Interactive 60fps HiDPI HTML5 Canvas Passive Skill Tree Controller.
 * Implements curved orbital arcs, distinct §6.13 node glyphs, weapon-set & anoint coloring,
 * live-vs-planned diff overlays, leveling milestone scrubbing, live node search,
 * rich hover tooltips, and interactive What-If preview staging.
 */

import {
  buildEffectiveTreePayload, buildEvalPreviewRequest,
  computeTreeBounds, escapeHtml, fitBoundsCamera,
  resolveRovingIndex, screenToWorld, zoomCameraAtPoint,
} from './core.js';
import { MILESTONE_LABELS, MILESTONE_SHORT_LABELS } from './milestones.js';

import {
  buildDerivedAllocState, filterPreparedTreeNodes, prepareTreeGeometry, querySpatialHitNode,
} from './tree-spatial.js';
import { createTreeSpriteStore } from './tree-sprites.js';
import { createTreeSceneRenderer } from './tree-scene.js';
import { buildNodeTooltipHtml, buildPreviewHudHtml } from './tree-hud.js';

export function mountSkillTreeCanvas(container, {
  isOffline = false,
  treeAssets = null,
  onPreviewEvaluate = null,
  onTreeSave = null,
  onSelectMilestoneOverview = null,
} = {}) {
  container.innerHTML = `
    <div class="tree-stage">
      <canvas id="tree-canvas-el" class="tree-canvas" aria-label="Interactive PoE 2 Passive Skill Tree"></canvas>

      <div class="tree-hud-top">
        <div class="tree-toolbar" role="toolbar" focusgroup="toolbar wrap" aria-label="Skill tree controls" aria-controls="tree-canvas-el">
          <button type="button" class="btn btn-sm" data-action="center-start" title="Center on Class Start (0)">Start</button>
          <button type="button" class="btn btn-sm" data-action="fit-allocated" title="Fit Allocated Nodes (F)">Fit</button>
          <button type="button" class="btn btn-sm" data-action="zoom-asc" title="Zoom to Ascendancy Tree">Asc</button>
          <button type="button" class="btn btn-sm" data-action="toggle-diff" aria-pressed="false" title="Live vs Planned Diff — highlight differences between live and planned trees">Diff</button>
          <button type="button" class="btn btn-sm" data-action="toggle-preview" aria-pressed="false" title="What-If Preview — click nodes to measure live PoB2 deltas">What-If</button>
          <button type="button" class="btn btn-sm" data-action="reset-view" title="Reset View — fit entire loaded tree">Reset</button>
        </div>

        <search class="tree-search" aria-label="Filter passive skill tree">
          <div class="search-input-wrap">
            <input type="search" class="input input-sm" data-tree-search placeholder="Search passives or stats..." aria-label="Search skill tree nodes" />
            <span class="search-count" data-search-count></span>
          </div>
          <div class="search-results hidden" data-search-results role="listbox"></div>
        </search>
      </div>

      <div class="tree-preview-controls hidden" data-preview-controls>
        <span class="badge badge-accent">PREVIEW MODE</span>
        <label class="inline-field">
          <span>Set</span>
          <select data-preview-ws aria-label="Target Weapon Set for added nodes">
            <option value="0">Set 0 (Main / Gold)</option>
            <option value="1">WS 1 (Crimson)</option>
            <option value="2">WS 2 (Cyan)</option>
            <option value="3">WS 3 (Violet)</option>
          </select>
        </label>
        <label class="inline-field">
          <span>Attr</span>
          <select data-preview-attr aria-label="Attribute choice for generic attribute nodes">
            <option value="int">Int</option>
            <option value="dex">Dex</option>
            <option value="str">Str</option>
          </select>
        </label>
        <label class="inline-field hidden" data-preview-variant-wrap>
          <span>Variant</span>
          <select data-preview-variant aria-label="Variant effect choice"></select>
        </label>
        <span class="hint-text">Click nodes to stage add/remove</span>
      </div>

      <div class="tree-hud-bottom">
        <details class="tree-legend" data-tree-legend>
          <summary class="legend-summary">
            <span class="legend-dots" aria-hidden="true">
              <i class="dot dot-set0"></i>
              <i class="dot dot-ws1"></i>
              <i class="dot dot-ws2"></i>
              <i class="dot dot-ws3"></i>
            </span>
            <span>Legend</span>
          </summary>
          <div class="legend-items">
            <span><i class="dot dot-set0"></i>Set 0</span>
            <span><i class="dot dot-ws1"></i>WS 1</span>
            <span><i class="dot dot-ws2"></i>WS 2</span>
            <span><i class="dot dot-ws3"></i>WS 3</span>
            <span><i class="dot dot-anointed"></i>Anointed</span>
            <span><i class="dot dot-diff-add"></i>Next</span>
            <span><i class="dot dot-diff-respec"></i>Respec</span>
          </div>
        </details>

        <div class="milestone-bar hidden" data-milestone-scrubber>
          <div class="scrubber-header">
            <span class="scrubber-label">Milestone</span>
            <span class="scrubber-meta" data-scrubber-meta>Endgame · Lv 92 · 0 pts</span>
            <button type="button" class="btn btn-xs hidden" data-action="load-milestone-overview" title="Reload full PoB2 eval & audit for this milestone">Eval Milestone</button>
          </div>
          <input type="range" min="0" max="0" step="1" value="0" data-milestone-range aria-label="Leveling milestone scrubber" />
          <div class="scrubber-ticks" data-scrubber-ticks></div>
        </div>
      </div>

      <div class="preview-hud hidden" data-preview-hud role="status" aria-live="polite"></div>

      <div class="node-tooltip hidden" data-node-tooltip role="tooltip"></div>
    </div>
  `;

  const stage = container.querySelector('.tree-stage');
  const canvas = container.querySelector('.tree-canvas');
  const ctx = canvas.getContext('2d', { alpha: false });

  const btnCenterStart = container.querySelector('[data-action="center-start"]');
  const btnFitAlloc = container.querySelector('[data-action="fit-allocated"]');
  const btnZoomAsc = container.querySelector('[data-action="zoom-asc"]');
  const btnToggleDiff = container.querySelector('[data-action="toggle-diff"]');
  const btnTogglePreview = container.querySelector('[data-action="toggle-preview"]');
  const btnReset = container.querySelector('[data-action="reset-view"]');
  const btnLoadMilestoneEval = container.querySelector('[data-action="load-milestone-overview"]');

  const previewControls = container.querySelector('[data-preview-controls]');
  const selectPreviewWs = container.querySelector('[data-preview-ws]');
  const selectPreviewAttr = container.querySelector('[data-preview-attr]');
  const previewVariantWrap = container.querySelector('[data-preview-variant-wrap]');
  const selectPreviewVariant = container.querySelector('[data-preview-variant]');
  const previewHud = container.querySelector('[data-preview-hud]');

  const searchInput = container.querySelector('[data-tree-search]');
  const searchCount = container.querySelector('[data-search-count]');
  const searchResultsEl = container.querySelector('[data-search-results]');

  const scrubberEl = container.querySelector('[data-milestone-scrubber]');
  const scrubberRange = container.querySelector('[data-milestone-range]');
  const scrubberMeta = container.querySelector('[data-scrubber-meta]');
  const scrubberTicks = container.querySelector('[data-scrubber-ticks]');
  const tooltipEl = container.querySelector('[data-node-tooltip]');

  const toolbarEl = container.querySelector('.tree-toolbar');
  if (isOffline) {
    btnTogglePreview.setAttribute('aria-disabled', 'true');
    btnTogglePreview.title = 'What-If Preview is disabled in Offline Snapshot mode';
  }
  if (toolbarEl && !('focusGroup' in HTMLElement.prototype)) {
    const toolbarItems = Array.from(toolbarEl.querySelectorAll('button'));
    toolbarItems.forEach((b, i) => { b.tabIndex = i === 0 ? 0 : -1; });
    toolbarEl.addEventListener('focusin', (e) => {
      if (!toolbarItems.includes(e.target)) return;
      toolbarItems.forEach((b) => { b.tabIndex = b === e.target ? 0 : -1; });
    });
    toolbarEl.addEventListener('keydown', (e) => {
      const idx = toolbarItems.indexOf(document.activeElement);
      if (idx < 0) return;
      const rtl = getComputedStyle(toolbarEl).direction === 'rtl';
      const next = resolveRovingIndex(idx, toolbarItems.length, e.key, { rtl, wrap: true });
      if (next < 0) return;
      e.preventDefault();
      toolbarItems[next].focus();
    });
  }

  const state = {
    geometry: null,
    overview: null,
    prepared: null,
    derivedAlloc: null,
    allocVersion: 0,
    nodeById: new Map(),
    bounds: computeTreeBounds([]),
    cam: { x: 0, y: 0, scale: 0.08, viewW: 800, viewH: 600 },
    canvasRect: null,
    animTarget: null,
    showDiff: false,
    previewMode: false,
    pendingAdd: new Map(),
    pendingRemove: new Set(),
    previewEval: null,
    previewLoading: false,
    previewError: null,
    previewSeq: 0,
    previewAbort: null,
    scrubbedMilestone: null,
    lastStagedKey: '',
    searchQuery: '',
    searchMatchedIds: new Set(),
    searchMatchedMeta: [],
    searchDebounceId: null,
    hoveredNodeId: null,
    selectedNodeId: null,
    tooltipNodeId: null,
    tooltipAllocVersion: -1,
    tooltipPreviewMode: false,
    ttW: 310,
    ttH: 160,
    isDragging: false,
    dragMoved: false,
    dragStartX: 0,
    dragStartY: 0,
    camStartX: 0,
    camStartY: 0,
    pendingMouse: null,
    mouseRafId: null,
    rafId: null,
    resizeRafId: null,
    wheelSettleId: null,
    isWheelZooming: false,
    canvasSkipped: false,
    activeVariantNodeId: null,
    pulsePhase: 0,
    lastPulseTs: 0,
  };

  tooltipEl.style.left = '0px';
  tooltipEl.style.top = '0px';

  let reducedMotion = false;
  const reducedMotionMq = typeof window !== 'undefined' && typeof window.matchMedia === 'function'
    ? window.matchMedia('(prefers-reduced-motion: reduce)')
    : null;
  if (reducedMotionMq) {
    reducedMotion = Boolean(reducedMotionMq.matches);
    const onRmChange = (ev) => {
      reducedMotion = Boolean(ev.matches);
      if (reducedMotion) state.pulsePhase = 0;
      scheduleDraw();
    };
    reducedMotionMq.addEventListener?.('change', onRmChange);
  }

  function isCanvasPaused() {
    return state.canvasSkipped || Boolean(typeof document !== 'undefined' && document.hidden);
  }
  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && (state.animTarget || state.searchMatchedIds.size > 0)) scheduleDraw();
    });
  }
  stage.addEventListener('contentvisibilityautostatechange', (ev) => {
    state.canvasSkipped = Boolean(ev.skipped);
    if (!state.canvasSkipped) scheduleDraw();
  });

  function markAllocDirty() {
    state.derivedAlloc = null;
    state.allocVersion += 1;
  }

  function getDerivedAlloc() {
    if (!state.derivedAlloc) {
      state.derivedAlloc = buildDerivedAllocState(state.prepared, state.overview, {
        scrubbedMilestone: state.scrubbedMilestone,
        showDiff: state.showDiff,
        pendingAdd: state.pendingAdd,
        pendingRemove: state.pendingRemove,
      });
    }
    return state.derivedAlloc;
  }

  function refreshCanvasRect() {
    const r = canvas.getBoundingClientRect();
    state.canvasRect = { left: r.left, top: r.top, width: r.width, height: r.height };
  }

  const spriteStore = createTreeSpriteStore({
    isOffline,
    offlineAssets: treeAssets,
    onAssetReady: () => scheduleDraw(),
  });
  const sceneRenderer = createTreeSceneRenderer(spriteStore);

  function resizeCanvas() {
    const rect = stage.getBoundingClientRect();
    const w = Math.max(300, Math.floor(rect.width));
    const h = Math.max(300, Math.floor(rect.height));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const backingW = Math.floor(w * dpr);
    const backingH = Math.floor(h * dpr);
    state.canvasRect = { left: rect.left, top: rect.top, width: w, height: h };
    if (state.cam.viewW === w && state.cam.viewH === h && canvas.width === backingW && canvas.height === backingH) {
      return;
    }
    canvas.width = backingW;
    canvas.height = backingH;
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    sceneRenderer.resize(backingW, backingH, dpr);
    state.cam.viewW = w;
    state.cam.viewH = h;
    draw();
  }

  function scheduleResize() {
    if (state.resizeRafId !== null) return;
    state.resizeRafId = requestAnimationFrame(() => {
      state.resizeRafId = null;
      resizeCanvas();
    });
  }

  const resizeObs = new ResizeObserver(scheduleResize);
  resizeObs.observe(stage);
  resizeCanvas();

  function prefersReducedMotion() {
    return reducedMotion;
  }

  function scheduleDraw(needsAnimation = false) {
    if (state.rafId !== null || isCanvasPaused()) return;
    state.rafId = requestAnimationFrame((ts) => {
      state.rafId = null;
      if (isCanvasPaused()) return;
      let keepLooping = false;
      let shouldDrawNow = true;

      if (state.animTarget) {
        const dx = state.animTarget.x - state.cam.x;
        const dy = state.animTarget.y - state.cam.y;
        const ds = state.animTarget.scale - state.cam.scale;
        if (Math.hypot(dx, dy) < 1 && Math.abs(ds) < 0.0005) {
          state.cam.x = state.animTarget.x;
          state.cam.y = state.animTarget.y;
          state.cam.scale = state.animTarget.scale;
          state.animTarget = null;
        } else {
          state.cam.x += dx * 0.24;
          state.cam.y += dy * 0.24;
          state.cam.scale += ds * 0.24;
          keepLooping = true;
        }
      } else if (!reducedMotion && state.searchMatchedIds.size > 0) {
        if (ts - state.lastPulseTs < 50 && !needsAnimation) {
          shouldDrawNow = false;
          keepLooping = true;
        } else {
          state.lastPulseTs = ts;
          state.pulsePhase = (ts * 0.004) % (Math.PI * 2);
          keepLooping = true;
        }
      }

      if (shouldDrawNow) draw();
      if (keepLooping || needsAnimation) scheduleDraw();
    });
  }

  function animateCameraTo(targetCam) {
    if (prefersReducedMotion()) {
      state.animTarget = null;
      Object.assign(state.cam, { x: targetCam.x, y: targetCam.y, scale: targetCam.scale });
      scheduleDraw();
      return;
    }
    state.animTarget = { x: targetCam.x, y: targetCam.y, scale: targetCam.scale };
    scheduleDraw();
  }

  function getActiveViewState() {
    return getDerivedAlloc().viewState;
  }

  function draw() {
    sceneRenderer.render(ctx, canvas, state.prepared, getDerivedAlloc(), state.cam, {
      allocVersion: state.allocVersion,
      showDiff: state.showDiff,
      searchMatchedMeta: state.searchMatchedMeta,
      searchMatchedIds: state.searchMatchedIds,
      hoveredNodeId: state.hoveredNodeId,
      selectedNodeId: state.selectedNodeId,
      pulsePhase: state.pulsePhase,
      isInteracting: Boolean(state.isDragging || state.isWheelZooming || state.animTarget),
    });
  }

  function setTooltipContent(node) {
    if (!node) {
      if (state.tooltipNodeId !== null) {
        state.tooltipNodeId = null;
        tooltipEl.classList.add('hidden');
      }
      return;
    }
    if (
      state.tooltipNodeId === node.id &&
      state.tooltipAllocVersion === state.allocVersion &&
      state.tooltipPreviewMode === state.previewMode
    ) {
      return;
    }
    const alloc = getDerivedAlloc().allocById.get(node.id) || {
      allocated: false, isAnointed: false, isAscendancy: false, set: null,
      attributeChoice: null, variantEffectId: null, socketedJewelKey: null, diffState: null, previewState: null,
    };
    tooltipEl.innerHTML = buildNodeTooltipHtml(node, alloc, {
      nodeById: state.nodeById,
      overview: state.overview,
      previewMode: state.previewMode,
    });
    tooltipEl.classList.remove('hidden');
    state.ttW = tooltipEl.offsetWidth || 310;
    state.ttH = tooltipEl.offsetHeight || 160;
    state.tooltipNodeId = node.id;
    state.tooltipAllocVersion = state.allocVersion;
    state.tooltipPreviewMode = state.previewMode;
  }

  function positionTooltip(sx, sy) {
    if (state.tooltipNodeId === null) return;
    let left = sx + 16;
    let top = sy + 16;
    if (left + state.ttW > state.cam.viewW - 12) {
      left = Math.max(12, sx - state.ttW - 16);
    }
    if (top + state.ttH > state.cam.viewH - 12) {
      top = Math.max(12, sy - state.ttH - 16);
    }
    tooltipEl.style.transform = `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`;
  }

  function renderTooltip(node, sx, sy) {
    setTooltipContent(node);
    if (node) positionTooltip(sx, sy);
  }

  function renderPreviewHud() {
    const hasEdits = state.pendingAdd.size > 0 || state.pendingRemove.size > 0;
    if (!state.previewMode && !hasEdits) {
      previewHud.classList.add('hidden');
      return;
    }
    if (!hasEdits) {
      previewHud.innerHTML = `
        <div class="preview-hud-row">
          <span class="badge badge-accent">WHAT-IF PREVIEW</span>
          <span class="hint-text">Click any passive node on the canvas to measure live PoB2 Tier-A deltas.</span>
          <button type="button" class="btn btn-xs" data-action="exit-preview">Close</button>
        </div>
      `;
      previewHud.classList.remove('hidden');
      previewHud.querySelector('[data-action="exit-preview"]')?.addEventListener('click', () => togglePreviewMode(false));
      return;
    }

    previewHud.innerHTML = buildPreviewHudHtml({
      pendingAddCount: state.pendingAdd.size,
      pendingRemoveCount: state.pendingRemove.size,
      previewEval: state.previewEval,
      previewLoading: state.previewLoading,
      previewError: state.previewError,
      isLiveView: state.overview?.spec_source === 'live',
    });
    previewHud.classList.remove('hidden');

    previewHud.querySelector('[data-action="clear-preview"]')?.addEventListener('click', clearPreview);
    previewHud.querySelector('[data-action="apply-preview"]')?.addEventListener('click', applyAndSavePreview);
  }

  async function triggerPreviewEval() {
    if (isOffline || !onPreviewEvaluate) return;
    if (state.previewAbort) {
      state.previewAbort.abort();
      state.previewAbort = null;
    }
    const seq = ++state.previewSeq;
    if (state.pendingAdd.size === 0 && state.pendingRemove.size === 0) {
      state.previewEval = null;
      state.previewError = null;
      state.previewLoading = false;
      renderPreviewHud();
      scheduleDraw();
      return;
    }
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
    state.previewAbort = controller;
    state.previewLoading = true;
    state.previewError = null;
    renderPreviewHud();
    try {
      const req = buildEvalPreviewRequest(
        state.pendingAdd,
        state.pendingRemove,
        state.scrubbedMilestone || state.overview?.milestone
      );
      const res = await onPreviewEvaluate(req, controller ? { signal: controller.signal } : {});
      if (seq !== state.previewSeq) return;
      state.previewEval = res;
    } catch (err) {
      if (seq !== state.previewSeq || err?.name === 'AbortError') return;
      state.previewError = err.message || 'Preview evaluation failed';
    } finally {
      if (seq === state.previewSeq) {
        if (state.previewAbort === controller) state.previewAbort = null;
        state.previewLoading = false;
        renderPreviewHud();
        scheduleDraw();
      }
    }
  }

  async function applyAndSavePreview() {
    if (isOffline || !onTreeSave || !state.overview?.tree_state) return;
    state.previewLoading = true;
    state.previewError = null;
    renderPreviewHud();
    try {
      const payload = buildEffectiveTreePayload(
        state.overview.tree_state,
        state.pendingAdd,
        state.pendingRemove,
        state.scrubbedMilestone || state.overview?.milestone,
        state.overview?.spec_source || 'planned'
      );
      await onTreeSave(payload);
      state.pendingAdd.clear();
      state.pendingRemove.clear();
      state.previewEval = null;
      markAllocDirty();
      renderPreviewHud();
      scheduleDraw();
    } catch (err) {
      state.previewError = err.message || 'Save failed';
      if (err.violations?.length) {
        state.previewEval = {
          ...(state.previewEval || {}),
          legal: false,
          violations: err.violations,
        };
      }
      renderPreviewHud();
    } finally {
      state.previewLoading = false;
    }
  }

  function clearPreview() {
    if (state.previewAbort) {
      state.previewAbort.abort();
      state.previewAbort = null;
    }
    state.previewSeq += 1;
    const hadEdits = state.pendingAdd.size > 0 || state.pendingRemove.size > 0;
    state.pendingAdd.clear();
    state.pendingRemove.clear();
    state.activeVariantNodeId = null;
    previewVariantWrap?.classList.add('hidden');
    state.previewEval = null;
    state.previewError = null;
    state.previewLoading = false;
    if (hadEdits) markAllocDirty();
    renderPreviewHud();
    scheduleDraw();
  }

  function togglePreviewMode(next = !state.previewMode) {
    if (isOffline) return;
    state.previewMode = Boolean(next);
    btnTogglePreview.setAttribute('aria-pressed', String(state.previewMode));
    btnTogglePreview.classList.toggle('btn-active', state.previewMode);
    previewControls.classList.toggle('hidden', !state.previewMode);
    if (!state.previewMode) clearPreview();
    else renderPreviewHud();
    scheduleDraw();
  }

  function handleNodeClick(node) {
    state.selectedNodeId = node ? node.id : null;
    if (!node || !state.previewMode || isOffline) {
      scheduleDraw();
      return;
    }
    const id = Number(node.id);
    if (id === state.geometry?.class_start_node_id || id === state.geometry?.ascendancy_start_node_id) {
      return;
    }
    const alloc = getDerivedAlloc().allocById.get(id);

    if (state.pendingAdd.has(id)) {
      state.pendingAdd.delete(id);
      if (state.activeVariantNodeId === id) {
        state.activeVariantNodeId = null;
        previewVariantWrap?.classList.add('hidden');
      }
    } else if (state.pendingRemove.has(id)) {
      state.pendingRemove.delete(id);
    } else if (alloc?.baseAllocated) {
      state.pendingRemove.add(id);
    } else {
      let ws = Number(selectPreviewWs.value || 0);
      if (node.kind === 'keystone' || node.kind === 'jewel' || node.ascendancy_id) ws = 0;
      const entry = { id, weapon_set: ws };
      if (node.kind === 'attribute') entry.attribute = selectPreviewAttr.value || 'int';
      if (node.kind === 'variant' && Array.isArray(node.variant_effects) && node.variant_effects.length > 0) {
        state.activeVariantNodeId = id;
        selectPreviewVariant.innerHTML = node.variant_effects
          .map((ve) => `<option value="${ve.effect_id}">${escapeHtml(ve.name || `#${ve.effect_id}`)}</option>`)
          .join('');
        previewVariantWrap?.classList.remove('hidden');
        entry.variant_effect_id = Number(selectPreviewVariant.value || node.variant_effects[0].effect_id);
      }
      state.pendingAdd.set(id, entry);
    }
    markAllocDirty();
    triggerPreviewEval();
    scheduleDraw();
  }

  function selectMilestone(milestone) {
    if (!milestone || milestone === state.scrubbedMilestone) return;
    state.scrubbedMilestone = milestone;
    markAllocDirty();
    renderMilestoneScrubber();
    scheduleDraw();
  }

  function renderMilestoneScrubber() {
    if (!state.overview) {
      scrubberEl.classList.add('hidden');
      return;
    }
    const staged = Array.isArray(state.overview.staged_milestones) ? state.overview.staged_milestones : [];
    const compact = staged.length <= 1;
    scrubberEl.classList.remove('hidden');
    scrubberEl.classList.toggle('milestone-compact', compact);
    scrubberRange.classList.toggle('hidden', compact);
    scrubberTicks.classList.toggle('hidden', compact);

    const view = getActiveViewState();
    const activeLabel = MILESTONE_LABELS[view.milestone] || view.milestone;
    scrubberMeta.textContent = `${activeLabel} · Lv ${view.level} · ${view.pointCount} pts`;
    scrubberRange.setAttribute('aria-valuetext', `${activeLabel}, Level ${view.level}, ${view.pointCount} points`);
    btnLoadMilestoneEval.classList.toggle('hidden', compact || isOffline || !view.isScrubbed || !onSelectMilestoneOverview);
    if (compact) {
      scrubberRange.max = '0';
      scrubberRange.value = '0';
      scrubberTicks.innerHTML = '';
      return;
    }
    scrubberRange.max = String(staged.length - 1);
    const activeName = state.scrubbedMilestone || state.overview?.milestone || staged[staged.length - 1].milestone;
    const foundIdx = staged.findIndex((m) => m.milestone === activeName);
    const idx = foundIdx < 0 ? staged.length - 1 : foundIdx;
    scrubberRange.value = String(idx);
    const stagedKey = staged.map((m) => m.milestone).join('|');
    if (stagedKey !== state.lastStagedKey) {
      scrubberTicks.innerHTML = staged.map((m, i) => {
        const full = MILESTONE_LABELS[m.milestone] || m.milestone;
        const short = MILESTONE_SHORT_LABELS[m.milestone] || full;
        return `<button type="button" class="tick-btn ${i === idx ? 'active' : ''}" data-tick-idx="${i}" title="${escapeHtml(full)}" aria-label="${escapeHtml(full)}">${escapeHtml(short)}</button>`;
      }).join('');
      state.lastStagedKey = stagedKey;
    } else {
      for (let i = 0; i < scrubberTicks.children.length; i += 1) scrubberTicks.children[i].classList.toggle('active', i === idx);
    }
  }

  scrubberTicks.addEventListener('click', (e) => {
    const btn = e.target.closest?.('[data-tick-idx]');
    if (!btn) return;
    const staged = state.overview?.staged_milestones || [];
    selectMilestone(staged[Number(btn.dataset.tickIdx)]?.milestone);
  });

  scrubberRange.addEventListener('input', () => {
    const staged = state.overview?.staged_milestones || [];
    selectMilestone(staged[Number(scrubberRange.value)]?.milestone);
  });

  btnLoadMilestoneEval.addEventListener('click', () => {
    if (state.scrubbedMilestone && onSelectMilestoneOverview) onSelectMilestoneOverview(state.scrubbedMilestone);
  });

  function updateSearch() {
    state.searchQuery = searchInput.value;
    const { matchedIds, matchedMeta, results } = filterPreparedTreeNodes(
      state.prepared?.preparedNodes || [],
      state.searchQuery,
      20
    );
    state.searchMatchedIds = matchedIds;
    state.searchMatchedMeta = matchedMeta;

    if (!state.searchQuery.trim()) {
      searchCount.textContent = '';
      searchResultsEl.classList.add('hidden');
    } else {
      searchCount.textContent = `${matchedIds.size} match${matchedIds.size === 1 ? '' : 'es'}`;
      if (results.length === 0) {
        searchResultsEl.innerHTML = `<div class="search-empty">No nodes match "${escapeHtml(state.searchQuery)}"</div>`;
      } else {
        searchResultsEl.innerHTML = results
          .map((n) => `<button type="button" class="search-result-item" data-jump-id="${n.id}"><span class="sr-name">${escapeHtml(n.name || `#${n.id}`)}</span><span class="sr-meta">${escapeHtml(n.kind)} · #${n.id}</span></button>`)
          .join('');
      }
      searchResultsEl.classList.remove('hidden');
    }
    scheduleDraw();
  }

  searchResultsEl.addEventListener('click', (e) => {
    const btn = e.target.closest?.('[data-jump-id]');
    if (!btn) return;
    const target = state.nodeById.get(Number(btn.dataset.jumpId));
    if (!target) return;
    state.selectedNodeId = target.id;
    animateCameraTo({ x: target.x, y: target.y, scale: Math.max(state.cam.scale, 0.16) });
    renderTooltip(target, state.cam.viewW / 2, state.cam.viewH / 2);
    searchResultsEl.classList.add('hidden');
  });

  searchInput.addEventListener('input', () => {
    if (state.searchDebounceId !== null) {
      clearTimeout(state.searchDebounceId);
      state.searchDebounceId = null;
    }
    if (!searchInput.value.trim()) {
      updateSearch();
      return;
    }
    state.searchDebounceId = setTimeout(() => {
      state.searchDebounceId = null;
      updateSearch();
    }, 80);
  });
  searchInput.addEventListener('focus', () => {
    if (state.searchQuery.trim()) searchResultsEl.classList.remove('hidden');
  });
  document.addEventListener('click', (e) => {
    if (!e.target.closest?.('.tree-search')) searchResultsEl.classList.add('hidden');
  });
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      searchResultsEl.classList.add('hidden');
      tooltipEl.classList.add('hidden');
      if (state.selectedNodeId !== null) {
        state.selectedNodeId = null;
        scheduleDraw();
      }
    }
  });

  selectPreviewVariant?.addEventListener('change', () => {
    const vid = state.activeVariantNodeId;
    if (vid == null || !state.pendingAdd.has(vid)) return;
    const entry = state.pendingAdd.get(vid);
    entry.variant_effect_id = Number(selectPreviewVariant.value);
    markAllocDirty();
    triggerPreviewEval();
    scheduleDraw();
  });

  canvas.addEventListener(
    'wheel',
    (e) => {
      e.preventDefault();
      refreshCanvasRect();
      const rect = state.canvasRect;
      state.animTarget = null;
      state.isWheelZooming = true;
      clearTimeout(state.wheelSettleId);
      state.wheelSettleId = setTimeout(() => {
        state.isWheelZooming = false;
        scheduleDraw();
      }, 120);
      state.cam = zoomCameraAtPoint(state.cam, e.clientX - rect.left, e.clientY - rect.top, e.deltaY < 0 ? 1.16 : 1 / 1.16);
      scheduleDraw();
    },
    { passive: false }
  );

  canvas.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    refreshCanvasRect();
    state.isDragging = true;
    state.dragMoved = false;
    state.animTarget = null;
    state.dragStartX = e.clientX;
    state.dragStartY = e.clientY;
    state.camStartX = state.cam.x;
    state.camStartY = state.cam.y;
    stage.classList.add('dragging');
  });

  function hitTestAtScreen(sx, sy) {
    if (!state.prepared) return null;
    const world = screenToWorld(sx, sy, state.cam);
    return querySpatialHitNode(state.prepared.spatialIndex, world.x, world.y, state.cam.scale, spriteStore.hasCoreReady());
  }

  function collectAllocatedNodes(geometry, viewState, includeAscendancy) {
    return geometry.nodes.filter(
      (n) =>
        n.id === geometry.class_start_node_id ||
        viewState.set0.has(n.id) ||
        viewState.ws1.has(n.id) ||
        viewState.ws2.has(n.id) ||
        viewState.ws3.has(n.id) ||
        (includeAscendancy && viewState.ascendancy.has(n.id))
    );
  }

  function processMousePosition(clientX, clientY) {
    const rect = state.canvasRect || canvas.getBoundingClientRect();
    const sx = clientX - rect.left;
    const sy = clientY - rect.top;

    if (state.isDragging) {
      const dx = clientX - state.dragStartX;
      const dy = clientY - state.dragStartY;
      if (dx * dx + dy * dy > 16) state.dragMoved = true;
      state.cam.x = state.camStartX - dx / state.cam.scale;
      state.cam.y = state.camStartY - dy / state.cam.scale;
      setTooltipContent(null);
      scheduleDraw();
      return;
    }

    if (sx < 0 || sy < 0 || sx > rect.width || sy > rect.height) {
      if (state.hoveredNodeId !== null) {
        state.hoveredNodeId = null;
        setTooltipContent(null);
        scheduleDraw();
      }
      return;
    }

    const hit = hitTestAtScreen(sx, sy);
    const nextHoverId = hit ? hit.id : null;
    if (nextHoverId !== state.hoveredNodeId) {
      state.hoveredNodeId = nextHoverId;
      canvas.style.cursor = hit ? 'pointer' : 'grab';
      scheduleDraw();
    }
    renderTooltip(hit, sx, sy);
  }

  window.addEventListener('mousemove', (e) => {
    if (!state.isDragging && e.target !== canvas) {
      if (state.hoveredNodeId !== null) {
        state.hoveredNodeId = null;
        setTooltipContent(null);
        scheduleDraw();
      }
      return;
    }
    state.pendingMouse = { clientX: e.clientX, clientY: e.clientY };
    if (state.mouseRafId === null) {
      state.mouseRafId = requestAnimationFrame(() => {
        state.mouseRafId = null;
        const pending = state.pendingMouse;
        state.pendingMouse = null;
        if (pending) processMousePosition(pending.clientX, pending.clientY);
      });
    }
  });

  window.addEventListener('mouseup', (e) => {
    if (!state.isDragging) return;
    if (state.mouseRafId !== null) {
      cancelAnimationFrame(state.mouseRafId);
      state.mouseRafId = null;
      if (state.pendingMouse) {
        const pending = state.pendingMouse;
        state.pendingMouse = null;
        processMousePosition(pending.clientX, pending.clientY);
      }
    }
    state.isDragging = false;
    stage.classList.remove('dragging');
    scheduleDraw();
    if (!state.dragMoved) {
      const rect = state.canvasRect || canvas.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      if (sx >= 0 && sy >= 0 && sx <= rect.width && sy <= rect.height) handleNodeClick(hitTestAtScreen(sx, sy));
    }
  });

  function centerOnStart() {
    if (!state.geometry) return;
    const startNode = state.nodeById.get(state.geometry.class_start_node_id);
    if (startNode) animateCameraTo({ x: startNode.x, y: startNode.y, scale: 0.13 });
  }

  function fitAllocated() {
    if (!state.geometry) return;
    const allocNodes = collectAllocatedNodes(state.geometry, getActiveViewState(), true);
    const bounds = allocNodes.length > 1 ? computeTreeBounds(allocNodes) : state.bounds;
    animateCameraTo(fitBoundsCamera(bounds, state.cam.viewW, state.cam.viewH, 80));
  }

  function zoomAscendancy() {
    if (!state.geometry) return;
    const activeAsc = state.geometry.ascendancy || '';
    const baseAsc = state.geometry.base_ascendancy_id || '';
    const ascNodes = state.geometry.nodes.filter((n) =>
      activeAsc
        ? n.ascendancy_id === activeAsc || (baseAsc && n.ascendancy_id === baseAsc) || n.id === state.geometry.ascendancy_start_node_id
        : Boolean(n.ascendancy_id || n.id === state.geometry.ascendancy_start_node_id)
    );
    if (ascNodes.length === 0) return;
    const bounds = computeTreeBounds(ascNodes);
    animateCameraTo(fitBoundsCamera(bounds, state.cam.viewW, state.cam.viewH, 90, 0.02, 0.35));
  }

  function resetView() {
    animateCameraTo(fitBoundsCamera(state.bounds, state.cam.viewW, state.cam.viewH, 70));
  }

  btnCenterStart.addEventListener('click', centerOnStart);
  btnFitAlloc.addEventListener('click', fitAllocated);
  btnZoomAsc.addEventListener('click', zoomAscendancy);
  btnReset.addEventListener('click', resetView);
  btnToggleDiff.addEventListener('click', () => {
    if (btnToggleDiff.getAttribute('aria-disabled') === 'true') return;
    state.showDiff = !state.showDiff;
    btnToggleDiff.setAttribute('aria-pressed', String(state.showDiff));
    btnToggleDiff.classList.toggle('btn-active', state.showDiff);
    markAllocDirty();
    scheduleDraw();
  });
  btnTogglePreview.addEventListener('click', () => {
    if (btnTogglePreview.getAttribute('aria-disabled') === 'true') return;
    togglePreviewMode();
  });

  return {
    setData({ geometry, overview, preserveCamera = false } = {}) {
      const nextGeom = geometry || null;
      const geomChanged = nextGeom !== state.geometry;
      state.geometry = nextGeom;
      state.overview = overview || null;
      if (geomChanged) {
        state.prepared = prepareTreeGeometry(nextGeom);
        state.nodeById = state.prepared ? state.prepared.nodeById : new Map();
        state.bounds = state.prepared ? state.prepared.bounds : computeTreeBounds([]);
        sceneRenderer.invalidate();
        if (nextGeom) spriteStore.ensureForGeometry(nextGeom);
      }
      state.scrubbedMilestone = null;

      const hasDiff = Boolean(overview?.live_tree_diff);
      if (hasDiff) btnToggleDiff.removeAttribute('aria-disabled');
      else btnToggleDiff.setAttribute('aria-disabled', 'true');
      btnToggleDiff.title = hasDiff
        ? 'Live vs Planned Diff — highlight nodes added in Planned or to respec from Live'
        : 'Live vs Planned Diff disabled: capture a live character snapshot first to compare trees';
      if (!hasDiff && state.showDiff) {
        state.showDiff = false;
        btnToggleDiff.setAttribute('aria-pressed', 'false');
        btnToggleDiff.classList.remove('btn-active');
      }

      markAllocDirty();

      if (!preserveCamera && nextGeom?.nodes?.length) {
        const allocNodes = collectAllocatedNodes(nextGeom, getActiveViewState(), false);
        const initBounds = allocNodes.length > 2 ? computeTreeBounds(allocNodes) : state.bounds;
        state.cam = fitBoundsCamera(initBounds, state.cam.viewW, state.cam.viewH, 80);
      }

      if (state.searchQuery.trim() && geomChanged) updateSearch();
      renderMilestoneScrubber();
      renderPreviewHud();
      scheduleDraw();
    },

    focusNode(nodeId) {
      const target = state.nodeById.get(Number(nodeId));
      if (target) {
        state.selectedNodeId = target.id;
        animateCameraTo({ x: target.x, y: target.y, scale: Math.max(state.cam.scale, 0.16) });
      }
    },

    fitAllocated,
    clearPreview,
  };
}
