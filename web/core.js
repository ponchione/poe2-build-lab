/**
 * Pure domain, geometry, diff, search, and formatting helpers for poe2-build-lab workbench.
 * Zero DOM dependencies so every function is directly testable in Node.js (`web/ui.test.mjs`).
 */

export const MILESTONES_ORDER = ['act1', 'act3', 'act6', 'early-maps', 'endgame'];

export const MILESTONE_LABELS = {
  act1: 'Act 1',
  act3: 'Act 3',
  act6: 'Act 6',
  'early-maps': 'Early Maps',
  endgame: 'Endgame',
};

export const GUARDRAIL_PROFILES = ['balanced', 'relaxed', 'active'];

/**
 * Authoritative PoE 2 v1.0 playable classes & ascendancies from `src/buildspec/schema.rs`
 * (sourced from `vendor/PathOfBuilding-PoE2/src/TreeData/1_0/tree.lua`).
 */
export const CLASSES_1_0 = [
  {
    name: 'Witch',
    integer_id: 1,
    start_node_id: 54447,
    ascendancies: [
      { id: 'Witch1', name: 'Infernalist', start_node_id: 32699 },
      { id: 'Witch2', name: 'Blood Mage', start_node_id: 59822 },
      { id: 'Witch3', name: 'Lich', start_node_id: 23710 },
      { id: 'Witch3b', name: 'Abyssal Lich', start_node_id: 23710 },
    ],
  },
  {
    name: 'Ranger',
    integer_id: 2,
    start_node_id: 50459,
    ascendancies: [
      { id: 'Ranger1', name: 'Deadeye', start_node_id: 46990 },
      { id: 'Ranger3', name: 'Pathfinder', start_node_id: 1583 },
    ],
  },
  {
    name: 'Duelist',
    integer_id: 3,
    start_node_id: 50986,
    ascendancies: [
      { id: 'Duelist1', name: 'Master at Arms', start_node_id: 62386 },
      { id: 'Duelist2', name: 'Knight', start_node_id: 39383 },
    ],
  },
  {
    name: 'Shadow',
    integer_id: 4,
    start_node_id: 44683,
    ascendancies: [
      { id: 'Shadow1', name: 'Assassin', start_node_id: 5162 },
      { id: 'Shadow2', name: 'Infiltrator', start_node_id: 45406 },
    ],
  },
  {
    name: 'Warrior',
    integer_id: 6,
    start_node_id: 47175,
    ascendancies: [
      { id: 'Warrior1', name: 'Titan', start_node_id: 32534 },
      { id: 'Warrior2', name: 'Warbringer', start_node_id: 33812 },
      { id: 'Warrior3', name: 'Smith of Kitava', start_node_id: 5852 },
    ],
  },
  {
    name: 'Sorceress',
    integer_id: 7,
    start_node_id: 54447,
    ascendancies: [
      { id: 'Sorceress1', name: 'Stormweaver', start_node_id: 40721 },
      { id: 'Sorceress2', name: 'Chronomancer', start_node_id: 22147 },
      { id: 'Sorceress3', name: 'Disciple of Varashta', start_node_id: 8305 },
    ],
  },
  {
    name: 'Huntress',
    integer_id: 8,
    start_node_id: 50459,
    ascendancies: [
      { id: 'Huntress1', name: 'Amazon', start_node_id: 41736 },
      { id: 'Huntress2', name: 'Spirit Walker', start_node_id: 63493 },
      { id: 'Huntress3', name: 'Ritualist', start_node_id: 36365 },
    ],
  },
  {
    name: 'Mercenary',
    integer_id: 9,
    start_node_id: 50986,
    ascendancies: [
      { id: 'Mercenary1', name: 'Tactician', start_node_id: 36252 },
      { id: 'Mercenary2', name: 'Witchhunter', start_node_id: 7120 },
      { id: 'Mercenary3', name: 'Gemling Legionnaire', start_node_id: 55536 },
    ],
  },
  {
    name: 'Monk',
    integer_id: 10,
    start_node_id: 44683,
    ascendancies: [
      { id: 'Monk1', name: 'Martial Artist', start_node_id: 11495 },
      { id: 'Monk2', name: 'Invoker', start_node_id: 9994 },
      { id: 'Monk3', name: 'Acolyte of Chayula', start_node_id: 74 },
    ],
  },
  {
    name: 'Druid',
    integer_id: 11,
    start_node_id: 61525,
    ascendancies: [
      { id: 'Druid1', name: 'Oracle', start_node_id: 42761 },
      { id: 'Druid2', name: 'Shaman', start_node_id: 35535 },
    ],
  },
];

/**
 * Fallback Pass 4 survivability floors from `profiles/guardrails.toml` when audit is absent.
 */
export const PASS4_FLOORS = {
  balanced: {
    act1: { phys: 250, elem: 350, chaos: 200, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act3: { phys: 900, elem: 1500, chaos: 700, elem_res: 35, chaos_res: -50, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2500, elem: 5000, chaos: 1800, elem_res: 70, chaos_res: 0, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 4500, elem: 10000, chaos: 3500, elem_res: 75, chaos_res: 25, overcap: 0, recovery_pct: 10 },
    endgame: { phys: 8000, elem: 20000, chaos: 8000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 15 },
  },
  relaxed: {
    act1: { phys: 300, elem: 450, chaos: 250, elem_res: 10, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act3: { phys: 1200, elem: 2000, chaos: 900, elem_res: 45, chaos_res: -30, overcap: 0, recovery_pct: 0 },
    act6: { phys: 3200, elem: 6500, chaos: 2400, elem_res: 75, chaos_res: 15, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 6000, elem: 13000, chaos: 5000, elem_res: 75, chaos_res: 40, overcap: 15, recovery_pct: 12 },
    endgame: { phys: 10000, elem: 25000, chaos: 12000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 18 },
  },
  active: {
    act1: { phys: 200, elem: 300, chaos: 150, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act3: { phys: 750, elem: 1200, chaos: 550, elem_res: 30, chaos_res: -60, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2000, elem: 4200, chaos: 1500, elem_res: 65, chaos_res: -10, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 3800, elem: 8500, chaos: 3000, elem_res: 75, chaos_res: 15, overcap: 0, recovery_pct: 8 },
    endgame: { phys: 6000, elem: 18000, chaos: 7000, elem_res: 75, chaos_res: 75, overcap: 20, recovery_pct: 12 },
  },
};

export const NODE_COLORS = {
  unallocatedEdge: 'rgba(138, 153, 179, 0.28)',
  unallocatedFill: '#141c2b',
  unallocatedStroke: '#52627d',
  set0: '#e2bc67',
  ws1: '#e14b5a',
  ws2: '#38bdf8',
  ws3: '#c084fc',
  ascendancy: '#f5ca72',
  anointed: '#f5b942',
  diffAdd: '#34d399',
  diffRespec: '#fb7185',
  previewAdd: '#34d399',
  previewRemove: '#fb7185',
  searchPulse: '#fde047',
  attrStr: '#ef4444',
  attrDex: '#22c55e',
  attrInt: '#38bdf8',
};

export function resolveRovingIndex(currentIndex, count, key, { rtl = false, vertical = false, wrap = true } = {}) {
  if (count <= 0) return -1;
  const nextKey = vertical ? 'ArrowDown' : rtl ? 'ArrowLeft' : 'ArrowRight';
  const prevKey = vertical ? 'ArrowUp' : rtl ? 'ArrowRight' : 'ArrowLeft';
  let next = -1;
  if (key === nextKey) next = currentIndex + 1;
  else if (key === prevKey) next = currentIndex - 1;
  else if (key === 'Home') next = 0;
  else if (key === 'End') next = count - 1;
  else return -1;
  return wrap ? ((next % count) + count) % count : Math.max(0, Math.min(count - 1, next));
}

export const VALID_NODE_KINDS = new Set([
  'class_start',
  'asc_start',
  'small',
  'notable',
  'keystone',
  'jewel',
  'attribute',
  'variant',
  'choice',
  'choice_option',
]);

export const VALID_COVERAGE_STATUSES = new Set(['full', 'partial', 'none']);

/**
 * Escapes HTML special characters so dynamic data never causes XSS.
 */
export function escapeHtml(value) {
  if (value === null || value === undefined) return '';
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

/**
 * Computes bounding box from a node array, or returns fallback bounds.
 */
export function computeTreeBounds(nodes) {
  if (!Array.isArray(nodes) || nodes.length === 0) {
    return { min_x: -1000, min_y: -1000, max_x: 1000, max_y: 1000, width: 2000, height: 2000, cx: 0, cy: 0 };
  }
  let min_x = Infinity;
  let min_y = Infinity;
  let max_x = -Infinity;
  let max_y = -Infinity;
  for (const node of nodes) {
    if (!Number.isFinite(node.x) || !Number.isFinite(node.y)) continue;
    if (node.x < min_x) min_x = node.x;
    if (node.y < min_y) min_y = node.y;
    if (node.x > max_x) max_x = node.x;
    if (node.y > max_y) max_y = node.y;
  }
  if (!Number.isFinite(min_x)) {
    return { min_x: -1000, min_y: -1000, max_x: 1000, max_y: 1000, width: 2000, height: 2000, cx: 0, cy: 0 };
  }
  const width = Math.max(1, max_x - min_x);
  const height = Math.max(1, max_y - min_y);
  return {
    min_x,
    min_y,
    max_x,
    max_y,
    width,
    height,
    cx: (min_x + max_x) / 2,
    cy: (min_y + max_y) / 2,
  };
}

/**
 * Computes curved orbital arc geometry when `orbit_x != null && orbit_y != null`,
 * choosing the shorter circular arc on the circle centered at `(orbit_x, orbit_y)`
 * through `fromNode` and `toNode`. Falls back to `{ type: 'line' }` when degenerate/collinear.
 */
export function computeOrbitArcGeometry(fromNode, toNode, edge) {
  if (!fromNode || !toNode || !edge) return { type: 'line' };
  const ox = edge.orbit_x;
  const oy = edge.orbit_y;
  if (ox === null || ox === undefined || oy === null || oy === undefined) {
    return { type: 'line' };
  }
  if (!Number.isFinite(ox) || !Number.isFinite(oy)) return { type: 'line' };
  if (
    !Number.isFinite(fromNode.x) ||
    !Number.isFinite(fromNode.y) ||
    !Number.isFinite(toNode.x) ||
    !Number.isFinite(toNode.y)
  ) {
    return { type: 'line' };
  }

  const dx = toNode.x - fromNode.x;
  const dy = toNode.y - fromNode.y;
  const chord = Math.hypot(dx, dy);
  if (chord < 1e-3) return { type: 'line' };

  const rx1 = fromNode.x - ox;
  const ry1 = fromNode.y - oy;
  const rx2 = toNode.x - ox;
  const ry2 = toNode.y - oy;
  const r1 = Math.hypot(rx1, ry1);
  const r2 = Math.hypot(rx2, ry2);
  const maxR = Math.max(r1, r2);
  if (r1 < 1e-3 || r2 < 1e-3) return { type: 'line' };
  if (Math.abs(r1 - r2) / maxR > 0.08) return { type: 'line' };

  // Degenerate/collinear check: cross product near zero means points lie on diameter through center
  const cross = Math.abs(rx1 * ry2 - ry1 * rx2);
  if (cross / (r1 * r2) < 1e-4) return { type: 'line' };

  const startAngle = Math.atan2(ry1, rx1);
  const endAngle = Math.atan2(ry2, rx2);
  let delta = endAngle - startAngle;
  while (delta > Math.PI) delta -= Math.PI * 2;
  while (delta <= -Math.PI) delta += Math.PI * 2;

  return {
    type: 'arc',
    cx: ox,
    cy: oy,
    radius: (r1 + r2) / 2,
    startAngle,
    endAngle,
    anticlockwise: delta < 0,
    sweepAngle: Math.abs(delta),
  };
}

/**
 * World-to-screen and screen-to-world camera transforms.
 */
export function worldToScreen(wx, wy, cam) {
  return {
    x: (wx - cam.x) * cam.scale + cam.viewW / 2,
    y: (wy - cam.y) * cam.scale + cam.viewH / 2,
  };
}

export function screenToWorld(sx, sy, cam) {
  return {
    x: (sx - cam.viewW / 2) / cam.scale + cam.x,
    y: (sy - cam.viewH / 2) / cam.scale + cam.y,
  };
}

/**
 * Zooms camera toward a screen coordinate `(sx, sy)` without drifting the cursor's world target.
 */
export function zoomCameraAtPoint(cam, sx, sy, factor, minScale = 0.015, maxScale = 0.45) {
  const before = screenToWorld(sx, sy, cam);
  const nextScale = Math.min(maxScale, Math.max(minScale, cam.scale * factor));
  const nextX = before.x - (sx - cam.viewW / 2) / nextScale;
  const nextY = before.y - (sy - cam.viewH / 2) / nextScale;
  return {
    ...cam,
    x: nextX,
    y: nextY,
    scale: nextScale,
  };
}

/**
 * Computes a camera framing the given bounds inside `(viewW, viewH)`.
 */
export function fitBoundsCamera(bounds, viewW, viewH, padding = 72, minScale = 0.015, maxScale = 0.35) {
  const w = Math.max(1, viewW - padding * 2);
  const h = Math.max(1, viewH - padding * 2);
  const bw = Math.max(200, bounds.max_x - bounds.min_x);
  const bh = Math.max(200, bounds.max_y - bounds.min_y);
  const scale = Math.min(maxScale, Math.max(minScale, Math.min(w / bw, h / bh)));
  return {
    x: (bounds.min_x + bounds.max_x) / 2,
    y: (bounds.min_y + bounds.max_y) / 2,
    scale,
    viewW,
    viewH,
  };
}

/**
 * Returns shape and base radius metadata for every §6.13 node `kind`.
 */
export function getNodeVisualSpec(kind) {
  switch (kind) {
    case 'class_start':
      return { shape: 'crest', radius: 44, label: 'Class Start', showLabelZoom: 0.03 };
    case 'asc_start':
      return { shape: 'asc_crest', radius: 36, label: 'Ascendancy Start', showLabelZoom: 0.03 };
    case 'keystone':
      return { shape: 'diamond', radius: 34, label: 'Keystone', showLabelZoom: 0.045 };
    case 'notable':
      return { shape: 'octagon', radius: 24, label: 'Notable', showLabelZoom: 0.09 };
    case 'jewel':
      return { shape: 'socket', radius: 23, label: 'Jewel Socket', showLabelZoom: 0.1 };
    case 'variant':
      return { shape: 'prism', radius: 24, label: 'Variant Node', showLabelZoom: 0.08 };
    case 'choice':
      return { shape: 'star', radius: 24, label: 'Choice Hub', showLabelZoom: 0.08 };
    case 'choice_option':
      return { shape: 'diamond_small', radius: 18, label: 'Choice Option', showLabelZoom: 0.12 };
    case 'attribute':
      return { shape: 'hex', radius: 16, label: 'Attribute', showLabelZoom: 0.22 };
    case 'small':
    default:
      return { shape: 'circle', radius: 14, label: 'Passive', showLabelZoom: 0.24 };
  }
}

/**
 * Finds the closest node within hit-test radius in world coordinates.
 */
export function hitTestNode(nodes, wx, wy, scale = 0.08) {
  let best = null;
  let bestDist = Infinity;
  const minHitPx = 10 / Math.max(0.01, scale);
  for (const node of nodes) {
    if (!Number.isFinite(node.x) || !Number.isFinite(node.y)) continue;
    const spec = getNodeVisualSpec(node.kind);
    const hitR = Math.max(spec.radius * 1.45, minHitPx);
    const d = Math.hypot(wx - node.x, wy - node.y);
    if (d <= hitR && d < bestDist) {
      bestDist = d;
      best = node;
    }
  }
  return best;
}

/**
 * Computes live-vs-planned diff sets cleanly from `overview.live_tree_diff`.
 */
export function computeLivePlannedDiff(liveTreeDiff) {
  if (!liveTreeDiff) {
    return {
      available: false,
      onlyInPlanned: new Set(),
      onlyInLive: new Set(),
      plannedCount: 0,
      liveCount: 0,
    };
  }
  const onlyInPlanned = new Set((liveTreeDiff.only_in_planned || []).map(Number));
  const onlyInLive = new Set((liveTreeDiff.only_in_live || []).map(Number));
  return {
    available: true,
    onlyInPlanned,
    onlyInLive,
    plannedCount: onlyInPlanned.size,
    liveCount: onlyInLive.size,
  };
}

/**
 * Resolves the active tree sets for a selected leveling milestone slider position.
 */
export function getMilestoneViewState(overview, scrubbedMilestone = null) {
  const treeState = overview?.tree_state || {};
  const staged = Array.isArray(overview?.staged_milestones) ? overview.staged_milestones : [];
  const baseMilestone = overview?.milestone || 'endgame';
  const targetName = scrubbedMilestone || baseMilestone;
  const stageEntry = staged.find((m) => m.milestone === targetName) || null;
  const isScrubbed = Boolean(scrubbedMilestone && stageEntry && scrubbedMilestone !== baseMilestone);

  const set0 = new Set((isScrubbed ? stageEntry.set0 : treeState.set0) || []);
  const ws1 = new Set((isScrubbed ? stageEntry.weapon_set_1 || [] : treeState.weapon_set_1) || []);
  const ws2 = new Set((isScrubbed ? stageEntry.weapon_set_2 || [] : treeState.weapon_set_2) || []);
  const ws3 = new Set((isScrubbed ? stageEntry.weapon_set_3 || [] : treeState.weapon_set_3) || []);
  const asc = new Set((isScrubbed ? stageEntry.ascendancy : treeState.ascendancy) || []);
  const anointed = new Set(treeState.anointed || []);

  const attrLookup = new Map();
  const attrs = treeState.attributes || {};
  for (const id of attrs.str || []) attrLookup.set(Number(id), 'str');
  for (const id of attrs.dex || []) attrLookup.set(Number(id), 'dex');
  for (const id of attrs.int || []) attrLookup.set(Number(id), 'int');

  const variants = new Map();
  for (const [k, v] of Object.entries(treeState.variants || {})) {
    variants.set(Number(k), Number(v));
  }

  const pointCount =
    stageEntry && isScrubbed
      ? stageEntry.point_count
      : set0.size + Math.max(ws1.size, ws2.size, ws3.size);

  return {
    milestone: targetName,
    level: stageEntry?.level ?? overview?.character?.current_level ?? 92,
    pointCount,
    isScrubbed,
    set0,
    ws1,
    ws2,
    ws3,
    ascendancy: asc,
    anointed,
    attrLookup,
    variants,
  };
}

/**
 * Resolves exact allocation & visual state for one node, incorporating milestone scrubbing,
 * live-vs-planned diff overlay, and what-if preview staging.
 */
export function resolveNodeAllocation(nodeId, viewState, {
  classStartId = null,
  ascStartId = null,
  diffSets = null,
  showDiff = false,
  pendingAdd = null,
  pendingRemove = null,
} = {}) {
  const id = Number(nodeId);
  const isStart = classStartId != null && id === Number(classStartId);
  const isAscStart = ascStartId != null && id === Number(ascStartId);
  const isAnointed = viewState.anointed.has(id);

  let baseSet = null;
  if (isStart || viewState.set0.has(id)) baseSet = 0;
  else if (viewState.ws1.has(id)) baseSet = 1;
  else if (viewState.ws2.has(id)) baseSet = 2;
  else if (viewState.ws3.has(id)) baseSet = 3;

  const isAscAllocated = isAscStart || viewState.ascendancy.has(id);
  let allocated = baseSet !== null || isAscAllocated;
  let effectiveSet = baseSet;
  let previewState = null;

  const stagedAdd = pendingAdd && pendingAdd.get(id);
  const stagedRemove = pendingRemove && pendingRemove.has(id);

  if (stagedRemove && allocated) {
    allocated = false;
    effectiveSet = null;
    previewState = 'preview_remove';
  } else if (stagedAdd) {
    allocated = true;
    effectiveSet = Number(stagedAdd.weapon_set ?? 0);
    previewState = 'preview_add';
  }

  const attributeChoice =
    (stagedAdd && stagedAdd.attribute) ||
    (!stagedRemove ? viewState.attrLookup.get(id) : null) ||
    null;

  let diffState = null;
  if (showDiff && diffSets && diffSets.available) {
    if (diffSets.onlyInPlanned.has(id)) diffState = 'added_planned';
    else if (diffSets.onlyInLive.has(id)) diffState = 'removed_live';
  }

  let color = NODE_COLORS.unallocatedStroke;
  if (previewState === 'preview_add') {
    color = NODE_COLORS.previewAdd;
  } else if (previewState === 'preview_remove') {
    color = NODE_COLORS.previewRemove;
  } else if (diffState === 'added_planned') {
    color = NODE_COLORS.diffAdd;
  } else if (diffState === 'removed_live') {
    color = NODE_COLORS.diffRespec;
  } else if (isAscAllocated) {
    color = NODE_COLORS.ascendancy;
  } else if (effectiveSet === 0) {
    color = NODE_COLORS.set0;
  } else if (effectiveSet === 1) {
    color = NODE_COLORS.ws1;
  } else if (effectiveSet === 2) {
    color = NODE_COLORS.ws2;
  } else if (effectiveSet === 3) {
    color = NODE_COLORS.ws3;
  }

  return {
    id,
    allocated,
    baseAllocated: baseSet !== null || isAscAllocated,
    set: effectiveSet,
    isStart,
    isAscStart,
    isAscendancy: isAscAllocated,
    isAnointed,
    attributeChoice,
    variantEffectId: viewState.variants.get(id) ?? null,
    diffState,
    previewState,
    color,
  };
}

/**
 * Filters passive tree nodes by query text matching name, stats, string_id, anoint recipe, or node ID.
 */
export function filterTreeNodes(nodes, query, limit = 25) {
  const q = (query || '').trim().toLowerCase();
  if (!q) {
    return { matchedIds: new Set(), results: [] };
  }
  const scored = [];
  for (const node of nodes) {
    const name = (node.name || '').toLowerCase();
    const idStr = String(node.id);
    const stringId = (node.string_id || '').toLowerCase();
    const statsJoined = (node.stats || []).join(' ').toLowerCase();
    const recipeJoined = (node.anoint_recipe || []).join(' ').toLowerCase();

    let score = 0;
    if (idStr === q) score = 100;
    else if (name === q) score = 95;
    else if (name.startsWith(q)) score = 80;
    else if (name.includes(q)) score = 60;
    else if (statsJoined.includes(q)) score = 40;
    else if (recipeJoined.includes(q) || stringId.includes(q)) score = 25;

    if (score > 0) {
      if (node.kind === 'keystone') score += 8;
      else if (node.kind === 'notable') score += 5;
      scored.push({ node, score });
    }
  }
  scored.sort((a, b) => b.score - a.score || a.node.id - b.node.id);
  const matchedIds = new Set(scored.map((s) => s.node.id));
  return {
    matchedIds,
    results: scored.slice(0, limit).map((s) => s.node),
  };
}

/**
 * Builds the `POST /api/characters/:slug/eval-preview` request body from pending preview edits.
 */
export function buildEvalPreviewRequest(pendingAdd, pendingRemove, milestone = null) {
  const add_nodes = [];
  for (const entry of pendingAdd.values()) {
    const item = { id: Number(entry.id), weapon_set: Number(entry.weapon_set ?? 0) };
    if (entry.attribute) item.attribute = entry.attribute;
    add_nodes.push(item);
  }
  add_nodes.sort((a, b) => a.id - b.id);
  const remove_nodes = Array.from(pendingRemove).map(Number).sort((a, b) => a - b);
  const body = { add_nodes, remove_nodes };
  if (milestone) body.milestone = milestone;
  return body;
}

/**
 * Applies pending what-if edits to `tree_state` to build the §6.13 `POST /api/characters/:slug/tree/save` payload.
 */
export function buildEffectiveTreePayload(treeState, pendingAdd, pendingRemove, milestone = null) {
  const set0 = new Set([...(treeState?.set0 || []), ...(treeState?.ascendancy || [])].map(Number));
  const ws1 = new Set((treeState?.weapon_set_1 || []).map(Number));
  const ws2 = new Set((treeState?.weapon_set_2 || []).map(Number));
  const ws3 = new Set((treeState?.weapon_set_3 || []).map(Number));

  const attrs = {
    str: new Set((treeState?.attributes?.str || []).map(Number)),
    dex: new Set((treeState?.attributes?.dex || []).map(Number)),
    int: new Set((treeState?.attributes?.int || []).map(Number)),
  };

  for (const id of pendingRemove) {
    const nid = Number(id);
    set0.delete(nid);
    ws1.delete(nid);
    ws2.delete(nid);
    ws3.delete(nid);
    attrs.str.delete(nid);
    attrs.dex.delete(nid);
    attrs.int.delete(nid);
  }

  for (const entry of pendingAdd.values()) {
    const nid = Number(entry.id);
    set0.delete(nid);
    ws1.delete(nid);
    ws2.delete(nid);
    ws3.delete(nid);
    const ws = Number(entry.weapon_set ?? 0);
    if (ws === 1) ws1.add(nid);
    else if (ws === 2) ws2.add(nid);
    else if (ws === 3) ws3.add(nid);
    else set0.add(nid);

    if (entry.attribute && attrs[entry.attribute]) {
      attrs.str.delete(nid);
      attrs.dex.delete(nid);
      attrs.int.delete(nid);
      attrs[entry.attribute].add(nid);
    }
  }

  const sortNum = (s) => Array.from(s).sort((a, b) => a - b);
  const payload = {
    set0: sortNum(set0),
    weapon_set_1: sortNum(ws1),
    weapon_set_2: sortNum(ws2),
    weapon_set_3: sortNum(ws3),
    attributes: {
      str: sortNum(attrs.str),
      dex: sortNum(attrs.dex),
      int: sortNum(attrs.int),
    },
    variants: { ...(treeState?.variants || {}) },
  };
  if (milestone) payload.milestone = milestone;
  return payload;
}

/**
 * Formats numbers compactly for ARPG stats (e.g. `142,850` or `1.42M` or `8,450`).
 */
export function formatCompactNumber(value, decimals = 1) {
  if (value === null || value === undefined || !Number.isFinite(Number(value))) return '—';
  const n = Number(value);
  const abs = Math.abs(n);
  if (abs >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (abs >= 100_000) return `${(n / 1_000).toFixed(1)}K`;
  if (Number.isInteger(n)) return n.toLocaleString('en-US');
  return n.toLocaleString('en-US', { maximumFractionDigits: decimals });
}

export function formatInteger(value) {
  if (value === null || value === undefined || !Number.isFinite(Number(value))) return '—';
  return Math.round(Number(value)).toLocaleString('en-US');
}

/**
 * Formats a signed numeric delta + optional percentage change.
 */
export function formatSignedDelta(delta, pct = null, suffix = '') {
  if (delta === null || delta === undefined || !Number.isFinite(Number(delta))) return '—';
  const n = Number(delta);
  const sign = n > 0 ? '+' : '';
  const baseStr = Math.abs(n) >= 1000 ? `${sign}${formatCompactNumber(n)}${suffix}` : `${sign}${Number(n.toFixed(1))}${suffix}`;
  if (pct !== null && pct !== undefined && Number.isFinite(Number(pct))) {
    const p = Number(pct);
    const pSign = p > 0 ? '+' : '';
    return `${baseStr} (${pSign}${p.toFixed(1)}%)`;
  }
  return baseStr;
}

/**
 * Returns CSS tone and uppercase label for loot eval / floor status verdicts.
 */
export function formatVerdictBadge(verdict) {
  const v = String(verdict || 'sidegrade').toLowerCase();
  if (v === 'upgrade' || v === 'pass' || v === 'legal' || v === 'full') {
    return { text: v.toUpperCase(), tone: 'good' };
  }
  if (v === 'warning' || v === 'warn' || v === 'partial' || v === 'sidegrade') {
    return { text: v.toUpperCase(), tone: 'warn' };
  }
  if (v === 'downgrade' || v === 'fail' || v === 'illegal' || v === 'none') {
    return { text: v.toUpperCase(), tone: 'bad' };
  }
  return { text: v.toUpperCase(), tone: 'neutral' };
}

/**
 * Formats PoE 2 liquid emotion / oil recipe names cleanly (e.g. `DilutedLiquidGuilt` -> `Diluted Liquid Guilt`).
 */
export function formatAnointRecipe(recipe) {
  if (!Array.isArray(recipe) || recipe.length === 0) return [];
  return recipe.map((item) =>
    String(item)
      .replace(/([a-z])([A-Z])/g, '$1 $2')
      .trim()
  );
}

/**
 * Formats unlock constraints cleanly into readable strings using the node map.
 */
export function formatUnlockConstraints(unlockConstraints, nodeById = null) {
  if (!unlockConstraints) return [];
  if (Array.isArray(unlockConstraints)) {
    return unlockConstraints.map((entry) => {
      if (typeof entry === 'number' || /^\d+$/.test(String(entry))) {
        const nid = Number(entry);
        const target = nodeById?.get(nid);
        return target ? `Requires node: ${target.name} (#${nid})` : `Requires node #${nid}`;
      }
      if (typeof entry === 'object' && entry !== null) {
        return entry.label || entry.message || JSON.stringify(entry);
      }
      return String(entry);
    });
  }
  if (typeof unlockConstraints === 'object') {
    const out = [];
    if (Array.isArray(unlockConstraints.nodes)) {
      for (const nid of unlockConstraints.nodes) {
        const target = nodeById?.get(Number(nid));
        out.push(target ? `Requires node: ${target.name} (#${nid})` : `Requires node #${nid}`);
      }
    }
    if (unlockConstraints.ascendancy) {
      out.push(`Requires ascendancy: ${unlockConstraints.ascendancy}`);
    }
    return out;
  }
  return [String(unlockConstraints)];
}

/**
 * Cleans PoB2 `[Tag|Label]` inline markup in skill tree stat lines for clean UI display.
 */
export function cleanStatText(line) {
  if (!line) return '';
  return String(line).replace(/\[(?:[^|\]]+\|)?([^\]]+)\]/g, '$1');
}

/**
 * Looks up Pass 4 survivability floor defaults for a given profile and milestone.
 */
export function getFallbackFloors(profile = 'balanced', milestone = 'endgame') {
  const p = PASS4_FLOORS[profile] || PASS4_FLOORS.balanced;
  return p[milestone] || p.endgame;
}

/**
 * Parses raw PoE 2 item clipboard header `(rarity, title, baseName)`.
 */
export function parseRawItemHeader(raw) {
  const lines = String(raw || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith('Item Class:'));
  let rarity = 'NORMAL';
  const names = [];
  for (const line of lines) {
    if (line.startsWith('Rarity:')) {
      rarity = line.slice('Rarity:'.length).trim().toUpperCase();
      continue;
    }
    if (
      line === '--------' ||
      line.startsWith('Quality:') ||
      line.startsWith('Requires:') ||
      line.startsWith('LevelReq:') ||
      line.startsWith('Item Level:') ||
      line.startsWith('Implicits:') ||
      line.startsWith('Sockets:')
    ) {
      break;
    }
    names.push(line);
    if (names.length >= 2) break;
  }
  return {
    rarity,
    title: names.length >= 2 ? names[0] : null,
    baseName: names.length >= 2 ? names[1] : names[0] || 'Unknown Item',
    lines,
  };
}

/**
 * Validates that a mock fixture or geometry/overview response conforms to §6.13 required shape.
 */
export function validateSection613PayloadShape(fixture) {
  const errors = [];
  if (!fixture || typeof fixture !== 'object') {
    return ['fixture must be an object'];
  }
  const { health, characters, geometry, overview } = fixture;

  for (const k of ['ok', 'pob2_rev', 'skilltree_rev', 'active_character', 'server_version']) {
    if (!(k in (health || {}))) errors.push(`health missing field: ${k}`);
  }
  if (!characters || !('active_slug' in characters) || !Array.isArray(characters.characters)) {
    errors.push('characters must have active_slug and characters[]');
  }
  if (!geometry) {
    errors.push('geometry missing');
  } else {
    for (const k of ['tree_version', 'class', 'ascendancy', 'class_start_node_id', 'ascendancy_start_node_id', 'bounds', 'nodes', 'edges']) {
      if (!(k in geometry)) errors.push(`geometry missing field: ${k}`);
    }
    if (geometry.bounds) {
      for (const bk of ['min_x', 'min_y', 'max_x', 'max_y']) {
        if (typeof geometry.bounds[bk] !== 'number') errors.push(`geometry.bounds.${bk} must be number`);
      }
    }
    if (Array.isArray(geometry.nodes)) {
      for (const n of geometry.nodes) {
        for (const nk of ['id', 'string_id', 'name', 'x', 'y', 'kind', 'stats', 'coverage']) {
          if (!(nk in n)) {
            errors.push(`geometry.node(${n?.id}) missing ${nk}`);
            break;
          }
        }
        if (!VALID_NODE_KINDS.has(n.kind)) {
          errors.push(`geometry.node(${n.id}) invalid kind: ${n.kind}`);
        }
        if (!VALID_COVERAGE_STATUSES.has(n.coverage)) {
          errors.push(`geometry.node(${n.id}) invalid coverage: ${n.coverage}`);
        }
      }
    }
    if (Array.isArray(geometry.edges)) {
      for (const e of geometry.edges) {
        for (const ek of ['from', 'to', 'orbit', 'orbit_x', 'orbit_y']) {
          if (!(ek in e)) {
            errors.push(`geometry.edge missing ${ek}`);
            break;
          }
        }
      }
    }
  }

  // /api/characters/:slug/overview
  if (!overview) {
    errors.push('overview missing');
  } else {
    for (const k of [
      'character',
      'spec_source',
      'milestone',
      'spec',
      'tree_state',
      'live_tree_diff',
      'staged_milestones',
      'eval',
      'audit',
      'deaths',
      'loot_evals',
    ]) {
      if (!(k in overview)) errors.push(`overview missing field: ${k}`);
    }
    if (overview.tree_state) {
      for (const tk of [
        'set0',
        'weapon_set_1',
        'weapon_set_2',
        'weapon_set_3',
        'ascendancy',
        'anointed',
        'attributes',
        'variants',
        'allocation_order',
      ]) {
        if (!(tk in overview.tree_state)) errors.push(`overview.tree_state missing ${tk}`);
      }
    }
    if (overview.eval?.headline) {
      for (const hk of [
        'full_dps',
        'total_dps',
        'combined_dps',
        'life',
        'energy_shield',
        'mana',
        'total_ehp',
        'phys_max_hit',
        'fire_max_hit',
        'cold_max_hit',
        'lightning_max_hit',
        'chaos_max_hit',
        'fire_res',
        'cold_res',
        'lightning_res',
        'chaos_res',
        'spirit_unreserved',
        'mana_unreserved',
        'mana_regen',
        'life_regen',
        'str',
        'dex',
        'int',
        'crit_chance',
        'crit_multi',
      ]) {
        if (!(hk in overview.eval.headline)) errors.push(`overview.eval.headline missing ${hk}`);
      }
    } else {
      errors.push('overview.eval.headline missing');
    }
  }

  return errors;
}
