/**
 * Interactive 60fps HiDPI HTML5 Canvas Passive Skill Tree Controller.
 * Implements curved orbital arcs, distinct §6.13 node glyphs, weapon-set & anoint coloring,
 * live-vs-planned diff overlays, leveling milestone scrubbing, live node search,
 * rich hover tooltips, and interactive What-If preview staging.
 */

import {
  MILESTONE_LABELS,
  NODE_COLORS,
  buildEffectiveTreePayload,
  buildEvalPreviewRequest,
  cleanStatText,
  computeLivePlannedDiff,
  computeOrbitArcGeometry,
  computeTreeBounds,
  escapeHtml,
  filterTreeNodes,
  fitBoundsCamera,
  formatAnointRecipe,
  formatInteger,
  formatSignedDelta,
  formatUnlockConstraints,
  formatVerdictBadge,
  getMilestoneViewState,
  getNodeVisualSpec,
  hitTestNode,
  resolveNodeAllocation,
  screenToWorld,
  worldToScreen,
  zoomCameraAtPoint,
} from './core.js';

export function mountSkillTreeCanvas(container, {
  isOffline = false,
  onPreviewEvaluate = null,
  onTreeSave = null,
  onSelectMilestoneOverview = null,
} = {}) {
  container.innerHTML = `
    <div class="tree-stage">
      <canvas class="tree-canvas" aria-label="Interactive PoE 2 Passive Skill Tree"></canvas>

      <div class="tree-toolbar" role="toolbar" aria-label="Skill tree controls">
        <button type="button" class="btn btn-sm" data-action="center-start" title="Center on Class Start (0)">Center Start</button>
        <button type="button" class="btn btn-sm" data-action="fit-allocated" title="Fit Allocated Nodes (F)">Fit Allocated</button>
        <button type="button" class="btn btn-sm" data-action="zoom-asc" title="Zoom to Ascendancy Tree">Zoom Ascendancy</button>
        <button type="button" class="btn btn-sm" data-action="toggle-diff" aria-pressed="false" title="Highlight Live vs Planned Tree Differences">Live vs Planned Diff</button>
        <button type="button" class="btn btn-sm" data-action="toggle-preview" aria-pressed="false" title="Toggle Interactive What-If Preview Mode">What-If Preview</button>
        <button type="button" class="btn btn-sm" data-action="reset-view" title="Fit Entire Loaded Tree">Reset</button>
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

      <div class="tree-search-box">
        <div class="search-input-wrap">
          <input type="search" class="input input-sm" data-tree-search placeholder="Search passive name or stat..." aria-label="Search skill tree nodes" />
          <span class="search-count" data-search-count></span>
        </div>
        <div class="search-results hidden" data-search-results role="listbox"></div>
      </div>

      <div class="tree-legend" data-tree-legend>
        <div class="legend-title">Allocation Legend</div>
        <div class="legend-items">
          <span><i class="dot" style="background:${NODE_COLORS.set0}"></i>Set 0</span>
          <span><i class="dot" style="background:${NODE_COLORS.ws1}"></i>WS 1</span>
          <span><i class="dot" style="background:${NODE_COLORS.ws2}"></i>WS 2</span>
          <span><i class="dot" style="background:${NODE_COLORS.ws3}"></i>WS 3</span>
          <span><i class="dot" style="background:${NODE_COLORS.anointed}"></i>Anointed</span>
          <span><i class="dot" style="background:${NODE_COLORS.diffAdd}"></i>Next (Planned)</span>
          <span><i class="dot" style="background:${NODE_COLORS.diffRespec}"></i>Respec (Live)</span>
        </div>
      </div>

      <div class="milestone-scrubber hidden" data-milestone-scrubber>
        <div class="scrubber-header">
          <span class="scrubber-label">Leveling Milestone</span>
          <span class="scrubber-meta" data-scrubber-meta>Endgame · Lv 92 · 0 pts</span>
          <button type="button" class="btn btn-xs hidden" data-action="load-milestone-overview" title="Reload full PoB2 eval & audit for this milestone">Eval Milestone</button>
        </div>
        <input type="range" min="0" max="0" step="1" value="0" data-milestone-range aria-label="Leveling milestone scrubber" />
        <div class="scrubber-ticks" data-scrubber-ticks></div>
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

  if (isOffline) {
    btnTogglePreview.disabled = true;
    btnTogglePreview.title = 'What-If Preview is disabled in Offline Snapshot mode';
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
    pulsePhase: 0,
  };

  function resizeCanvas() {
    const rect = stage.getBoundingClientRect();
    const w = Math.max(300, Math.floor(rect.width));
    const h = Math.max(300, Math.floor(rect.height));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.floor(w * dpr);
    canvas.height = Math.floor(h * dpr);
    canvas.style.width = `${w}px`;
    canvas.style.height = `${h}px`;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    state.cam.viewW = w;
    state.cam.viewH = h;
    scheduleDraw();
  }

  const resizeObs = new ResizeObserver(resizeCanvas);
  resizeObs.observe(stage);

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

      if (state.searchMatchedIds.size > 0 || state.pendingAdd.size > 0 || state.pendingRemove.size > 0) {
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
    state.animTarget = {
      x: targetCam.x,
      y: targetCam.y,
      scale: targetCam.scale,
    };
    scheduleDraw();
  }

  function getActiveViewState() {
    return getMilestoneViewState(state.overview, state.scrubbedMilestone);
  }

  function getDiffSets() {
    return computeLivePlannedDiff(state.overview?.live_tree_diff);
  }

  function drawNodeShape(node, sx, sy, r, fill, stroke, lineWidth, allocInfo) {
    ctx.save();
    ctx.beginPath();
    const shape = getNodeVisualSpec(node.kind).shape;
    if (shape === 'diamond' || shape === 'diamond_small' || shape === 'socket') {
      ctx.moveTo(sx, sy - r);
      ctx.lineTo(sx + r, sy);
      ctx.lineTo(sx, sy + r);
      ctx.lineTo(sx - r, sy);
      ctx.closePath();
    } else if (shape === 'octagon' || shape === 'prism' || shape === 'crest' || shape === 'asc_crest') {
      const sides = shape === 'crest' ? 8 : shape === 'asc_crest' ? 6 : 8;
      for (let i = 0; i < sides; i++) {
        const a = (i * Math.PI * 2) / sides - Math.PI / sides;
        const px = sx + Math.cos(a) * r;
        const py = sy + Math.sin(a) * r;
        if (i === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.closePath();
    } else if (shape === 'hex') {
      for (let i = 0; i < 6; i++) {
        const a = (i * Math.PI * 2) / 6 - Math.PI / 6;
        const px = sx + Math.cos(a) * r;
        const py = sy + Math.sin(a) * r;
        if (i === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.closePath();
    } else if (shape === 'star') {
      for (let i = 0; i < 10; i++) {
        const a = (i * Math.PI) / 5 - Math.PI / 2;
        const rad = i % 2 === 0 ? r : r * 0.56;
        const px = sx + Math.cos(a) * rad;
        const py = sy + Math.sin(a) * rad;
        if (i === 0) ctx.moveTo(px, py);
        else ctx.lineTo(px, py);
      }
      ctx.closePath();
    } else {
      ctx.arc(sx, sy, r, 0, Math.PI * 2);
    }

    ctx.fillStyle = fill;
    ctx.fill();
    ctx.lineWidth = lineWidth;
    ctx.strokeStyle = stroke;
    ctx.stroke();

    // Inner details by node kind
    if (node.kind === 'jewel') {
      ctx.beginPath();
      ctx.arc(sx, sy, r * 0.42, 0, Math.PI * 2);
      ctx.fillStyle = allocInfo.allocated ? '#38bdf8' : '#253146';
      ctx.fill();
    } else if (node.kind === 'attribute') {
      const badgeColor =
        allocInfo.attributeChoice === 'str'
          ? NODE_COLORS.attrStr
          : allocInfo.attributeChoice === 'dex'
            ? NODE_COLORS.attrDex
            : allocInfo.attributeChoice === 'int'
              ? NODE_COLORS.attrInt
              : '#64748b';
      ctx.beginPath();
      ctx.arc(sx, sy, Math.max(2, r * 0.44), 0, Math.PI * 2);
      ctx.fillStyle = badgeColor;
      ctx.fill();
    } else if (node.kind === 'variant') {
      ctx.beginPath();
      ctx.moveTo(sx - r * 0.4, sy);
      ctx.lineTo(sx + r * 0.4, sy);
      ctx.strokeStyle = '#c084fc';
      ctx.lineWidth = Math.max(1, r * 0.16);
      ctx.stroke();
    } else if (node.kind === 'keystone' && allocInfo.allocated) {
      ctx.beginPath();
      ctx.arc(sx, sy, r * 0.35, 0, Math.PI * 2);
      ctx.fillStyle = stroke;
      ctx.fill();
    }

    ctx.restore();
  }

  function draw() {
    const { viewW, viewH, scale } = state.cam;
    ctx.clearRect(0, 0, viewW, viewH);

    // Dark obsidian radial backdrop
    const bg = ctx.createRadialGradient(viewW * 0.5, viewH * 0.45, 40, viewW * 0.5, viewH * 0.5, Math.max(viewW, viewH) * 0.8);
    bg.addColorStop(0, '#121824');
    bg.addColorStop(1, '#080b10');
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, viewW, viewH);

    if (!state.geometry || !state.geometry.nodes?.length) {
      ctx.fillStyle = '#7c8aa5';
      ctx.font = '500 14px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText('No passive tree geometry loaded', viewW / 2, viewH / 2);
      return;
    }

    const viewState = getActiveViewState();
    const diffSets = getDiffSets();
    const classStartId = state.geometry.class_start_node_id;
    const ascStartId = state.geometry.ascendancy_start_node_id;

    // Viewport world culling bounds with generous margin for curved arcs
    const tl = screenToWorld(-140, -140, state.cam);
    const br = screenToWorld(viewW + 140, viewH + 140, state.cam);

    const allocCache = new Map();
    for (const node of state.geometry.nodes) {
      allocCache.set(
        node.id,
        resolveNodeAllocation(node.id, viewState, {
          classStartId,
          ascStartId,
          diffSets,
          showDiff: state.showDiff,
          pendingAdd: state.pendingAdd,
          pendingRemove: state.pendingRemove,
        })
      );
    }

    // 1. Edges pass (unallocated first, then highlighted/allocated on top)
    const activeEdges = [];
    ctx.lineCap = 'round';
    for (const edge of state.edgeList) {
      const fromNode = state.nodeById.get(edge.from);
      const toNode = state.nodeById.get(edge.to);
      if (!fromNode || !toNode) continue;

      const minX = Math.min(fromNode.x, toNode.x);
      const maxX = Math.max(fromNode.x, toNode.x);
      const minY = Math.min(fromNode.y, toNode.y);
      const maxY = Math.max(fromNode.y, toNode.y);
      if (maxX < tl.x - 400 || minX > br.x + 400 || maxY < tl.y - 400 || minY > br.y + 400) {
        continue;
      }

      const aFrom = allocCache.get(fromNode.id);
      const aTo = allocCache.get(toNode.id);
      const bothAlloc = aFrom?.allocated && aTo?.allocated;
      const anyDiff = aFrom?.diffState || aTo?.diffState;

      if (bothAlloc || (state.showDiff && anyDiff)) {
        activeEdges.push({ edge, fromNode, toNode, aFrom, aTo });
        continue;
      }

      drawEdgePath(fromNode, toNode, edge, NODE_COLORS.unallocatedEdge, Math.max(1.1, 14 * scale));
    }

    for (const item of activeEdges) {
      const { edge, fromNode, toNode, aFrom, aTo } = item;
      let stroke = NODE_COLORS.set0;
      if (aFrom.diffState === 'removed_live' || aTo.diffState === 'removed_live') {
        stroke = NODE_COLORS.diffRespec;
      } else if (aFrom.diffState === 'added_planned' || aTo.diffState === 'added_planned') {
        stroke = NODE_COLORS.diffAdd;
      } else if (aFrom.previewState === 'preview_add' || aTo.previewState === 'preview_add') {
        stroke = NODE_COLORS.previewAdd;
      } else if (aFrom.isAscendancy || aTo.isAscendancy) {
        stroke = NODE_COLORS.ascendancy;
      } else {
        const ws = Math.max(aFrom.set || 0, aTo.set || 0);
        stroke =
          ws === 1
            ? NODE_COLORS.ws1
            : ws === 2
              ? NODE_COLORS.ws2
              : ws === 3
                ? NODE_COLORS.ws3
                : NODE_COLORS.set0;
      }
      drawEdgePath(fromNode, toNode, edge, stroke, Math.max(2.2, 26 * scale));
    }

    // 2. Nodes pass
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

      // Search highlight pulse ring
      if (isSearchMatch) {
        const pulse = 1 + 0.28 * Math.sin(state.pulsePhase);
        ctx.beginPath();
        ctx.arc(pos.x, pos.y, r * 1.85 * pulse, 0, Math.PI * 2);
        ctx.strokeStyle = 'rgba(253, 224, 71, 0.85)';
        ctx.lineWidth = 2.4;
        ctx.stroke();
      }

      // Anointed amber halo
      if (alloc.isAnointed) {
        ctx.beginPath();
        ctx.arc(pos.x, pos.y, r * 1.5, 0, Math.PI * 2);
        ctx.strokeStyle = NODE_COLORS.anointed;
        ctx.lineWidth = Math.max(2, r * 0.25);
        ctx.stroke();
      }

      // Diff / preview ring
      if (alloc.diffState || alloc.previewState) {
        ctx.beginPath();
        ctx.arc(pos.x, pos.y, r * 1.45, 0, Math.PI * 2);
        ctx.strokeStyle = alloc.color;
        ctx.lineWidth = 2;
        ctx.setLineDash(alloc.previewState ? [4, 3] : []);
        ctx.stroke();
        ctx.setLineDash([]);
      }

      if (isHovered || isSelected) {
        ctx.beginPath();
        ctx.arc(pos.x, pos.y, r * 1.65, 0, Math.PI * 2);
        ctx.strokeStyle = isSelected ? '#f8fafc' : 'rgba(248, 250, 252, 0.65)';
        ctx.lineWidth = 1.8;
        ctx.stroke();
      }

      const fill = alloc.allocated
        ? '#1d2433'
        : node.kind === 'keystone' || node.kind === 'notable'
          ? '#161d2b'
          : NODE_COLORS.unallocatedFill;
      const stroke = alloc.allocated || alloc.diffState || alloc.previewState ? alloc.color : NODE_COLORS.unallocatedStroke;
      const lw = alloc.allocated ? Math.max(2, r * 0.24) : Math.max(1.2, r * 0.14);

      drawNodeShape(node, pos.x, pos.y, r, fill, stroke, lw, alloc);

      if ((scale >= spec.showLabelZoom || isHovered || isSearchMatch) && node.name && node.kind !== 'attribute') {
        labelQueue.push({ name: node.name, x: pos.x, y: pos.y + r + 11, highlighted: alloc.allocated || isHovered || isSearchMatch });
      }
    }

    // 3. Crisp readable node labels
    if (labelQueue.length > 0) {
      ctx.font = '600 11px system-ui, -apple-system, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      for (const lbl of labelQueue) {
        ctx.fillStyle = 'rgba(8, 11, 16, 0.84)';
        ctx.fillText(lbl.name, lbl.x + 1, lbl.y + 1);
        ctx.fillStyle = lbl.highlighted ? '#f3e7c9' : '#9aa8c2';
        ctx.fillText(lbl.name, lbl.x, lbl.y);
      }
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

    tooltipEl.innerHTML = `
      <div class="tt-header">
        <div>
          <div class="tt-title">${escapeHtml(node.name || `Node #${node.id}`)}</div>
          <div class="tt-sub">${escapeHtml(spec.label)} · #${node.id} · <code>${escapeHtml(node.string_id || '')}</code></div>
        </div>
        <span class="badge badge-${cov.tone}" title="PoB2 model coverage">PoB2: ${cov.text}</span>
      </div>
      ${statusBadge ? `<div class="tt-badges">${statusBadge}</div>` : ''}
      ${statsHtml}
      ${constraintsHtml}
      ${anointHtml}
      ${variantHtml}
      ${previewHint}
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
    const legalText = state.previewLoading
      ? 'EVALUATING...'
      : ev
        ? ev.legal
          ? 'LEGAL'
          : 'ILLEGAL'
        : 'PENDING';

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
    if (!state.previewMode) {
      clearPreview();
    } else {
      renderPreviewHud();
    }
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

  function renderMilestoneScrubber() {
    const staged = Array.isArray(state.overview?.staged_milestones) ? state.overview.staged_milestones : [];
    if (staged.length === 0) {
      scrubberEl.classList.add('hidden');
      return;
    }
    scrubberEl.classList.remove('hidden');
    scrubberRange.max = String(staged.length - 1);
    const activeName = state.scrubbedMilestone || state.overview?.milestone || staged[staged.length - 1].milestone;
    let idx = staged.findIndex((m) => m.milestone === activeName);
    if (idx < 0) idx = staged.length - 1;
    scrubberRange.value = String(idx);

    const view = getActiveViewState();
    const label = MILESTONE_LABELS[view.milestone] || view.milestone;
    scrubberMeta.textContent = `${label} · Lv ${view.level} · ${view.pointCount} pts`;
    btnLoadMilestoneEval.classList.toggle('hidden', isOffline || !view.isScrubbed || !onSelectMilestoneOverview);

    scrubberTicks.innerHTML = staged
      .map((m, i) => {
        const active = i === idx ? 'active' : '';
        return `<button type="button" class="tick-btn ${active}" data-tick-idx="${i}">${escapeHtml(MILESTONE_LABELS[m.milestone] || m.milestone)}</button>`;
      })
      .join('');

    scrubberTicks.querySelectorAll('.tick-btn').forEach((btn) => {
      btn.addEventListener('click', () => {
        const i = Number(btn.dataset.tickIdx);
        const item = staged[i];
        if (item) {
          state.scrubbedMilestone = item.milestone;
          renderMilestoneScrubber();
          scheduleDraw();
        }
      });
    });
  }

  scrubberRange.addEventListener('input', () => {
    const staged = state.overview?.staged_milestones || [];
    const idx = Number(scrubberRange.value);
    if (staged[idx]) {
      state.scrubbedMilestone = staged[idx].milestone;
      renderMilestoneScrubber();
      scheduleDraw();
    }
  });

  btnLoadMilestoneEval.addEventListener('click', () => {
    if (state.scrubbedMilestone && onSelectMilestoneOverview) {
      onSelectMilestoneOverview(state.scrubbedMilestone);
    }
  });

  // Search events
  function updateSearch() {
    state.searchQuery = searchInput.value;
    const nodes = state.geometry?.nodes || [];
    const { matchedIds, results } = filterTreeNodes(nodes, state.searchQuery, 20);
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
          .map(
            (n) => `
            <button type="button" class="search-result-item" data-jump-id="${n.id}">
              <span class="sr-name">${escapeHtml(n.name || `#${n.id}`)}</span>
              <span class="sr-meta">${escapeHtml(n.kind)} · #${n.id}</span>
            </button>
          `
          )
          .join('');
        searchResultsEl.querySelectorAll('[data-jump-id]').forEach((btn) => {
          btn.addEventListener('click', () => {
            const target = state.nodeById.get(Number(btn.dataset.jumpId));
            if (target) {
              state.selectedNodeId = target.id;
              animateCameraTo({
                x: target.x,
                y: target.y,
                scale: Math.max(state.cam.scale, 0.16),
              });
              renderTooltip(target, state.cam.viewW / 2, state.cam.viewH / 2);
              searchResultsEl.classList.add('hidden');
            }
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
    if (!e.target.closest?.('.tree-search-box')) {
      searchResultsEl.classList.add('hidden');
    }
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

  // Canvas pointer & wheel interactions
  canvas.addEventListener(
    'wheel',
    (e) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const factor = e.deltaY < 0 ? 1.16 : 1 / 1.16;
      state.animTarget = null;
      state.cam = zoomCameraAtPoint(state.cam, sx, sy, factor);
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

    const world = screenToWorld(sx, sy, state.cam);
    const hit = state.geometry ? hitTestNode(state.geometry.nodes, world.x, world.y, state.cam.scale) : null;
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
      if (sx >= 0 && sy >= 0 && sx <= rect.width && sy <= rect.height && state.geometry) {
        const world = screenToWorld(sx, sy, state.cam);
        const hit = hitTestNode(state.geometry.nodes, world.x, world.y, state.cam.scale);
        handleNodeClick(hit);
      }
    }
  });

  // Camera toolbar helpers
  function centerOnStart() {
    if (!state.geometry) return;
    const startNode = state.nodeById.get(state.geometry.class_start_node_id);
    if (!startNode) return;
    animateCameraTo({ x: startNode.x, y: startNode.y, scale: 0.13 });
  }

  function fitAllocated() {
    if (!state.geometry) return;
    const viewState = getActiveViewState();
    const allocNodes = [];
    for (const n of state.geometry.nodes) {
      if (
        n.id === state.geometry.class_start_node_id ||
        viewState.set0.has(n.id) ||
        viewState.ws1.has(n.id) ||
        viewState.ws2.has(n.id) ||
        viewState.ws3.has(n.id) ||
        viewState.ascendancy.has(n.id)
      ) {
        allocNodes.push(n);
      }
    }
    const bounds = allocNodes.length > 1 ? computeTreeBounds(allocNodes) : state.bounds;
    animateCameraTo(fitBoundsCamera(bounds, state.cam.viewW, state.cam.viewH, 80));
  }

  function zoomAscendancy() {
    if (!state.geometry) return;
    const ascNodes = state.geometry.nodes.filter(
      (n) => n.ascendancy_id || n.id === state.geometry.ascendancy_start_node_id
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
    state.showDiff = !state.showDiff;
    btnToggleDiff.setAttribute('aria-pressed', String(state.showDiff));
    btnToggleDiff.classList.toggle('btn-active', state.showDiff);
    scheduleDraw();
  });
  btnTogglePreview.addEventListener('click', () => togglePreviewMode());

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

      const hasDiff = Boolean(overview?.live_tree_diff);
      btnToggleDiff.disabled = !hasDiff;
      btnToggleDiff.title = hasDiff
        ? 'Highlight Live vs Planned Tree Differences'
        : 'Live snapshot not saved yet for diff comparison';
      if (!hasDiff && state.showDiff) {
        state.showDiff = false;
        btnToggleDiff.setAttribute('aria-pressed', 'false');
        btnToggleDiff.classList.remove('btn-active');
      }

      if (!preserveCamera && geometry?.nodes?.length) {
        const viewState = getActiveViewState();
        const allocNodes = geometry.nodes.filter(
          (n) =>
            n.id === geometry.class_start_node_id ||
            viewState.set0.has(n.id) ||
            viewState.ws1.has(n.id) ||
            viewState.ws2.has(n.id) ||
            viewState.ws3.has(n.id)
        );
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
    },
  };
}
