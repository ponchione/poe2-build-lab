/**
 * Interactive 60fps HiDPI HTML5 Canvas Passive Skill Tree Controller.
 * Implements curved orbital arcs, distinct §6.13 node glyphs, weapon-set & anoint coloring,
 * live-vs-planned diff overlays, leveling milestone scrubbing, live node search,
 * rich hover tooltips, and interactive What-If preview staging.
 */

import {
  MILESTONE_LABELS, NODE_COLORS, buildEffectiveTreePayload, buildEvalPreviewRequest, cleanStatText,
  computeLivePlannedDiff, computeOrbitArcGeometry, computeTreeBounds, escapeHtml, filterTreeNodes,
  fitBoundsCamera, formatAnointRecipe, formatSignedDelta, formatUnlockConstraints, formatVerdictBadge,
  getMilestoneViewState, getNodeVisualSpec, hitTestNode, resolveNodeAllocation, resolveRovingIndex,
  screenToWorld, worldToScreen, zoomCameraAtPoint,
} from './core.js';

import { hitTestSpriteNode, resolveNodeSpriteDimensions } from './tree-sprite-spec.js';
import { createTreeSpriteStore, drawVectorFallbackNode } from './tree-sprites.js';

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
  const ctx = canvas.getContext('2d');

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
    nodeById: new Map(),
    edgeList: [],
    bounds: computeTreeBounds([]),
    cam: { x: 0, y: 0, scale: 0.08, viewW: 800, viewH: 600 },
    animTarget: null,
    showDiff: false,
    previewMode: false,
    pendingAdd: new Map(),
    pendingRemove: new Set(),
    previewEval: null,
    previewLoading: false,
    previewError: null,
    scrubbedMilestone: null,
    searchQuery: '',
    searchMatchedIds: new Set(),
    searchResults: [],
    hoveredNodeId: null,
    selectedNodeId: null,
    isDragging: false,
    dragMoved: false,
    dragStartX: 0,
    dragStartY: 0,
    camStartX: 0,
    camStartY: 0,
    lastMouseX: 0,
    lastMouseY: 0,
    rafId: null,
    resizeRafId: null,
    pulsePhase: 0,
  };

  function resizeCanvas() {
    const rect = stage.getBoundingClientRect();
    const w = Math.max(300, Math.floor(rect.width));
    const h = Math.max(300, Math.floor(rect.height));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const backingW = Math.floor(w * dpr);
    const backingH = Math.floor(h * dpr);
    if (state.cam.viewW === w && state.cam.viewH === h && canvas.width === backingW && canvas.height === backingH) {
      return;
    }
    canvas.width = backingW;
    canvas.height = backingH;
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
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

  const spriteStore = createTreeSpriteStore({
    isOffline,
    offlineAssets: treeAssets,
    onAssetReady: () => scheduleDraw(),
  });

  const resizeObs = new ResizeObserver(scheduleResize);
  resizeObs.observe(stage);
  resizeCanvas();

  function prefersReducedMotion() {
    return Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches);
  }

  function scheduleDraw(needsAnimation = false) {
    if (state.rafId !== null) return;
    state.rafId = requestAnimationFrame((ts) => {
      state.rafId = null;
      let keepLooping = false;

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
      }

      if (!prefersReducedMotion() && (state.searchMatchedIds.size > 0 || state.pendingAdd.size > 0 || state.pendingRemove.size > 0)) {
        state.pulsePhase = (ts * 0.004) % (Math.PI * 2);
        keepLooping = true;
      }

      draw();
      if (keepLooping || needsAnimation) {
        scheduleDraw();
      }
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
    return getMilestoneViewState(state.overview, state.scrubbedMilestone);
  }

  function getDiffSets() {
    return computeLivePlannedDiff(state.overview?.live_tree_diff);
  }

  function draw() {
    const { viewW, viewH, scale } = state.cam;
    ctx.clearRect(0, 0, viewW, viewH);

    const startNode = state.geometry ? state.nodeById.get(state.geometry.class_start_node_id) : null;
    spriteStore.drawBackdrop(ctx, state.cam, state.geometry, startNode);

    if (!state.geometry || !state.geometry.nodes?.length) {
      ctx.fillStyle = '#8a99b3';
      ctx.font = '500 14px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText('No passive tree geometry loaded', viewW / 2, viewH / 2);
      return;
    }

    const viewState = getActiveViewState();
    const diffSets = getDiffSets();
    const classStartId = state.geometry.class_start_node_id;
    const ascStartId = state.geometry.ascendancy_start_node_id;
    const spritesReady = spriteStore.hasCoreReady();

    const tl = screenToWorld(-140, -140, state.cam);
    const br = screenToWorld(viewW + 140, viewH + 140, state.cam);

    const allocCache = new Map();
    const allocatedGroupIds = new Set();
    for (const node of state.geometry.nodes) {
      const alloc = resolveNodeAllocation(node.id, viewState, {
        classStartId,
        ascStartId,
        diffSets,
        showDiff: state.showDiff,
        pendingAdd: state.pendingAdd,
        pendingRemove: state.pendingRemove,
      });
      allocCache.set(node.id, alloc);
      if (alloc.allocated && node.group_id != null) {
        allocatedGroupIds.add(node.group_id);
      }
    }

    if (spritesReady) {
      spriteStore.drawDecorations(ctx, state.cam, state.geometry, allocatedGroupIds, tl, br);
    }

    const canAllocateIds = new Set();
    const activeEdges = [];
    const unallocEdgeColor = spritesReady ? 'rgba(130, 122, 108, 0.48)' : NODE_COLORS.unallocatedEdge;
    const unallocEdgeWidth = spritesReady ? Math.max(1.5, 18 * scale) : Math.max(1.1, 14 * scale);
    ctx.lineCap = 'round';
    for (const edge of state.edgeList) {
      const fromNode = state.nodeById.get(edge.from);
      const toNode = state.nodeById.get(edge.to);
      if (!fromNode || !toNode) continue;

      const aFrom = allocCache.get(fromNode.id);
      const aTo = allocCache.get(toNode.id);
      if (aFrom?.allocated && !aTo?.allocated) canAllocateIds.add(toNode.id);
      else if (aTo?.allocated && !aFrom?.allocated) canAllocateIds.add(fromNode.id);

      const minX = Math.min(fromNode.x, toNode.x);
      const maxX = Math.max(fromNode.x, toNode.x);
      const minY = Math.min(fromNode.y, toNode.y);
      const maxY = Math.max(fromNode.y, toNode.y);
      if (maxX < tl.x - 400 || minX > br.x + 400 || maxY < tl.y - 400 || minY > br.y + 400) {
        continue;
      }

      if (Boolean(fromNode.ascendancy_id) !== Boolean(toNode.ascendancy_id)) {
        continue;
      }

      const bothAlloc = aFrom?.allocated && aTo?.allocated;
      const anyDiff = aFrom?.diffState || aTo?.diffState;

      if (bothAlloc || (state.showDiff && anyDiff)) {
        activeEdges.push({ edge, fromNode, toNode, aFrom, aTo });
        continue;
      }

      drawEdgePath(fromNode, toNode, edge, unallocEdgeColor, unallocEdgeWidth);
    }

    const statusColor = (ws) => (ws === 1 ? NODE_COLORS.ws1 : ws === 2 ? NODE_COLORS.ws2 : ws === 3 ? NODE_COLORS.ws3 : NODE_COLORS.set0);
    for (const item of activeEdges) {
      const { edge, fromNode, toNode, aFrom, aTo } = item;
      let stroke = NODE_COLORS.set0;
      if (aFrom.diffState === 'removed_live' || aTo.diffState === 'removed_live') stroke = NODE_COLORS.diffRespec;
      else if (aFrom.diffState === 'added_planned' || aTo.diffState === 'added_planned') stroke = NODE_COLORS.diffAdd;
      else if (aFrom.previewState === 'preview_add' || aTo.previewState === 'preview_add') stroke = NODE_COLORS.previewAdd;
      else if (aFrom.isAscendancy || aTo.isAscendancy) stroke = NODE_COLORS.ascendancy;
      else stroke = statusColor(Math.max(aFrom.set || 0, aTo.set || 0));
      drawEdgePath(fromNode, toNode, edge, stroke, Math.max(2.4, 28 * scale));
    }

    const labelQueue = [];
    for (const node of state.geometry.nodes) {
      if (node.x < tl.x || node.x > br.x || node.y < tl.y || node.y > br.y) continue;
      const pos = worldToScreen(node.x, node.y, state.cam);
      const spec = getNodeVisualSpec(node.kind);
      const r = Math.max(3.2, spec.radius * scale);
      const alloc = allocCache.get(node.id);
      const isHovered = state.hoveredNodeId === node.id;
      const isSelected = state.selectedNodeId === node.id;
      const isSearchMatch = state.searchMatchedIds.has(node.id);

      const spriteFrameR = Math.max(3.8, resolveNodeSpriteDimensions(node).frameRadius * scale);
      const pulseBaseR = spritesReady ? spriteFrameR * 1.3 : r * 1.85;

      if (isSearchMatch) {
        const pulse = 1 + 0.28 * Math.sin(state.pulsePhase);
        ctx.beginPath();
        ctx.arc(pos.x, pos.y, pulseBaseR * pulse, 0, Math.PI * 2);
        ctx.strokeStyle = 'rgba(253, 224, 71, 0.85)';
        ctx.lineWidth = 2.4;
        ctx.stroke();
      }

      const drewSprite =
        spritesReady &&
        spriteStore.drawSpriteNode(ctx, node, pos.x, pos.y, scale, alloc, {
          isHovered,
          isSelected,
          isSearchMatch,
          canAllocate: canAllocateIds.has(node.id),
          activeAscendancy: state.geometry.ascendancy || '',
        });

      if (!drewSprite) {
        drawVectorFallbackNode(ctx, node, pos.x, pos.y, r, alloc, { isHovered, isSelected });
      }

      const candidate = resolveLabelCandidate(node, alloc, spec, pos, drewSprite ? spriteFrameR + 6 : r + 11, {
        isHovered,
        isSelected,
        isSearchMatch,
      }, scale, drewSprite);
      if (candidate) labelQueue.push(candidate);
    }

    if (labelQueue.length > 0) drawPassiveLabels(labelQueue);
  }

  function resolveLabelCandidate(node, alloc, spec, pos, labelOffset, { isHovered, isSelected, isSearchMatch }, scale, drewSprite) {
    if (!node.name) return null;
    if (node.kind === 'attribute' && !isHovered && !isSearchMatch) return null;
    if (drewSprite && node.kind === 'class_start' && !isHovered && !isSearchMatch) return null;

    const isMajor = node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice' || node.kind === 'choice_option';
    let threshold = spec.showLabelZoom;
    if (alloc.allocated) {
      if (node.kind === 'keystone') threshold = 0.03;
      else if (isMajor || node.kind === 'asc_start') threshold = 0.05;
    } else if (isMajor) threshold = Math.max(spec.showLabelZoom, 0.2);
    else if (node.kind === 'jewel') threshold = Math.max(spec.showLabelZoom, 0.22);
    else if (node.kind === 'keystone') threshold = 0.055;
    else if (node.kind === 'small') threshold = 0.28;

    if (!isHovered && !isSearchMatch && !isSelected && scale < threshold) return null;

    let priority = 10;
    if (isHovered) priority = 100;
    else if (isSearchMatch) priority = 90;
    else if (isSelected) priority = 85;
    else if (alloc.allocated && node.kind === 'keystone') priority = 80;
    else if (alloc.allocated && (isMajor || node.kind === 'asc_start')) priority = 70;
    else if (node.kind === 'keystone') priority = 60;
    else if (alloc.allocated) priority = 50;
    else if (node.kind === 'notable') priority = 30;

    return {
      name: cleanStatText(node.name),
      x: pos.x,
      y: pos.y + labelOffset,
      priority,
      force: isHovered,
      isHovered,
      isSearchMatch,
      highlighted: alloc.allocated || isHovered || isSearchMatch || node.kind === 'keystone',
    };
  }

  function drawPassiveLabels(labelQueue) {
    labelQueue.sort((a, b) => b.priority - a.priority);
    ctx.font = '600 11px system-ui, -apple-system, sans-serif';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    const placed = [];
    const visible = [];
    const boxH = 17;
    for (const lbl of labelQueue) {
      const boxW = ctx.measureText(lbl.name).width + 12;
      const x1 = lbl.x - boxW / 2;
      const y1 = lbl.y;
      const x2 = x1 + boxW;
      const y2 = y1 + boxH;
      if (!lbl.force && placed.some((b) => x1 - 3 < b.x2 && x2 + 3 > b.x1 && y1 - 2 < b.y2 && y2 + 2 > b.y1)) continue;
      placed.push({ x1, y1, x2, y2 });
      visible.push({ ...lbl, x1, y1, boxW, boxH });
    }
    for (let i = visible.length - 1; i >= 0; i -= 1) {
      const lbl = visible[i];
      ctx.beginPath();
      if (ctx.roundRect) ctx.roundRect(lbl.x1, lbl.y1, lbl.boxW, lbl.boxH, 4);
      else ctx.rect(lbl.x1, lbl.y1, lbl.boxW, lbl.boxH);
      ctx.fillStyle = lbl.highlighted ? 'rgba(7, 10, 15, 0.9)' : 'rgba(7, 10, 15, 0.8)';
      ctx.fill();
      ctx.strokeStyle = lbl.isSearchMatch
        ? 'rgba(253, 224, 71, 0.78)'
        : lbl.isHovered ? 'rgba(226, 188, 103, 0.92)' : lbl.highlighted ? 'rgba(226, 188, 103, 0.38)' : 'rgba(138, 153, 179, 0.28)';
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.fillStyle = lbl.isSearchMatch ? '#fef08a' : lbl.isHovered ? '#fff6db' : lbl.highlighted ? '#f3e7c9' : '#b6c2d6';
      ctx.fillText(lbl.name, lbl.x, lbl.y1 + lbl.boxH / 2 + 0.5);
    }
  }

  function drawEdgePath(fromNode, toNode, edge, strokeStyle, lineWidth) {
    const arc = computeOrbitArcGeometry(fromNode, toNode, edge);
    ctx.beginPath();
    if (arc.type === 'arc') {
      const center = worldToScreen(arc.cx, arc.cy, state.cam);
      const rScreen = arc.radius * state.cam.scale;
      ctx.arc(center.x, center.y, rScreen, arc.startAngle, arc.endAngle, arc.anticlockwise);
    } else {
      const p1 = worldToScreen(fromNode.x, fromNode.y, state.cam);
      const p2 = worldToScreen(toNode.x, toNode.y, state.cam);
      ctx.moveTo(p1.x, p1.y);
      ctx.lineTo(p2.x, p2.y);
    }
    ctx.strokeStyle = strokeStyle;
    ctx.lineWidth = lineWidth;
    ctx.stroke();
  }

  function renderTooltip(node, sx, sy) {
    if (!node) {
      tooltipEl.classList.add('hidden');
      return;
    }
    const viewState = getActiveViewState();
    const diffSets = getDiffSets();
    const alloc = resolveNodeAllocation(node.id, viewState, {
      classStartId: state.geometry?.class_start_node_id,
      ascStartId: state.geometry?.ascendancy_start_node_id,
      diffSets,
      showDiff: state.showDiff,
      pendingAdd: state.pendingAdd,
      pendingRemove: state.pendingRemove,
    });

    const cov = formatVerdictBadge(node.coverage || 'full');
    const spec = getNodeVisualSpec(node.kind);
    const statsHtml = (node.stats || []).length
      ? `<ul class="tt-stats">${node.stats.map((s) => `<li>${escapeHtml(cleanStatText(s))}</li>`).join('')}</ul>`
      : '<div class="tt-muted">No passive stat modifiers</div>';

    const constraints = formatUnlockConstraints(node.unlock_constraints, state.nodeById);
    const constraintsHtml = constraints.length
      ? `<div class="tt-section tt-warn"><strong>Unlock Gate:</strong> ${constraints.map(escapeHtml).join(' · ')}</div>`
      : '';

    const anoints = formatAnointRecipe(node.anoint_recipe);
    const anointHtml = anoints.length
      ? `<div class="tt-section tt-amber"><strong>Anoint Recipe:</strong> ${anoints.map(escapeHtml).join(' + ')}</div>`
      : '';

    const variants = Array.isArray(node.variant_effects) ? node.variant_effects : [];
    const variantHtml = variants.length
      ? `<div class="tt-section"><strong>Variant Effects:</strong> ${variants.map((v) => escapeHtml(v.name || `#${v.effect_id}`)).join(', ')}</div>`
      : '';

    let statusBadge = '';
    if (alloc.isAnointed) statusBadge += `<span class="badge badge-warn">Anointed</span>`;
    if (alloc.isAscendancy) statusBadge += `<span class="badge badge-gold">Ascendancy</span>`;
    else if (alloc.set === 0) statusBadge += `<span class="badge badge-gold">Set 0</span>`;
    else if (alloc.set === 1) statusBadge += `<span class="badge badge-crimson">WS 1</span>`;
    else if (alloc.set === 2) statusBadge += `<span class="badge badge-cyan">WS 2</span>`;
    else if (alloc.set === 3) statusBadge += `<span class="badge badge-violet">WS 3</span>`;
    if (alloc.attributeChoice) {
      statusBadge += `<span class="badge badge-neutral">${escapeHtml(alloc.attributeChoice.toUpperCase())}</span>`;
    }
    if (alloc.diffState === 'added_planned') {
      statusBadge += `<span class="badge badge-good">Next (Planned)</span>`;
    } else if (alloc.diffState === 'removed_live') {
      statusBadge += `<span class="badge badge-bad">To Respec (Live)</span>`;
    }
    if (alloc.previewState === 'preview_add') {
      statusBadge += `<span class="badge badge-good">+Preview</span>`;
    } else if (alloc.previewState === 'preview_remove') {
      statusBadge += `<span class="badge badge-bad">-Preview</span>`;
    }

    const previewHint = state.previewMode
      ? `<div class="tt-hint">${alloc.allocated ? 'Click to stage removal' : 'Click to stage allocation'}</div>`
      : '';

    const metaFooter = `<div class="tt-meta-footer mono">#${node.id}${node.string_id ? ` · ${escapeHtml(node.string_id)}` : ''}</div>`;

    tooltipEl.innerHTML = `
      <div class="tt-header">
        <div class="tt-heading">
          <div class="tt-title">${escapeHtml(node.name || `Node #${node.id}`)}</div>
          <div class="tt-sub">${escapeHtml(spec.label)}</div>
        </div>
        <span class="badge badge-${cov.tone} tt-cov-badge" title="PoB2 model coverage">PoB2: ${cov.text}</span>
      </div>
      ${statusBadge ? `<div class="tt-badges">${statusBadge}</div>` : ''}
      ${statsHtml}
      ${constraintsHtml}
      ${anointHtml}
      ${variantHtml}
      ${previewHint}
      ${metaFooter}
    `;
    tooltipEl.classList.remove('hidden');

    const stageRect = stage.getBoundingClientRect();
    const ttRect = tooltipEl.getBoundingClientRect();
    let left = sx + 16;
    let top = sy + 16;
    if (left + ttRect.width > stageRect.width - 12) {
      left = Math.max(12, sx - ttRect.width - 16);
    }
    if (top + ttRect.height > stageRect.height - 12) {
      top = Math.max(12, sy - ttRect.height - 16);
    }
    tooltipEl.style.left = `${left}px`;
    tooltipEl.style.top = `${top}px`;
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

    const ev = state.previewEval;
    const d = ev?.deltas || {};
    const legalTone = ev ? (ev.legal ? 'good' : 'bad') : 'neutral';
    const legalText = state.previewLoading ? 'EVALUATING...' : ev ? (ev.legal ? 'LEGAL' : 'ILLEGAL') : 'PENDING';

    const violationsHtml =
      ev?.violations?.length
        ? `<ul class="preview-violations">${ev.violations.map((v) => `<li><code>${escapeHtml(v.code)}</code>: ${escapeHtml(v.message)}</li>`).join('')}</ul>`
        : state.previewError
          ? `<div class="preview-err">${escapeHtml(state.previewError)}</div>`
          : '';

    previewHud.innerHTML = `
      <div class="preview-hud-header">
        <div class="preview-hud-title">
          <span class="badge badge-${legalTone}">${legalText}</span>
          <span>+${state.pendingAdd.size} / -${state.pendingRemove.size} nodes</span>
          <span class="mono">(${ev?.points_delta >= 0 ? '+' : ''}${ev?.points_delta ?? state.pendingAdd.size - state.pendingRemove.size} pts)</span>
        </div>
        <div class="preview-hud-actions">
          <button type="button" class="btn btn-xs btn-primary" data-action="apply-preview" ${state.previewLoading || (ev && !ev.legal) ? 'disabled' : ''}>Apply &amp; Save</button>
          <button type="button" class="btn btn-xs" data-action="clear-preview">Clear Preview</button>
        </div>
      </div>
      ${ev ? `
        <div class="preview-deltas mono">
          <div class="delta-chip"><span>DPS</span><strong class="${(d.full_dps || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.full_dps, d.full_dps_pct)}</strong></div>
          <div class="delta-chip"><span>EHP</span><strong class="${(d.total_ehp || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.total_ehp, d.total_ehp_pct)}</strong></div>
          <div class="delta-chip"><span>Phys Max</span><strong>${formatSignedDelta(d.phys_max_hit)}</strong></div>
          <div class="delta-chip"><span>Life / ES</span><strong>${formatSignedDelta(d.life)} / ${formatSignedDelta(d.energy_shield)}</strong></div>
          <div class="delta-chip"><span>Spirit / Mana</span><strong>${formatSignedDelta(d.spirit_unreserved)} / ${formatSignedDelta(d.mana_unreserved)}</strong></div>
        </div>
      ` : ''}
      ${violationsHtml}
    `;
    previewHud.classList.remove('hidden');

    previewHud.querySelector('[data-action="clear-preview"]')?.addEventListener('click', clearPreview);
    previewHud.querySelector('[data-action="apply-preview"]')?.addEventListener('click', applyAndSavePreview);
  }

  async function triggerPreviewEval() {
    if (isOffline || !onPreviewEvaluate) return;
    if (state.pendingAdd.size === 0 && state.pendingRemove.size === 0) {
      state.previewEval = null;
      state.previewError = null;
      renderPreviewHud();
      scheduleDraw();
      return;
    }
    state.previewLoading = true;
    state.previewError = null;
    renderPreviewHud();
    try {
      const req = buildEvalPreviewRequest(
        state.pendingAdd,
        state.pendingRemove,
        state.scrubbedMilestone || state.overview?.milestone
      );
      state.previewEval = await onPreviewEvaluate(req);
    } catch (err) {
      state.previewError = err.message || 'Preview evaluation failed';
    } finally {
      state.previewLoading = false;
      renderPreviewHud();
      scheduleDraw();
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
        state.scrubbedMilestone || state.overview?.milestone
      );
      await onTreeSave(payload);
      state.pendingAdd.clear();
      state.pendingRemove.clear();
      state.previewEval = null;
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
    state.pendingAdd.clear();
    state.pendingRemove.clear();
    state.previewEval = null;
    state.previewError = null;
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
    const viewState = getActiveViewState();
    const alloc = resolveNodeAllocation(id, viewState, {
      classStartId: state.geometry?.class_start_node_id,
      ascStartId: state.geometry?.ascendancy_start_node_id,
    });

    if (state.pendingAdd.has(id)) {
      state.pendingAdd.delete(id);
    } else if (state.pendingRemove.has(id)) {
      state.pendingRemove.delete(id);
    } else if (alloc.baseAllocated) {
      state.pendingRemove.add(id);
    } else {
      let ws = Number(selectPreviewWs.value || 0);
      if (node.kind === 'keystone' || node.kind === 'jewel' || node.ascendancy_id) {
        ws = 0;
      }
      const entry = { id, weapon_set: ws };
      if (node.kind === 'attribute') {
        entry.attribute = selectPreviewAttr.value || 'int';
      }
      state.pendingAdd.set(id, entry);
    }
    triggerPreviewEval();
    scheduleDraw();
  }

  function selectMilestone(milestone) {
    if (!milestone) return;
    state.scrubbedMilestone = milestone;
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
    scrubberMeta.textContent = `${MILESTONE_LABELS[view.milestone] || view.milestone} · Lv ${view.level} · ${view.pointCount} pts`;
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

    scrubberTicks.innerHTML = staged
      .map((m, i) => `<button type="button" class="tick-btn ${i === idx ? 'active' : ''}" data-tick-idx="${i}">${escapeHtml(MILESTONE_LABELS[m.milestone] || m.milestone)}</button>`)
      .join('');

    scrubberTicks.querySelectorAll('.tick-btn').forEach((btn) => {
      btn.addEventListener('click', () => selectMilestone(staged[Number(btn.dataset.tickIdx)]?.milestone));
    });
  }

  scrubberRange.addEventListener('input', () => {
    const staged = state.overview?.staged_milestones || [];
    selectMilestone(staged[Number(scrubberRange.value)]?.milestone);
  });

  btnLoadMilestoneEval.addEventListener('click', () => {
    if (state.scrubbedMilestone && onSelectMilestoneOverview) onSelectMilestoneOverview(state.scrubbedMilestone);
  });

  function updateSearch() {
    state.searchQuery = searchInput.value;
    const { matchedIds, results } = filterTreeNodes(state.geometry?.nodes || [], state.searchQuery, 20);
    state.searchMatchedIds = matchedIds;
    state.searchResults = results;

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
        searchResultsEl.querySelectorAll('[data-jump-id]').forEach((btn) => {
          btn.addEventListener('click', () => {
            const target = state.nodeById.get(Number(btn.dataset.jumpId));
            if (!target) return;
            state.selectedNodeId = target.id;
            animateCameraTo({ x: target.x, y: target.y, scale: Math.max(state.cam.scale, 0.16) });
            renderTooltip(target, state.cam.viewW / 2, state.cam.viewH / 2);
            searchResultsEl.classList.add('hidden');
          });
        });
      }
      searchResultsEl.classList.remove('hidden');
    }
    scheduleDraw();
  }

  searchInput.addEventListener('input', updateSearch);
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
      const rect = canvas.getBoundingClientRect();
      state.animTarget = null;
      state.cam = zoomCameraAtPoint(state.cam, e.clientX - rect.left, e.clientY - rect.top, e.deltaY < 0 ? 1.16 : 1 / 1.16);
      scheduleDraw();
    },
    { passive: false }
  );

  canvas.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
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
    if (!state.geometry) return null;
    const world = screenToWorld(sx, sy, state.cam);
    return spriteStore.hasCoreReady()
      ? hitTestSpriteNode(state.geometry.nodes, world.x, world.y, state.cam.scale, true)
      : hitTestNode(state.geometry.nodes, world.x, world.y, state.cam.scale);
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

  window.addEventListener('mousemove', (e) => {
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    state.lastMouseX = sx;
    state.lastMouseY = sy;

    if (state.isDragging) {
      const dx = e.clientX - state.dragStartX;
      const dy = e.clientY - state.dragStartY;
      if (Math.hypot(dx, dy) > 4) state.dragMoved = true;
      state.cam.x = state.camStartX - dx / state.cam.scale;
      state.cam.y = state.camStartY - dy / state.cam.scale;
      tooltipEl.classList.add('hidden');
      scheduleDraw();
      return;
    }

    if (sx < 0 || sy < 0 || sx > rect.width || sy > rect.height) {
      if (state.hoveredNodeId !== null) {
        state.hoveredNodeId = null;
        renderTooltip(null);
        scheduleDraw();
      }
      return;
    }

    const hit = hitTestAtScreen(sx, sy);
    const nextHoverId = hit ? hit.id : null;
    if (nextHoverId !== state.hoveredNodeId) {
      state.hoveredNodeId = nextHoverId;
      scheduleDraw();
    }
    canvas.style.cursor = hit ? 'pointer' : 'grab';
    renderTooltip(hit, sx, sy);
  });

  window.addEventListener('mouseup', (e) => {
    if (!state.isDragging) return;
    state.isDragging = false;
    stage.classList.remove('dragging');
    if (!state.dragMoved) {
      const rect = canvas.getBoundingClientRect();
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
    const ascNodes = state.geometry.nodes.filter((n) =>
      activeAsc
        ? n.ascendancy_id === activeAsc || n.id === state.geometry.ascendancy_start_node_id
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
    scheduleDraw();
  });
  btnTogglePreview.addEventListener('click', () => {
    if (btnTogglePreview.getAttribute('aria-disabled') === 'true') return;
    togglePreviewMode();
  });

  return {
    setData({ geometry, overview, preserveCamera = false } = {}) {
      state.geometry = geometry || null;
      state.overview = overview || null;
      state.nodeById.clear();
      if (geometry?.nodes) {
        for (const n of geometry.nodes) state.nodeById.set(n.id, n);
      }
      state.edgeList = geometry?.edges || [];
      state.bounds = geometry?.bounds || computeTreeBounds(geometry?.nodes || []);
      state.scrubbedMilestone = null;
      if (geometry) {
        spriteStore.ensureForGeometry(geometry);
      }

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

      if (!preserveCamera && geometry?.nodes?.length) {
        const allocNodes = collectAllocatedNodes(geometry, getActiveViewState(), false);
        const initBounds = allocNodes.length > 2 ? computeTreeBounds(allocNodes) : state.bounds;
        state.cam = fitBoundsCamera(initBounds, state.cam.viewW, state.cam.viewH, 80);
      }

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

    destroy() {
      resizeObs.disconnect();
      if (state.rafId !== null) cancelAnimationFrame(state.rafId);
      if (state.resizeRafId !== null) cancelAnimationFrame(state.resizeRafId);
    },
  };
}
