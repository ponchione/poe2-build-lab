export const GUARDRAIL_PROFILES = ['balanced', 'relaxed', 'active'];

const RAW_CLASSES_1_0 = [
  ['Witch', [['Witch1', 'Infernalist'], ['Witch2', 'Blood Mage'], ['Witch3', 'Lich'], ['Witch3b', 'Abyssal Lich']]],
  ['Ranger', [['Ranger1', 'Deadeye'], ['Ranger3', 'Pathfinder']]],
  ['Duelist', [['Duelist1', 'Master at Arms'], ['Duelist2', 'Knight']]],
  ['Shadow', [['Shadow1', 'Assassin'], ['Shadow2', 'Infiltrator']]],
  ['Warrior', [['Warrior1', 'Titan'], ['Warrior2', 'Warbringer'], ['Warrior3', 'Smith of Kitava']]],
  ['Sorceress', [['Sorceress1', 'Stormweaver'], ['Sorceress2', 'Chronomancer'], ['Sorceress3', 'Disciple of Varashta']]],
  ['Huntress', [['Huntress1', 'Amazon'], ['Huntress2', 'Spirit Walker'], ['Huntress3', 'Ritualist']]],
  ['Mercenary', [['Mercenary1', 'Tactician'], ['Mercenary2', 'Witchhunter'], ['Mercenary3', 'Gemling Legionnaire']]],
  ['Monk', [['Monk1', 'Martial Artist'], ['Monk2', 'Invoker'], ['Monk3', 'Acolyte of Chayula']]],
  ['Druid', [['Druid1', 'Oracle'], ['Druid2', 'Shaman']]],
];

export const CLASSES_1_0 = RAW_CLASSES_1_0.map(([name, ascs]) => ({
  name,
  ascendancies: ascs.map(([id, ascName]) => ({ id, name: ascName })),
}));

export function readStorage(key, storage = globalThis.window?.localStorage) {
  if (!key || !storage?.getItem) return null;
  try { return storage.getItem(key); } catch { return null; }
}

export function writeStorage(key, value, storage = globalThis.window?.localStorage) {
  if (!key || !storage?.setItem) return;
  try { storage.setItem(key, String(value)); } catch {}
}

export function readJsonObject(key, storage = globalThis.window?.localStorage) {
  const raw = readStorage(key, storage);
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch { return {}; }
}

export function writeJsonObject(key, value, storage = globalThis.window?.localStorage) {
  writeStorage(key, JSON.stringify(value || {}), storage);
}

export const NODE_COLORS = {
  unallocatedEdge: 'rgba(150, 153, 154, 0.28)',
  unallocatedFill: '#1f2224',
  unallocatedStroke: '#5f6263',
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

const SKILL_ROLE_LABELS = {
  CLEAR_PRIMARY: 'Clear',
  CLEAR: 'Clear',
  BOSS: 'Boss',
  SINGLE_TARGET: 'Boss',
  MAINTENANCE_BUFF: 'Buff',
  BUFF: 'Buff',
  DEBUFF: 'Debuff',
  UTILITY: 'Utility',
  MOVEMENT: 'Movement',
  PERSISTENT: 'Persistent',
  AURA: 'Aura',
  CURSE: 'Curse',
  GUARD: 'Guard',
};

export function formatAscendancyName(ascendancy, className = '') {
  const raw = String(ascendancy || '').trim();
  if (!raw) return '';
  const cls = className ? CLASSES_1_0.find((c) => c.name === className) : null;
  if (cls) {
    const match = cls.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  for (const entry of CLASSES_1_0) {
    const match = entry.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  return raw;
}

export function formatSkillRole(role) {
  const raw = String(role || '').trim();
  if (!raw) return '';
  const base = raw.split(':')[0].trim().toUpperCase();
  if (SKILL_ROLE_LABELS[base]) return SKILL_ROLE_LABELS[base];
  return base
    .toLowerCase()
    .split('_')
    .filter(Boolean)
    .map((w) => w[0].toUpperCase() + w.slice(1))
    .join(' ');
}

export function isPointerOutsideRect(rect, clientX, clientY) {
  if (!rect) return false;
  return clientX < rect.left || clientX > rect.right || clientY < rect.top || clientY > rect.bottom;
}

export function escapeHtml(value) {
  if (value === null || value === undefined) return '';
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

const DEFAULT_TREE_BOUNDS = Object.freeze({
  min_x: -1000, min_y: -1000, max_x: 1000, max_y: 1000, width: 2000, height: 2000, cx: 0, cy: 0,
});

export function computeTreeBounds(nodes) {
  if (!Array.isArray(nodes) || nodes.length === 0) return { ...DEFAULT_TREE_BOUNDS };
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
  if (!Number.isFinite(min_x)) return { ...DEFAULT_TREE_BOUNDS };
  const width = Math.max(1, max_x - min_x);
  const height = Math.max(1, max_y - min_y);
  return {
    min_x, min_y, max_x, max_y, width, height, cx: (min_x + max_x) / 2, cy: (min_y + max_y) / 2,
  };
}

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

export function zoomCameraAtPoint(cam, sx, sy, factor, minScale = 0.015, maxScale = 0.45) {
  const before = screenToWorld(sx, sy, cam);
  const nextScale = Math.min(maxScale, Math.max(minScale, cam.scale * factor));
  const nextX = before.x - (sx - cam.viewW / 2) / nextScale;
  const nextY = before.y - (sy - cam.viewH / 2) / nextScale;
  return { ...cam, x: nextX, y: nextY, scale: nextScale };
}

export function fitBoundsCamera(bounds, viewW, viewH, padding = 72, minScale = 0.015, maxScale = 0.35) {
  const w = Math.max(1, viewW - padding * 2);
  const h = Math.max(1, viewH - padding * 2);
  const bw = Math.max(200, bounds.max_x - bounds.min_x);
  const bh = Math.max(200, bounds.max_y - bounds.min_y);
  const scale = Math.min(maxScale, Math.max(minScale, Math.min(w / bw, h / bh)));
  return { x: (bounds.min_x + bounds.max_x) / 2, y: (bounds.min_y + bounds.max_y) / 2, scale, viewW, viewH };
}

const NODE_VISUAL_SPECS = Object.freeze({
  class_start: { shape: 'crest', radius: 44, label: 'Class Start', showLabelZoom: 0.03 },
  asc_start: { shape: 'asc_crest', radius: 36, label: 'Ascendancy Start', showLabelZoom: 0.03 },
  keystone: { shape: 'diamond', radius: 34, label: 'Keystone', showLabelZoom: 0.045 },
  notable: { shape: 'octagon', radius: 24, label: 'Notable', showLabelZoom: 0.09 },
  jewel: { shape: 'socket', radius: 23, label: 'Jewel Socket', showLabelZoom: 0.1 },
  variant: { shape: 'prism', radius: 24, label: 'Variant Node', showLabelZoom: 0.08 },
  choice: { shape: 'star', radius: 24, label: 'Choice Hub', showLabelZoom: 0.08 },
  choice_option: { shape: 'diamond_small', radius: 18, label: 'Choice Option', showLabelZoom: 0.12 },
  attribute: { shape: 'hex', radius: 16, label: 'Attribute', showLabelZoom: 0.22 },
  small: { shape: 'circle', radius: 14, label: 'Passive', showLabelZoom: 0.24 },
});

export function getNodeVisualSpec(kind) {
  return NODE_VISUAL_SPECS[kind] || NODE_VISUAL_SPECS.small;
}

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

export function getMilestoneViewState(overview) {
  const treeState = overview?.tree_state || {};
  const set0 = new Set(treeState.set0 || []);
  const ws1 = new Set(treeState.weapon_set_1 || []);
  const ws2 = new Set(treeState.weapon_set_2 || []);
  const ws3 = new Set(treeState.weapon_set_3 || []);
  const asc = new Set(treeState.ascendancy || []);
  const anointed = new Set(treeState.anointed || []);

  const attrLookup = new Map();
  const attrs = treeState.attributes || {};
  for (const id of attrs.str || []) attrLookup.set(Number(id), 'str');
  for (const id of attrs.dex || []) attrLookup.set(Number(id), 'dex');
  for (const id of attrs.int || []) attrLookup.set(Number(id), 'int');

  const variants = new Map();
  const rawVariants = treeState.variants || {};
  for (const [k, v] of Object.entries(rawVariants)) variants.set(Number(k), Number(v));

  const jewels = new Map();
  for (const [k, v] of Object.entries(treeState.jewels || {})) if (v) jewels.set(Number(k), String(v));

  return {
    milestone: overview?.milestone || overview?.character?.current_milestone || 'endgame',
    level: overview?.spec?.character?.level ?? overview?.character?.current_level ?? 1,
    pointCount: set0.size + Math.max(ws1.size, ws2.size, ws3.size),
    set0, ws1, ws2, ws3, ascendancy: asc, anointed, attrLookup, variants, jewels,
  };
}

const SET_NODE_COLORS = [NODE_COLORS.set0, NODE_COLORS.ws1, NODE_COLORS.ws2, NODE_COLORS.ws3];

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

  const color =
    previewState === 'preview_add' ? NODE_COLORS.previewAdd
      : previewState === 'preview_remove' ? NODE_COLORS.previewRemove
        : diffState === 'added_planned' ? NODE_COLORS.diffAdd
          : diffState === 'removed_live' ? NODE_COLORS.diffRespec
            : isAscAllocated ? NODE_COLORS.ascendancy
              : SET_NODE_COLORS[effectiveSet] || NODE_COLORS.unallocatedStroke;

  const variantEffectId =
    stagedAdd?.variant_effect_id != null
      ? Number(stagedAdd.variant_effect_id)
      : !stagedRemove
        ? (viewState.variants.get(id) ?? null)
        : null;
  const socketedJewelKey = allocated && !stagedRemove ? (viewState.jewels?.get(id) ?? null) : null;
  return {
    id, allocated, baseAllocated: baseSet !== null || isAscAllocated, set: effectiveSet,
    isStart, isAscStart, isAscendancy: isAscAllocated, isAnointed, attributeChoice,
    variantEffectId, socketedJewelKey, diffState, previewState, color,
  };
}

export function buildEvalPreviewRequest(pendingAdd, pendingRemove, milestone = null) {
  const add_nodes = [];
  for (const entry of pendingAdd.values()) {
    const item = { id: Number(entry.id), weapon_set: Number(entry.weapon_set ?? 0) };
    if (entry.attribute) item.attribute = entry.attribute;
    if (entry.variant_effect_id != null) item.variant_effect_id = Number(entry.variant_effect_id);
    add_nodes.push(item);
  }
  add_nodes.sort((a, b) => a.id - b.id);
  const remove_nodes = Array.from(pendingRemove).map(Number).sort((a, b) => a - b);
  const body = { add_nodes, remove_nodes };
  if (milestone) body.milestone = milestone;
  return body;
}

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
  const variants = { ...(treeState?.variants || {}) };

  for (const id of pendingRemove) {
    const nid = Number(id);
    set0.delete(nid); ws1.delete(nid); ws2.delete(nid); ws3.delete(nid);
    attrs.str.delete(nid); attrs.dex.delete(nid); attrs.int.delete(nid);
    delete variants[String(nid)];
    delete variants[nid];
  }

  for (const entry of pendingAdd.values()) {
    const nid = Number(entry.id);
    set0.delete(nid); ws1.delete(nid); ws2.delete(nid); ws3.delete(nid);
    const ws = Number(entry.weapon_set ?? 0);
    if (ws === 1) ws1.add(nid);
    else if (ws === 2) ws2.add(nid);
    else if (ws === 3) ws3.add(nid);
    else set0.add(nid);
    if (entry.attribute && attrs[entry.attribute]) {
      attrs.str.delete(nid); attrs.dex.delete(nid); attrs.int.delete(nid);
      attrs[entry.attribute].add(nid);
    }
    if (entry.variant_effect_id != null) variants[String(nid)] = Number(entry.variant_effect_id);
  }

  const sortNum = (s) => Array.from(s).sort((a, b) => a - b);
  const payload = {
    set0: sortNum(set0), weapon_set_1: sortNum(ws1), weapon_set_2: sortNum(ws2), weapon_set_3: sortNum(ws3),
    attributes: { str: sortNum(attrs.str), dex: sortNum(attrs.dex), int: sortNum(attrs.int) },
    variants,
  };
  if (milestone) payload.milestone = milestone;
  return payload;
}

export function isInfiniteValue(value) {
  if (value === Infinity || value === -Infinity) return true;
  if (typeof value === 'string') {
    const s = value.trim().toLowerCase();
    return s === 'inf' || s === '+inf' || s === 'infinity' || s === '-inf' || s === '-infinity';
  }
  return false;
}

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

const VERDICT_TONES = Object.freeze({
  upgrade: 'good', pass: 'good', legal: 'good', full: 'good',
  warning: 'warn', warn: 'warn', partial: 'warn', sidegrade: 'warn',
  downgrade: 'bad', fail: 'bad', illegal: 'bad', none: 'bad',
});

export function formatVerdictBadge(verdict) {
  const v = String(verdict || 'sidegrade').toLowerCase();
  return { text: v.toUpperCase(), tone: VERDICT_TONES[v] || 'neutral' };
}

export function formatAnointRecipe(recipe) {
  if (!Array.isArray(recipe) || recipe.length === 0) return [];
  return recipe.map((item) =>
    String(item)
      .replace(/([a-z])([A-Z])/g, '$1 $2')
      .trim()
  );
}

export function formatUnlockConstraints(unlockConstraints, nodeById = null) {
  if (!unlockConstraints) return [];
  const fmtNode = (nid) => {
    const target = nodeById?.get(nid);
    return target ? `Requires node: ${target.name} (#${nid})` : `Requires node #${nid}`;
  };
  if (Array.isArray(unlockConstraints)) {
    return unlockConstraints.map((entry) => {
      if (typeof entry === 'number' || /^\d+$/.test(String(entry))) return fmtNode(Number(entry));
      if (typeof entry === 'object' && entry !== null) {
        return entry.label || entry.message || JSON.stringify(entry);
      }
      return String(entry);
    });
  }
  if (typeof unlockConstraints === 'object') {
    const out = Array.isArray(unlockConstraints.nodes)
      ? unlockConstraints.nodes.map((nid) => fmtNode(Number(nid)))
      : [];
    if (unlockConstraints.ascendancy) out.push(`Requires ascendancy: ${unlockConstraints.ascendancy}`);
    return out;
  }
  return [String(unlockConstraints)];
}

export function cleanStatText(line) {
  if (!line) return '';
  return String(line).replace(/\[(?:[^|\]]+\|)?([^\]]+)\]/g, '$1');
}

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
    const maxNames = rarity === 'NORMAL' || rarity === 'MAGIC' ? 1 : 2;
    if (names.length >= maxNames) break;
  }
  return {
    rarity,
    title: names.length >= 2 ? names[0] : null,
    baseName: names.length >= 2 ? names[1] : names[0] || 'Unknown Item',
    lines,
  };
}

