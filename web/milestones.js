export const MILESTONES_ORDER = [
  'act1',
  'act2',
  'act3',
  'act4',
  'act5',
  'act6',
  'early-maps',
  'endgame',
];

export const MILESTONE_LABELS = {
  act1: 'Act 1',
  act2: 'Act 2',
  act3: 'Act 3',
  act4: 'Act 4',
  act5: 'Act 5',
  act6: 'Act 6',
  'early-maps': 'Early Maps',
  endgame: 'Endgame',
};

export const MILESTONE_SHORT_LABELS = {
  act1: 'A1',
  act2: 'A2',
  act3: 'A3',
  act4: 'A4',
  act5: 'A5',
  act6: 'A6',
  'early-maps': 'Maps',
  endgame: 'End',
};

export const MILESTONE_META = Object.freeze({
  act1: Object.freeze({ act: 1, level: 16, maxGemLevel: 5, maxSupportTier: 1, maxSupportGems: 2, resPenalty: 0, ascendancyPoints: 0, allowLineage: false, allowAscendancy: false, shortBtn: '1' }),
  act2: Object.freeze({ act: 2, level: 32, maxGemLevel: 9, maxSupportTier: 2, maxSupportGems: 2, resPenalty: -10, ascendancyPoints: 2, allowLineage: false, allowAscendancy: true, shortBtn: '2' }),
  act3: Object.freeze({ act: 3, level: 40, maxGemLevel: 10, maxSupportTier: 3, maxSupportGems: 3, resPenalty: -20, ascendancyPoints: 2, allowLineage: false, allowAscendancy: true, shortBtn: '3' }),
  act4: Object.freeze({ act: 4, level: 53, maxGemLevel: 13, maxSupportTier: 4, maxSupportGems: 3, resPenalty: -30, ascendancyPoints: 4, allowLineage: false, allowAscendancy: true, shortBtn: '4' }),
  act5: Object.freeze({ act: 5, level: 60, maxGemLevel: 14, maxSupportTier: 5, maxSupportGems: 3, resPenalty: -40, ascendancyPoints: 4, allowLineage: false, allowAscendancy: true, shortBtn: '5' }),
  act6: Object.freeze({ act: 6, level: 62, maxGemLevel: 14, maxSupportTier: 5, maxSupportGems: 3, resPenalty: -50, ascendancyPoints: 4, allowLineage: false, allowAscendancy: true, shortBtn: '6' }),
  'early-maps': Object.freeze({ act: 6, level: 78, maxGemLevel: 18, maxSupportTier: 99, maxSupportGems: 4, resPenalty: -60, ascendancyPoints: 6, allowLineage: true, allowAscendancy: true, shortBtn: 'Maps' }),
  endgame: Object.freeze({ act: 6, level: 92, maxGemLevel: 20, maxSupportTier: 99, maxSupportGems: 5, resPenalty: -60, ascendancyPoints: 8, allowLineage: true, allowAscendancy: true, shortBtn: 'End' }),
});

const PASS4_FLOORS = {
  balanced: {
    act1: { phys: 250, elem: 350, chaos: 200, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 550, elem: 850, chaos: 400, elem_res: 20, chaos_res: -75, overcap: 0, recovery_pct: 0 },
    act3: { phys: 900, elem: 1500, chaos: 700, elem_res: 35, chaos_res: -50, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1500, elem: 2800, chaos: 1100, elem_res: 50, chaos_res: -30, overcap: 0, recovery_pct: 0 },
    act5: { phys: 2000, elem: 4000, chaos: 1500, elem_res: 60, chaos_res: -15, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2500, elem: 5000, chaos: 1800, elem_res: 70, chaos_res: 0, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 4500, elem: 10000, chaos: 3500, elem_res: 75, chaos_res: 25, overcap: 0, recovery_pct: 10 },
    endgame: { phys: 8000, elem: 20000, chaos: 8000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 15 },
  },
  relaxed: {
    act1: { phys: 300, elem: 450, chaos: 250, elem_res: 10, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 650, elem: 1100, chaos: 500, elem_res: 25, chaos_res: -65, overcap: 0, recovery_pct: 0 },
    act3: { phys: 1100, elem: 1900, chaos: 900, elem_res: 45, chaos_res: -30, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1800, elem: 3400, chaos: 1400, elem_res: 55, chaos_res: -15, overcap: 0, recovery_pct: 0 },
    act5: { phys: 2500, elem: 4800, chaos: 1800, elem_res: 65, chaos_res: 0, overcap: 0, recovery_pct: 0 },
    act6: { phys: 3000, elem: 6000, chaos: 2200, elem_res: 72, chaos_res: 10, overcap: 0, recovery_pct: 5 },
    'early-maps': { phys: 5500, elem: 12500, chaos: 4500, elem_res: 75, chaos_res: 40, overcap: 15, recovery_pct: 12 },
    endgame: { phys: 10000, elem: 25000, chaos: 12000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 18 },
  },
  active: {
    act1: { phys: 200, elem: 300, chaos: 150, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 450, elem: 700, chaos: 350, elem_res: 15, chaos_res: -80, overcap: 0, recovery_pct: 0 },
    act3: { phys: 750, elem: 1250, chaos: 600, elem_res: 30, chaos_res: -60, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1250, elem: 2300, chaos: 950, elem_res: 45, chaos_res: -40, overcap: 0, recovery_pct: 0 },
    act5: { phys: 1650, elem: 3300, chaos: 1250, elem_res: 55, chaos_res: -25, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2000, elem: 4200, chaos: 1500, elem_res: 65, chaos_res: -10, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 3800, elem: 8500, chaos: 3000, elem_res: 75, chaos_res: 15, overcap: 0, recovery_pct: 8 },
    endgame: { phys: 6000, elem: 18000, chaos: 7000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 12 },
  },
};

export function getFallbackFloors(profile = 'balanced', milestone = 'endgame') {
  const p = PASS4_FLOORS[profile] || PASS4_FLOORS.balanced;
  return p[milestone] || p.endgame;
}

export function normalizeMilestone(milestone, fallback = 'endgame') {
  const clean = String(milestone || '').trim().toLowerCase();
  return MILESTONES_ORDER.includes(clean) ? clean : fallback;
}

export function getMilestoneMeta(milestone = 'endgame') {
  return MILESTONE_META[normalizeMilestone(milestone)] || MILESTONE_META.endgame;
}

export function stepMilestone(current, delta, allowedList = MILESTONES_ORDER) {
  const ordered = Array.isArray(allowedList) && allowedList.length
    ? MILESTONES_ORDER.filter((m) => allowedList.includes(m))
    : MILESTONES_ORDER;
  if (!ordered.length) return normalizeMilestone(current);
  const idx = ordered.indexOf(normalizeMilestone(current, ordered[0]));
  const baseIdx = idx >= 0 ? idx : 0;
  const nextIdx = Math.max(0, Math.min(ordered.length - 1, baseIdx + Math.sign(delta || 0)));
  return ordered[nextIdx];
}

export function formatMilestoneFilterSummary(milestone = 'endgame') {
  const ms = normalizeMilestone(milestone);
  const meta = getMilestoneMeta(ms);
  const label = MILESTONE_LABELS[ms] || ms;
  const supPart = meta.allowLineage ? 'All Supports' : `Supports ≤ T${meta.maxSupportTier}`;
  return `${label} · Lv ≤ ${meta.level} · Gems ≤ L${meta.maxGemLevel} · ${supPart} · ≤ ${meta.maxSupportGems} sup`;
}

export function formatMilestoneSourceBadge(milestoneSource, specSource = 'planned') {
  if (specSource === 'live') return { label: 'Live Snapshot', tone: 'good' };
  const src = String(milestoneSource || '').toLowerCase();
  if (src === 'override_file' || src === 'overridefile' || (milestoneSource && typeof milestoneSource === 'object' && 'override_file' in milestoneSource)) {
    return { label: 'Custom Split', tone: 'gold' };
  }
  if (src === 'derived_prefix' || src === 'derivedprefix') {
    return { label: 'Derived Split', tone: 'info' };
  }
  return { label: 'Target Build', tone: 'neutral' };
}

function collectStagedNodes(stage) {
  const ids = new Set();
  if (!stage) return ids;
  for (const list of [stage.set0, stage.weapon_set_1, stage.weapon_set_2, stage.weapon_set_3, stage.ascendancy]) {
    if (!Array.isArray(list)) continue;
    for (const id of list) ids.add(Number(id));
  }
  return ids;
}

export function getNodeFirstMilestoneMap(stagedMilestones) {
  const firstByNode = new Map();
  if (!Array.isArray(stagedMilestones) || !stagedMilestones.length) return firstByNode;
  const byMs = new Map(stagedMilestones.map((s) => [s.milestone, s]));
  for (const ms of MILESTONES_ORDER) {
    const stage = byMs.get(ms);
    if (!stage) continue;
    for (const id of collectStagedNodes(stage)) {
      if (!firstByNode.has(id)) firstByNode.set(id, ms);
    }
  }
  return firstByNode;
}

export function getPreviousMilestoneNodes(stagedMilestones, activeMilestone) {
  const prevIds = new Set();
  if (!Array.isArray(stagedMilestones) || !stagedMilestones.length) return prevIds;
  const activeIdx = MILESTONES_ORDER.indexOf(normalizeMilestone(activeMilestone));
  if (activeIdx <= 0) return prevIds;
  const byMs = new Map(stagedMilestones.map((s) => [s.milestone, s]));
  for (let i = activeIdx - 1; i >= 0; i -= 1) {
    const stage = byMs.get(MILESTONES_ORDER[i]);
    if (stage) return collectStagedNodes(stage);
  }
  return prevIds;
}

export function filterRecordsByMilestone(records, milestone, { includeAll = false } = {}) {
  const list = Array.isArray(records) ? records : [];
  if (includeAll || !milestone) return list;
  const target = normalizeMilestone(milestone, '');
  if (!target) return list;
  return list.filter((rec) => {
    const recMs = String(rec?.milestone || '').trim().toLowerCase();
    return !recMs || recMs === target;
  });
}

export function readSavedActSplit(slug, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return null;
  try {
    const raw = storage.getItem(`poe2lab.actSplit.${slug}`);
    return raw && MILESTONES_ORDER.includes(raw) ? raw : null;
  } catch {
    return null;
  }
}

export function writeSavedActSplit(slug, milestone, storage = globalThis.window?.localStorage) {
  if (!slug || !milestone || !storage) return;
  const norm = normalizeMilestone(milestone, '');
  if (!norm) return;
  try {
    storage.setItem(`poe2lab.actSplit.${slug}`, norm);
  } catch {}
}
