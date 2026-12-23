import {
  computeTreeBounds, escapeHtml, fitBoundsCamera,
  screenToWorld, zoomCameraAtPoint,
} from './core.js';
import { MILESTONE_LABELS } from './milestones.js';

import {
  buildDerivedAllocState, filterPreparedTreeNodes, prepareTreeGeometry, querySpatialHitNode,
} from './tree-spatial.js';
import { createTreeSpriteStore } from './tree-sprites.js';
import { createTreeSceneRenderer } from './tree-scene.js';
import { buildNodeTooltipHtml, buildTreeCanvasShellHtml } from './tree-hud.js';

const WHEEL_ZOOM_PER_PIXEL = Math.log(1.16) / 100;

export function mountSkillTreeCanvas(container, {
  isOffline = false,
  treeAssets = null,
  onNodeSelect = null,
} = {}) {
  container.innerHTML = buildTreeCanvasShellHtml();

  const stage = container.querySelector('.tree-stage');
  const canvas = container.querySelector('.tree-canvas');
  const ctx = canvas.getContext('2d', { alpha: false });

  const searchInput = container.querySelector('[data-tree-search]');
  const searchCount = container.querySelector('[data-search-count]');
  const searchResultsEl = container.querySelector('[data-search-results]');

  const splitPillEl = container.querySelector('[data-tree-split-pill]');
  const tooltipEl = container.querySelector('[data-node-tooltip]');
  const stepsDrawerEl = container.querySelector('[data-tree-steps-drawer]');

  const state = {
    geometry: null, overview: null, prepared: null, derivedAlloc: null, allocVersion: 0,
    nodeById: new Map(), bounds: computeTreeBounds([]),
    cam: { x: 0, y: 0, scale: 0.08, viewW: 800, viewH: 600 }, canvasRect: null, animTarget: null,
    searchQuery: '', searchMatchedIds: new Set(), searchMatchedMeta: [],
    searchDebounceId: null, hoveredNodeId: null, selectedNodeId: null,
    tooltipNodeId: null, tooltipAllocVersion: -1, ttW: 310, ttH: 160,
    isDragging: false, dragMoved: false, dragStartX: 0, dragStartY: 0, camStartX: 0, camStartY: 0,
    rafId: null, resizeRafId: null, wheelSettleId: null,
    isWheelZooming: false, canvasSkipped: false, pulsePhase: 0, lastPulseTs: 0, searchPulseUntil: 0,
    progOverlay: { stepByNodeId: null, targetNodeId: null },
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
        progressionStepById: state.progOverlay.stepByNodeId,
        progTargetNodeId: state.progOverlay.targetNodeId,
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
    sceneRenderer.resize(dpr);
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
      } else if (!reducedMotion && state.searchMatchedIds.size > 0 && ts < state.searchPulseUntil) {
        if (ts - state.lastPulseTs < 50 && !needsAnimation) {
          shouldDrawNow = false;
          keepLooping = true;
        } else {
          state.lastPulseTs = ts;
          state.pulsePhase = (ts * 0.004) % (Math.PI * 2);
          keepLooping = true;
        }
      } else if (state.searchMatchedIds.size > 0 && state.pulsePhase !== 0) {
        state.pulsePhase = 0;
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
    sceneRenderer.render(ctx, state.prepared, getDerivedAlloc(), state.cam, {
      allocVersion: state.allocVersion,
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
    if (state.tooltipNodeId === node.id && state.tooltipAllocVersion === state.allocVersion) return;
    const derived = getDerivedAlloc();
    const alloc = derived.allocById.get(node.id) || {
      allocated: false, isAnointed: false, isAscendancy: false, set: null,
      attributeChoice: null, variantEffectId: null, socketedJewelKey: null,
    };
    tooltipEl.innerHTML = buildNodeTooltipHtml(node, alloc, {
      nodeById: state.nodeById,
      overview: state.overview,
      activeMilestone: derived.viewState.milestone,
    });
    tooltipEl.classList.remove('hidden');
    state.ttW = tooltipEl.offsetWidth || 310;
    state.ttH = tooltipEl.offsetHeight || 160;
    state.tooltipNodeId = node.id;
    state.tooltipAllocVersion = state.allocVersion;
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

  function handleNodeClick(node) {
    state.selectedNodeId = node ? node.id : null;
    onNodeSelect?.(state.selectedNodeId);
    scheduleDraw();
  }

  function renderSplitPill() {
    if (!splitPillEl) return;
    if (!state.overview) {
      splitPillEl.classList.add('hidden');
      return;
    }
    const derived = getDerivedAlloc();
    const view = derived.viewState;
    const liveMs = state.overview.character?.current_milestone || view.milestone;
    const newPart = derived.newInActCount > 0 ? ` <span class="split-pill-new">(+${derived.newInActCount} new)</span>` : '';
    splitPillEl.innerHTML = `<span title="Your live passive tree (live.toml)">${escapeHtml(`${MILESTONE_LABELS[liveMs] || liveMs} · Lv ${view.level} · ${view.pointCount} pts`)}${newPart}</span>`;
    splitPillEl.classList.remove('hidden');
  }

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
      state.searchPulseUntil = 0;
      searchCount.textContent = '';
      searchResultsEl.classList.add('hidden');
    } else {
      state.searchPulseUntil = matchedIds.size > 0 ? (typeof performance !== 'undefined' ? performance.now() : Date.now()) + 3000 : 0;
      searchCount.textContent = `${matchedIds.size} match${matchedIds.size === 1 ? '' : 'es'}`;
      searchResultsEl.innerHTML = results.length === 0
        ? `<div class="search-empty">No nodes match "${escapeHtml(state.searchQuery)}"</div>`
        : results.map((n) => `<button type="button" class="search-result-item" data-jump-id="${n.id}"><span class="sr-name">${escapeHtml(n.name || `#${n.id}`)}</span><span class="sr-meta">${escapeHtml(n.kind)} · #${n.id}</span></button>`).join('');
      searchResultsEl.classList.remove('hidden');
    }
    scheduleDraw();
  }

  searchResultsEl.addEventListener('click', (e) => {
    const btn = e.target.closest?.('[data-jump-id]');
    if (!btn) return;
    const target = state.nodeById.get(Number(btn.dataset.jumpId));
    if (!target) return;
    focusTreeNode(target);
    renderTooltip(target, (state.cam.viewW + drawerInset()) / 2, state.cam.viewH / 2);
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

  canvas.addEventListener(
    'wheel',
    (e) => {
      e.preventDefault();
      if (!state.canvasRect) refreshCanvasRect();
      const rect = state.canvasRect;
      state.animTarget = null;
      state.isWheelZooming = true;
      clearTimeout(state.wheelSettleId);
      state.wheelSettleId = setTimeout(() => { state.isWheelZooming = false; scheduleDraw(); }, 120);
      const unit = e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? state.cam.viewH : 1;
      const delta = Math.max(-300, Math.min(300, e.deltaY * unit));
      const factor = Math.exp(-delta * (e.ctrlKey ? 0.01 : WHEEL_ZOOM_PER_PIXEL));
      state.cam = zoomCameraAtPoint(state.cam, e.clientX - rect.left, e.clientY - rect.top, factor);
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
    processMousePosition(e.clientX, e.clientY);
  });

  window.addEventListener('mouseup', (e) => {
    if (!state.isDragging) return;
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

  function drawerInset() {
    return stepsDrawerEl.hidden ? 0 : stepsDrawerEl.offsetLeft + stepsDrawerEl.offsetWidth;
  }

  function animateBesideDrawer(cam) {
    animateCameraTo({ ...cam, x: cam.x - drawerInset() / 2 / cam.scale });
  }

  function focusTreeNode(node) {
    state.selectedNodeId = node.id;
    animateBesideDrawer({ x: node.x, y: node.y, scale: Math.max(state.cam.scale, 0.16) });
  }

  function fitAllocated() {
    if (!state.geometry) return;
    const allocNodes = collectAllocatedNodes(state.geometry, getActiveViewState(), true);
    const bounds = allocNodes.length > 1 ? computeTreeBounds(allocNodes) : state.bounds;
    animateBesideDrawer(fitBoundsCamera(bounds, state.cam.viewW - drawerInset(), state.cam.viewH, 80));
  }

  return {
    setData({ geometry, overview, preserveCamera = false, progOverlay = null } = {}) {
      const nextGeom = geometry || null;
      const geomChanged = nextGeom !== state.geometry;
      state.geometry = nextGeom;
      state.overview = overview || null;
      if (progOverlay) state.progOverlay = progOverlay;
      if (geomChanged) {
        state.prepared = prepareTreeGeometry(nextGeom);
        state.nodeById = state.prepared ? state.prepared.nodeById : new Map();
        state.bounds = state.prepared ? state.prepared.bounds : computeTreeBounds([]);
        sceneRenderer.invalidate();
        if (nextGeom) spriteStore.ensureForGeometry(nextGeom);
      }
      markAllocDirty();

      if (!preserveCamera && nextGeom?.nodes?.length) {
        const allocNodes = collectAllocatedNodes(nextGeom, getActiveViewState(), false);
        const initBounds = allocNodes.length > 2 ? computeTreeBounds(allocNodes) : state.bounds;
        state.cam = fitBoundsCamera(initBounds, state.cam.viewW, state.cam.viewH, 80);
      }

      if (state.searchQuery.trim() && geomChanged) updateSearch();
      renderSplitPill();
      scheduleDraw();
    },

    focusNode(nodeId) {
      const target = state.nodeById.get(Number(nodeId));
      if (target) focusTreeNode(target);
    },

    getCamera: () => ({ x: state.cam.x, y: state.cam.y, scale: state.cam.scale }),
    setCamera(nextCam) {
      if (!nextCam || !Number.isFinite(nextCam.x) || !Number.isFinite(nextCam.y) || !Number.isFinite(nextCam.scale)) return;
      state.animTarget = null;
      state.cam = { ...state.cam, x: nextCam.x, y: nextCam.y, scale: nextCam.scale };
      scheduleDraw();
    },
    getSelectedNodeId: () => state.selectedNodeId,
    setSelectedNodeId(id) { state.selectedNodeId = id ?? null; scheduleDraw(); },
    reloadAssets() {
      spriteStore.clear();
      sceneRenderer.invalidate();
      if (state.geometry) spriteStore.ensureForGeometry(state.geometry);
      scheduleDraw();
    },
    getSprite: (atlasName, frameKey) => spriteStore.getSprite(atlasName, frameKey),
    fitAllocated,
  };
}
