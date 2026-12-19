import {
  NODE_COLORS,
  cleanStatText,
  computeLivePlannedDiff,
  computeOrbitArcGeometry,
  computeTreeBounds,
  getMilestoneViewState,
  getNodeVisualSpec,
  resolveNodeAllocation,
} from './core.js';
import {
  getNodeFirstMilestoneMap,
  getPreviousMilestoneNodes,
} from './milestones.js';
import {
  filterVisibleAscendancyPlates,
  resolveNodeSpriteDimensions,
} from './tree-sprite-spec.js';

const SPATIAL_KEY_BIAS = 32768;

function spatialCellKey(cx, cy) {
  return ((cx + SPATIAL_KEY_BIAS) << 16) | ((cy + SPATIAL_KEY_BIAS) & 0xffff);
}

export function createNodeSpatialIndex(nodes, cellSize = 256, preparedNodes = null) {
  const cells = new Map();
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  let maxSpriteR = 0;
  let maxVectorR = 0;

  const list = preparedNodes || nodes || [];
  for (let i = 0; i < list.length; i += 1) {
    const item = list[i];
    const node = preparedNodes ? item.node : item;
    const x = node.x;
    const y = node.y;
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;

    const spriteHitR = (preparedNodes ? item.dims.frameRadius : resolveNodeSpriteDimensions(node).frameRadius) * 1.08;
    const vectorHitR = (preparedNodes ? item.spec.radius : getNodeVisualSpec(node.kind).radius) * 1.45;
    if (spriteHitR > maxSpriteR) maxSpriteR = spriteHitR;
    if (vectorHitR > maxVectorR) maxVectorR = vectorHitR;

    const key = spatialCellKey(Math.floor(x / cellSize), Math.floor(y / cellSize));
    let bucket = cells.get(key);
    if (!bucket) {
      bucket = [];
      cells.set(key, bucket);
    }
    bucket.push({ node, x, y, spriteHitR, vectorHitR });
  }

  return { cellSize, cells, minX, maxX, minY, maxY, maxSpriteR, maxVectorR };
}

export function querySpatialVisibleNodes(spatialIndex, minX, minY, maxX, maxY, metaById, out = []) {
  out.length = 0;
  if (!spatialIndex || spatialIndex.cells.size === 0) return out;
  const cs = spatialIndex.cellSize;
  const minCx = Math.floor(Math.max(minX, spatialIndex.minX) / cs);
  const maxCx = Math.floor(Math.min(maxX, spatialIndex.maxX) / cs);
  const minCy = Math.floor(Math.max(minY, spatialIndex.minY) / cs);
  const maxCy = Math.floor(Math.min(maxY, spatialIndex.maxY) / cs);
  for (let cx = minCx; cx <= maxCx; cx += 1) {
    for (let cy = minCy; cy <= maxCy; cy += 1) {
      const bucket = spatialIndex.cells.get(spatialCellKey(cx, cy));
      if (!bucket) continue;
      for (let i = 0; i < bucket.length; i += 1) {
        const entry = bucket[i];
        if (entry.x < minX || entry.x > maxX || entry.y < minY || entry.y > maxY) continue;
        const meta = metaById.get(entry.node.id);
        if (meta) out.push(meta);
      }
    }
  }
  return out;
}

export function querySpatialHitNode(spatialIndex, wx, wy, scale = 0.08, spritesReady = false) {
  if (!spatialIndex || spatialIndex.cells.size === 0) return null;
  if (!Number.isFinite(wx) || !Number.isFinite(wy)) return null;

  const minHitPx = 10 / Math.max(0.01, scale);
  const maxR = Math.max(spritesReady ? spatialIndex.maxSpriteR : spatialIndex.maxVectorR, minHitPx);
  if (
    wx < spatialIndex.minX - maxR ||
    wx > spatialIndex.maxX + maxR ||
    wy < spatialIndex.minY - maxR ||
    wy > spatialIndex.maxY + maxR
  ) {
    return null;
  }

  const cs = spatialIndex.cellSize;
  const minCx = Math.floor((wx - maxR) / cs);
  const maxCx = Math.floor((wx + maxR) / cs);
  const minCy = Math.floor((wy - maxR) / cs);
  const maxCy = Math.floor((wy + maxR) / cs);

  let best = null;
  let bestDistSq = Infinity;

  for (let cx = minCx; cx <= maxCx; cx += 1) {
    for (let cy = minCy; cy <= maxCy; cy += 1) {
      const bucket = spatialIndex.cells.get(spatialCellKey(cx, cy));
      if (!bucket) continue;
      for (let i = 0; i < bucket.length; i += 1) {
        const entry = bucket[i];
        const baseR = spritesReady ? entry.spriteHitR : entry.vectorHitR;
        const hitR = baseR > minHitPx ? baseR : minHitPx;
        const dx = wx - entry.x;
        const dy = wy - entry.y;
        const dSq = dx * dx + dy * dy;
        if (dSq <= hitR * hitR && dSq < bestDistSq) {
          bestDistSq = dSq;
          best = entry.node;
        }
      }
    }
  }
  return best;
}

export function prepareTreeGeometry(geometry) {
  if (!geometry) return null;
  const nodes = geometry.nodes || [];
  const edges = geometry.edges || [];
  const nodeById = new Map();
  const metaById = new Map();
  const preparedNodes = new Array(nodes.length);

  for (let i = 0; i < nodes.length; i += 1) {
    const node = nodes[i];
    nodeById.set(node.id, node);
    const cleanName = node.name ? cleanStatText(node.name) : '';
    const meta = {
      node,
      id: node.id,
      x: node.x,
      y: node.y,
      kind: node.kind,
      isMajor:
        node.kind === 'notable' ||
        node.kind === 'variant' ||
        node.kind === 'choice' ||
        node.kind === 'choice_option',
      dims: resolveNodeSpriteDimensions(node),
      spec: getNodeVisualSpec(node.kind),
      cleanName,
      labelWidth: null,
      searchReady: false,
      searchName: '',
      searchId: '',
      searchStringId: '',
      searchStats: '',
      searchRecipe: '',
    };
    preparedNodes[i] = meta;
    metaById.set(node.id, meta);
  }

  const preparedEdges = [];
  for (let i = 0; i < edges.length; i += 1) {
    const edge = edges[i];
    const fromNode = nodeById.get(edge.from);
    const toNode = nodeById.get(edge.to);
    if (!fromNode || !toNode) continue;
    const isCrossAsc = Boolean(fromNode.ascendancy_id) !== Boolean(toNode.ascendancy_id);
    const arc = computeOrbitArcGeometry(fromNode, toNode, edge);
    const arcGeom =
      arc.type === 'arc'
        ? {
            type: 'arc',
            cx: arc.cx,
            cy: arc.cy,
            radius: arc.radius,
            startAngle: arc.startAngle,
            endAngle: arc.endAngle,
            anticlockwise: arc.anticlockwise,
            startX: arc.cx + Math.cos(arc.startAngle) * arc.radius,
            startY: arc.cy + Math.sin(arc.startAngle) * arc.radius,
          }
        : { type: 'line' };
    preparedEdges.push({
      fromId: fromNode.id,
      toId: toNode.id,
      x1: fromNode.x,
      y1: fromNode.y,
      x2: toNode.x,
      y2: toNode.y,
      minX: fromNode.x < toNode.x ? fromNode.x : toNode.x,
      maxX: fromNode.x > toNode.x ? fromNode.x : toNode.x,
      minY: fromNode.y < toNode.y ? fromNode.y : toNode.y,
      maxY: fromNode.y > toNode.y ? fromNode.y : toNode.y,
      isCrossAsc,
      arc: arcGeom,
    });
  }

  const isOracleAsc = geometry.ascendancy === 'Druid1';
  const visibleDecorations = (geometry.decorations || []).filter(
    (dec) => !(dec.unlock_ascendancy === 'Druid1' && !isOracleAsc)
  );
  const visibleAscPlates = filterVisibleAscendancyPlates(
    geometry.backgrounds?.ascendancies,
    geometry.ascendancy || ''
  );

  return {
    geometry,
    nodeById,
    metaById,
    preparedNodes,
    preparedEdges,
    visibleAscPlates,
    visibleDecorations,
    spatialIndex: createNodeSpatialIndex(nodes, 256, preparedNodes),
    startNode: nodeById.get(geometry.class_start_node_id) || null,
    bounds: geometry.bounds || computeTreeBounds(nodes),
  };
}

function ensureSearchFields(m) {
  if (m.searchReady) return;
  const node = m.node;
  const variantSearchParts = [];
  for (const ve of node.variant_effects || []) {
    if (ve?.name) variantSearchParts.push(cleanStatText(ve.name));
    for (const s of ve?.stats || []) variantSearchParts.push(cleanStatText(s));
  }
  const cleanStatsJoined = (node.stats || []).map(cleanStatText).join(' ');
  m.searchName = m.cleanName.toLowerCase();
  m.searchId = String(node.id);
  m.searchStringId = (node.string_id || '').toLowerCase();
  m.searchStats = `${cleanStatsJoined} ${variantSearchParts.join(' ')}`.toLowerCase();
  m.searchRecipe = (node.anoint_recipe || []).join(' ').toLowerCase();
  m.searchReady = true;
}

export function filterPreparedTreeNodes(preparedNodes, query, limit = 20) {
  const q = (query || '').trim().toLowerCase();
  if (!q || !Array.isArray(preparedNodes) || preparedNodes.length === 0) {
    return { matchedIds: new Set(), matchedMeta: [], results: [] };
  }
  const scored = [];
  for (let i = 0; i < preparedNodes.length; i += 1) {
    const m = preparedNodes[i];
    if (!m.searchReady) ensureSearchFields(m);
    let score = 0;
    if (m.searchId === q) score = 100;
    else if (m.searchName === q) score = 95;
    else if (m.searchName.startsWith(q)) score = 80;
    else if (m.searchName.includes(q)) score = 60;
    else if (m.searchStats.includes(q)) score = 40;
    else if (m.searchRecipe.includes(q) || m.searchStringId.includes(q)) score = 25;

    if (score > 0) {
      if (m.kind === 'keystone') score += 8;
      else if (m.kind === 'notable') score += 5;
      scored.push({ meta: m, score });
    }
  }
  scored.sort((a, b) => b.score - a.score || a.meta.id - b.meta.id);
  const matchedIds = new Set();
  const matchedMeta = new Array(scored.length);
  for (let i = 0; i < scored.length; i += 1) {
    matchedIds.add(scored[i].meta.id);
    matchedMeta[i] = scored[i].meta;
  }
  const results = [];
  const cap = Math.min(limit, scored.length);
  for (let i = 0; i < cap; i += 1) results.push(scored[i].meta.node);
  return { matchedIds, matchedMeta, results };
}

function resolveBucketEdgeColor(aFrom, aTo) {
  if (aFrom.diffState === 'removed_live' || aTo.diffState === 'removed_live') return NODE_COLORS.diffRespec;
  if (aFrom.diffState === 'added_planned' || aTo.diffState === 'added_planned') return NODE_COLORS.diffAdd;
  if (aFrom.previewState === 'preview_add' || aTo.previewState === 'preview_add') return NODE_COLORS.previewAdd;
  if (aFrom.isAscendancy || aTo.isAscendancy) return NODE_COLORS.ascendancy;
  const ws = Math.max(aFrom.set || 0, aTo.set || 0);
  if (ws === 1) return NODE_COLORS.ws1;
  if (ws === 2) return NODE_COLORS.ws2;
  if (ws === 3) return NODE_COLORS.ws3;
  return NODE_COLORS.set0;
}

function applyScrubbedProgressionViewState(baseViewState, progressionSteps, scrubStepIndex) {
  const limit = Math.max(0, Math.min(progressionSteps.length, Number(scrubStepIndex)));
  const set0 = new Set();
  const ws1 = new Set();
  const ws2 = new Set();
  const ws3 = new Set();
  const ascendancy = new Set();
  const attrChoice = new Map(baseViewState.attrChoice || []);
  let lastStep = null;

  for (let i = 0; i < limit; i += 1) {
    const s = progressionSteps[i];
    const nid = Number(s.node_id);
    if (!Number.isFinite(nid)) continue;
    lastStep = s;
    const targetSet =
      s.pool === 'ws1'
        ? ws1
        : s.pool === 'ws2'
          ? ws2
          : s.pool === 'ws3'
            ? ws3
            : s.pool === 'asc'
              ? ascendancy
              : set0;
    if (s.action === 'respec') targetSet.delete(nid);
    else targetSet.add(nid);
    if (s.attribute_choice) attrChoice.set(nid, String(s.attribute_choice).toLowerCase());
  }

  return {
    ...baseViewState,
    milestone: lastStep?.milestone || baseViewState.milestone,
    level: lastStep?.estimated_level || 1,
    set0,
    ws1,
    ws2,
    ws3,
    ascendancy,
    attrChoice,
    pointCount: set0.size + Math.max(ws1.size, ws2.size, ws3.size),
    isStepScrub: true,
    scrubStepIndex: limit,
  };
}

export function buildDerivedAllocState(
  prepared,
  overview,
  {
    scrubbedMilestone = null,
    showDiff = false,
    pendingAdd = null,
    pendingRemove = null,
    progressionStepById = null,
    progressionSteps = null,
    scrubStepIndex = null,
    showStepBadges = false,
    progTargetNodeId = null,
  } = {}
) {
  let viewState = getMilestoneViewState(overview, scrubbedMilestone);
  const isStepScrub =
    scrubStepIndex != null && Array.isArray(progressionSteps) && progressionSteps.length > 0;
  if (isStepScrub) {
    viewState = applyScrubbedProgressionViewState(viewState, progressionSteps, scrubStepIndex);
  }
  const diffSets = computeLivePlannedDiff(overview?.live_tree_diff);
  const firstMilestoneByNode = getNodeFirstMilestoneMap(overview?.staged_milestones);
  const prevMilestoneNodes = isStepScrub
    ? new Set()
    : getPreviousMilestoneNodes(overview?.staged_milestones, viewState.milestone);
  const allocById = new Map();
  const allocatedGroupIds = new Set();
  const canAllocateIds = new Set();
  const unallocEdges = [];
  const futureEdges = [];
  const activeEdgeBuckets = new Map();
  let newInActCount = 0;

  if (!prepared) {
    return {
      viewState, diffSets, allocById, allocatedGroupIds, canAllocateIds,
      unallocEdges, futureEdges, activeEdgeBuckets, newInActCount,
      showStepBadges: Boolean(showStepBadges), progTargetNodeId,
    };
  }

  const classStartId = prepared.geometry.class_start_node_id;
  const ascStartId = prepared.geometry.ascendancy_start_node_id;
  const allocOpts = {
    classStartId,
    ascStartId,
    diffSets,
    showDiff,
    pendingAdd,
    pendingRemove,
  };

  for (let i = 0; i < prepared.preparedNodes.length; i += 1) {
    const node = prepared.preparedNodes[i].node;
    const alloc = resolveNodeAllocation(node.id, viewState, allocOpts);
    const progStep = progressionStepById?.get(node.id) || null;
    const firstMs = firstMilestoneByNode.get(node.id) || progStep?.milestone || null;
    alloc.firstMilestone = firstMs;
    alloc.progStep = progStep;
    alloc.isProgTarget = progTargetNodeId != null && Number(progTargetNodeId) === Number(node.id);
    alloc.isNewInAct = Boolean(
      alloc.allocated &&
        prevMilestoneNodes.size > 0 &&
        !prevMilestoneNodes.has(node.id) &&
        node.id !== classStartId &&
        node.id !== ascStartId
    );
    alloc.isFuturePlanned = Boolean(!alloc.allocated && (firstMs || progStep));
    if (alloc.isNewInAct) newInActCount += 1;
    allocById.set(node.id, alloc);
    if (alloc.allocated && node.group_id != null) allocatedGroupIds.add(node.group_id);
  }

  for (let i = 0; i < prepared.preparedEdges.length; i += 1) {
    const pe = prepared.preparedEdges[i];
    const aFrom = allocById.get(pe.fromId);
    const aTo = allocById.get(pe.toId);
    if (aFrom?.allocated && !aTo?.allocated) canAllocateIds.add(pe.toId);
    else if (aTo?.allocated && !aFrom?.allocated) canAllocateIds.add(pe.fromId);
    if (pe.isCrossAsc) continue;
    const bothAlloc = aFrom?.allocated && aTo?.allocated;
    const anyDiff = aFrom?.diffState || aTo?.diffState;
    if (bothAlloc || (showDiff && anyDiff)) {
      const color = resolveBucketEdgeColor(aFrom, aTo);
      let list = activeEdgeBuckets.get(color);
      if (!list) {
        list = [];
        activeEdgeBuckets.set(color, list);
      }
      list.push(pe);
    } else if (
      (aFrom?.allocated || aFrom?.isFuturePlanned) &&
      (aTo?.allocated || aTo?.isFuturePlanned) &&
      (aFrom?.isFuturePlanned || aTo?.isFuturePlanned)
    ) {
      futureEdges.push(pe);
    } else {
      unallocEdges.push(pe);
    }
  }

  return {
    viewState, diffSets, allocById, allocatedGroupIds, canAllocateIds,
    unallocEdges, futureEdges, activeEdgeBuckets, newInActCount,
    showStepBadges: Boolean(showStepBadges), progTargetNodeId,
  };
}
