import test from 'node:test';
import assert from 'node:assert/strict';
import {
  COMPANION_HUD_CORNER_OPTIONS,
  formatPoe2DisplayModeLabel,
  mountCompanionHudControls,
  normalizeCompanionHudCorner,
  playBrowserHudChime,
  renderCompanionHudDisplayNotice,
  resolveCompanionHudChime,
} from './panels/companion_hud_controls.js';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  NODE_COLORS,
  VALID_NODE_KINDS,
  buildEffectiveTreePayload,
  buildEvalPreviewRequest,
  cleanStatText,
  computeLivePlannedDiff,
  computeOrbitArcGeometry,
  computeTreeBounds,
  escapeHtml,
  fitBoundsCamera,
  formatAnointRecipe,
  formatAscendancyName,
  formatCompactNumber,
  formatSignedDelta,
  formatSkillRole,
  formatUnlockConstraints,
  formatVerdictBadge,
  getMilestoneViewState,
  getNodeVisualSpec,
  isPointerOutsideRect,
  parseRawItemHeader,
  resolveNodeAllocation,
  resolveRovingIndex,
  screenToWorld,
  worldToScreen,
  zoomCameraAtPoint,
} from './core.js';
import {
  MILESTONES_ORDER,
  MILESTONE_LABELS,
  MILESTONE_SHORT_LABELS,
  filterRecordsByMilestone,
  formatMilestoneFilterSummary,
  getFallbackFloors,
  getMilestoneMeta,
  getNodeFirstMilestoneMap,
  getPreviousMilestoneNodes,
  stepMilestone,
} from './milestones.js';

import { ApiError, createApiClient, detectBootstrapMode } from './api.js';
import {
  loadGameAssets,
  resolveEntityIcon,
  resolveItemArt,
  resolveRuneIcon,
  resolveSkillIcon,
  resolveSupportArt,
  setGameAssetsForTest,
} from './game_assets.js';
import {
  isTwoHandBlockingOffhand,
  renderGearCardsHtml,
  renderGearPaperdollHtml,
} from './panels/gear_paperdoll.js';
import {
  extractSlotRunesMap,
  parseDetailedPoeItem,
  renderPoeItemTooltipHtml,
} from './panels/item_tooltip.js';
import {
  CLIENT_LOG_ENDPOINT,
  createClientLogger,
  installGlobalClientLogger,
} from './client_log.js';
import {
  COMPANION_SSE_EVENTS,
  applyCompanionSseEvent,
  createCompanionClient,
  createDefaultCompanionState,
  formatAutoInstallSummary,
  formatCompanionZone,
  formatLootEvalNotification,
  formatPendingDeathToast,
  formatShareCodeBanner,
  formatUpstreamUpdateToast,
  getCompanionIndicator,
  hasCompanionAlert,
  renderShareBannerHtml,
  renderUpstreamCardHtml,
  renderUpstreamQualificationHtml,
  summarizeUpstreamQualification,
  upstreamUpdateKey,
} from './companion_api.js';
import {
  ATTRIBUTE_ICON_PATHS,
  computeMainCircleAngle,
  filterVisibleAscendancyPlates,
  resolveNodeFrameKey,
  resolveNodeIconPath,
  resolveNodeSpriteDimensions,
  resolveSkillSpriteLookupKeys,
  splitRequiredAtlasNames,
} from './tree-sprite-spec.js';
import {
  buildDerivedAllocState,
  createNodeSpatialIndex,
  filterPreparedTreeNodes,
  prepareTreeGeometry,
  querySpatialHitNode,
} from './tree-spatial.js';
import { buildNodeTooltipHtml, buildPreviewHudHtml } from './tree-hud.js';
import {
  buildProgressionClusterGroups,
  buildProgressionStepByNodeMap,
  isTreeStepChecked,
  loadSavedTreeChecks,
  renderTreeProgressionHtml,
  resolveTreeProgression,
  saveTreeChecks,
} from './panels/tree_progression_view.js';
import { mountActSplitBar } from './panels/act_bar.js';
import { mountExplorerPanel } from './panels/explorer.js';
import { createTreeSpriteStore } from './tree-sprites.js';
import { computeSceneBlit } from './tree-scene.js';
import { isEditableTarget } from './app.js';
import { formatCharacterOptionLabel, normalizeLayoutMode } from './panels/header.js';
import { buildDeathRecapPrefill, getDeathEntryKey, mountCopilotPanel } from './panels/copilot.js';
import { extractGearCardModLines, mountGearPanel } from './panels/gear.js';
import { formatWeaponSetsLabel, mountSkillsPanel } from './panels/skills.js';
import { renderSupportReportHtml } from './panels/skills_gear_reports.js';
import {
  isRoadmapStepChecked,
  loadSavedRoadmapChecks,
  renderSkillRoadmapHtml,
  resolveSkillRoadmap,
  saveRoadmapChecks,
} from './panels/skill_roadmap.js';
import { formatMaxHitRatioMeta, mountStatsPanel } from './panels/stats.js';
import { buildAuditFixes, formatCountLabel } from './panels/stats_audit.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

function buildTestFixture() {
  const nodes = [
    { id: 54447, string_id: 'witch_start', name: 'Witch', x: 0, y: 0, kind: 'class_start', stats: [], coverage: 'full' },
    { id: 51184, string_id: 'spell_damage_small', name: 'Spell Damage', x: 100, y: 0, kind: 'small', stats: ['12% increased Spell Damage'], coverage: 'full' },
    { id: 22419, string_id: 'life_recoup_small', name: 'Life Recoup', x: 0, y: 100, kind: 'small', stats: ['6% of Damage taken Recouped as Life'], coverage: 'full' },
    { id: 57513, string_id: 'eldritch_battery', name: 'Eldritch Battery', x: 240, y: 120, kind: 'keystone', stats: ['Converts all Energy Shield to Mana'], coverage: 'full' },
    { id: 42077, string_id: 'sanguine_notable', name: 'Open Mind', x: -160, y: 140, kind: 'notable', stats: ['25% increased Mana Regeneration Rate'], anoint_recipe: ['LiquidEnvy', 'DilutedLiquidGreed'], coverage: 'full' },
    { id: 13511, string_id: 'jewel_socket_1', name: 'Jewel Socket', x: 280, y: -120, kind: 'jewel', stats: [], coverage: 'full' },
    { id: 60101, string_id: 'attr_highway_1', name: 'Attribute', x: 180, y: 0, kind: 'attribute', stats: ['+5 to any Attribute'], coverage: 'full' },
    { id: 59822, string_id: 'blood_mage_start', name: 'Blood Mage', x: -260, y: -220, kind: 'asc_start', ascendancy_id: 'Witch2', stats: [], coverage: 'full' },
    { id: 8415, string_id: 'sanguimancy', name: 'Sanguimancy', x: -340, y: -280, kind: 'notable', ascendancy_id: 'Witch2', stats: ['Skills gain a Base Life Cost equal to Base Mana Cost'], coverage: 'full' },
    { id: 60201, string_id: 'ws1_branch', name: 'Fire Mastery', x: 320, y: 40, kind: 'small', stats: ['10% increased Fire Damage'], coverage: 'full' },
    { id: 60202, string_id: 'ws2_branch', name: 'Cold Mastery', x: 340, y: 90, kind: 'small', stats: ['10% increased Cold Damage'], coverage: 'full' },
    { id: 60301, string_id: 'variant_node', name: 'Variant', x: -120, y: -80, kind: 'variant', stats: ['Adaptive'], coverage: 'full' },
    { id: 60302, string_id: 'choice_node', name: 'Choice', x: -180, y: -80, kind: 'choice', stats: ['Choose one'], coverage: 'full' },
    { id: 60303, string_id: 'choice_opt', name: 'Choice Option', x: -220, y: -80, kind: 'choice_option', stats: ['Option A'], coverage: 'full' },
  ];
  const edges = [
    { from: 54447, to: 51184, orbit: 0, orbit_x: null, orbit_y: null },
    { from: 51184, to: 22419, orbit: 3, orbit_x: 0, orbit_y: 0 },
    { from: 51184, to: 57513, orbit: 0, orbit_x: null, orbit_y: null },
    { from: 59822, to: 8415, orbit: 0, orbit_x: null, orbit_y: null },
  ];
  const bounds = computeTreeBounds(nodes);
  const geometry = {
    tree_version: '1_0',
    class: 'Witch',
    ascendancy: 'Witch2',
    class_start_node_id: 54447,
    ascendancy_start_node_id: 59822,
    bounds,
    nodes,
    edges,
  };
  const treeState = {
    set0: [54447, 51184, 57513, 60101],
    weapon_set_1: [60201],
    weapon_set_2: [60202],
    weapon_set_3: [],
    ascendancy: [59822, 8415],
    anointed: [42077],
    attributes: { str: [], dex: [], int: [60101] },
    variants: {},
    allocation_order: [54447, 51184, 60101, 57513],
  };
  const character = {
    slug: 'witch-bloodmage-sanguine',
    display_name: 'Sanguine Blood Mage',
    class: 'Witch',
    ascendancy: 'Witch2',
    current_level: 92,
    current_milestone: 'endgame',
    guardrail_profile: 'balanced',
    active_spec: 'spec.toml',
  };
  const overview = {
    character,
    milestone: 'endgame',
    spec: {
      character: { class: 'Witch', ascendancy: 'Witch2', level: 91 },
      items: [
        {
          slot: 'Weapon 1',
          raw: 'Rarity: RARE\nBloodspike Spire\nAttuned Wand\nImplicits: 0\n+60% increased Spell Damage',
        },
      ],
    },
    tree_state: treeState,
    live_tree_diff: {
      only_in_planned: [57513],
      only_in_live: [22419],
      planned_total: 4,
      live_total: 4,
    },
    staged_milestones: [
      { milestone: 'act1', level: 16, set0: [54447, 51184], weapon_set_1: [], weapon_set_2: [], weapon_set_3: [], ascendancy: [] },
      { milestone: 'act2', level: 32, set0: [54447, 51184, 60101], weapon_set_1: [], weapon_set_2: [], weapon_set_3: [], ascendancy: [59822] },
      { milestone: 'act3', level: 40, set0: [54447, 51184, 60101], weapon_set_1: [], weapon_set_2: [], weapon_set_3: [], ascendancy: [59822] },
      { milestone: 'act4', level: 53, set0: [54447, 51184, 60101], weapon_set_1: [60201], weapon_set_2: [], weapon_set_3: [], ascendancy: [59822, 8415] },
      { milestone: 'act5', level: 60, set0: [54447, 51184, 60101], weapon_set_1: [60201], weapon_set_2: [], weapon_set_3: [], ascendancy: [59822, 8415] },
      { milestone: 'act6', level: 62, set0: [54447, 51184, 60101], weapon_set_1: [60201], weapon_set_2: [], weapon_set_3: [], ascendancy: [59822, 8415] },
      { milestone: 'early-maps', level: 78, set0: [54447, 51184, 60101, 57513], weapon_set_1: [60201], weapon_set_2: [60202], weapon_set_3: [], ascendancy: [59822, 8415] },
      { milestone: 'endgame', level: 92, set0: [54447, 51184, 60101, 57513], weapon_set_1: [60201], weapon_set_2: [60202], weapon_set_3: [], ascendancy: [59822, 8415] },
    ],
    eval: {
      headline: {
        full_dps: 168420.5,
        total_dps: 152000,
        combined_dps: 168420.5,
        life: 3200,
        energy_shield: 1400,
        mana: 900,
        total_ehp: 44120,
        phys_max_hit: 10840,
        fire_max_hit: 26900,
        cold_max_hit: 26900,
        lightning_max_hit: 26900,
        chaos_max_hit: 11200,
        fire_res: 76,
        cold_res: 75,
        lightning_res: 78,
        chaos_res: 75,
        spirit_unreserved: 24,
        mana_unreserved: 412,
        mana_regen: 48,
        life_regen: 120,
        str: 40,
        dex: 50,
        int: 210,
        crit_chance: 35,
        crit_multi: 320,
      },
    },
    audit: {
      passed: true,
      engine_unverified: false,
      profile: 'balanced',
      milestone: 'endgame',
      tree_legality: { legal: true, violations: [] },
      pass1_coverage: { passed: true, total_passives: 6, total_items: 1, total_gems: 1, core_mechanics: [], passive_issues: [], item_issues: [], gem_issues: [] },
      pass2_config: {
        passed: true,
        headline_min_uptime: 0.7,
        claims: [{ var: 'usePowerCharges', source_kind: 'gem', source_id: 'ProfaneRitual', uptime: 0.9, included_in_headline: true }],
        conditional_reviews: [],
      },
      pass3_starter_gear: { passed: true, item_level: 82, affix_count: 4, generated_items: [], build_enablers_declared: 0 },
      pass4_survivability: {
        passed: true,
        max_hits: [
          { damage_type: 'physical', max_hit: 10840, floor: 8000, passed: true, max_hit_to_enemy_damage_ratio: 3.39, enemy_damage: 3200 },
          { damage_type: 'fire', max_hit: 26900, floor: 20000, passed: true },
          { damage_type: 'cold', max_hit: 26900, floor: 20000, passed: true },
          { damage_type: 'lightning', max_hit: 26900, floor: 20000, passed: true },
          { damage_type: 'chaos', max_hit: 11200, floor: 8000, passed: true },
        ],
        ailment_answers: [],
      },
      pass5_resources: { passed: true, weapon_sets: [] },
      pass6_playability: {
        passed: true,
        clear_buttons: 1,
        max_clear_buttons: 2,
        active_combat_buttons: 2,
        max_active_combat_buttons: 4,
        skills: [{ label: 'Bonestorm', declared_role: 'CLEAR_PRIMARY', is_persistent_gem: false }],
      },
      findings: [],
    },
    deaths: [{ timestamp_utc: '2026-12-13T10:00:00Z', damage_type: 'physical', kind: 'hit', source: 'Boss Slam' }],
    loot_evals: [{ id: 'eval-1', item_name: 'Storm Wand', verdict: 'upgrade', dps_delta_pct: 7.4 }],
  };
  return {
    health: { ok: true, pob2_rev: 'abc1234', skilltree_rev: 'def5678', active_character: character.slug, server_version: '0.1.0' },
    characters: { active_slug: character.slug, characters: [character] },
    geometry,
    overview,
  };
}

function bruteHitTestNode(nodes, wx, wy, scale, spritesReady) {
  let best = null;
  let bestDistSq = Infinity;
  const minHitPx = 10 / Math.max(0.01, scale);
  for (const node of nodes) {
    if (!Number.isFinite(node.x) || !Number.isFinite(node.y)) continue;
    const hitR = spritesReady
      ? Math.max(resolveNodeSpriteDimensions(node).frameRadius * 1.08, minHitPx)
      : Math.max(getNodeVisualSpec(node.kind).radius * 1.45, minHitPx);
    const dx = wx - node.x;
    const dy = wy - node.y;
    const dSq = dx * dx + dy * dy;
    if (dSq <= hitR * hitR && dSq < bestDistSq) {
      bestDistSq = dSq;
      best = node;
    }
  }
  return best;
}

function bruteFilterTreeNodes(nodes, query, limit = 25) {
  const q = (query || '').trim().toLowerCase();
  if (!q) return { matchedIds: new Set(), results: [] };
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
  return {
    matchedIds: new Set(scored.map((s) => s.node.id)),
    results: scored.slice(0, limit).map((s) => s.node),
  };
}

const testFixture = buildTestFixture();

test('Syntax check: every .js and .mjs file under web/ passes node --check', () => {
  const files = [
    ...fs
      .readdirSync(__dirname)
      .filter((f) => f.endsWith('.js') || f.endsWith('.mjs'))
      .map((f) => path.join(__dirname, f)),
    ...fs
      .readdirSync(path.join(__dirname, 'panels'))
      .filter((f) => f.endsWith('.js'))
      .map((f) => path.join(__dirname, 'panels', f)),
  ];

  for (const file of files) {
    const res = spawnSync(process.execPath, ['--check', file], { encoding: 'utf8' });
    assert.equal(res.status, 0, `Syntax check failed for ${file}:\n${res.stderr}`);
  }
});

test('Test fixture covers all 10 node kinds, curved orbital edges, milestones, and overview shape', () => {
  const kinds = new Set(testFixture.geometry.nodes.map((n) => n.kind));
  for (const kind of VALID_NODE_KINDS) {
    assert.ok(kinds.has(kind), `missing node kind ${kind}`);
  }
  assert.equal(testFixture.geometry.class, 'Witch');
  assert.equal(testFixture.geometry.ascendancy, 'Witch2');
  assert.equal(testFixture.geometry.class_start_node_id, 54447);
  assert.equal(testFixture.geometry.ascendancy_start_node_id, 59822);
  assert.ok(testFixture.geometry.edges.some((e) => e.orbit_x !== null && e.orbit_y !== null));

  const milestoneNames = testFixture.overview.staged_milestones.map((m) => m.milestone);
  assert.deepEqual(milestoneNames, MILESTONES_ORDER);
  assert.deepEqual(MILESTONES_ORDER, ['act1', 'act2', 'act3', 'act4', 'act5', 'act6', 'early-maps', 'endgame']);
  for (const m of MILESTONES_ORDER) {
    assert.ok(MILESTONE_LABELS[m], `missing label for ${m}`);
    assert.ok(MILESTONE_SHORT_LABELS[m], `missing short label for ${m}`);
    for (const profile of ['balanced', 'relaxed', 'active']) {
      assert.ok(getFallbackFloors(profile, m).phys > 0, `missing fallback floor for ${profile}/${m}`);
    }
  }
  assert.ok(testFixture.overview.audit && testFixture.overview.audit.passed === true);
  assert.ok(testFixture.overview.deaths.length >= 1);
  assert.ok(testFixture.overview.loot_evals.length >= 1);
});

test('Geometry math: bounds, curved orbital arcs, degenerate fallbacks, camera zoom & hit-testing', () => {
  const bounds = computeTreeBounds(testFixture.geometry.nodes);
  assert.equal(bounds.min_x, testFixture.geometry.bounds.min_x);
  assert.equal(bounds.max_y, testFixture.geometry.bounds.max_y);

  const nA = { id: 1, x: 100, y: 0 };
  const nB = { id: 2, x: 0, y: 100 };
  const arc = computeOrbitArcGeometry(nA, nB, { from: 1, to: 2, orbit: 3, orbit_x: 0, orbit_y: 0 });
  assert.equal(arc.type, 'arc');
  assert.ok(Math.abs(arc.radius - 100) < 1e-6);
  assert.ok(arc.sweepAngle <= Math.PI);
  assert.equal(arc.anticlockwise, false);

  const nC = { id: 3, x: 0, y: -100 };
  const arcCCW = computeOrbitArcGeometry(nA, nC, { from: 1, to: 3, orbit: 3, orbit_x: 0, orbit_y: 0 });
  assert.equal(arcCCW.type, 'arc');
  assert.equal(arcCCW.anticlockwise, true);

  const curvedEdge = testFixture.geometry.edges.find((e) => e.orbit_x !== null && e.orbit_y !== null);
  const nodeMap = new Map(testFixture.geometry.nodes.map((n) => [n.id, n]));
  const realArc = computeOrbitArcGeometry(nodeMap.get(curvedEdge.from), nodeMap.get(curvedEdge.to), curvedEdge);
  assert.equal(realArc.type, 'arc');
  assert.ok(realArc.radius > 10);

  assert.equal(computeOrbitArcGeometry(nA, nB, { orbit_x: null, orbit_y: null }).type, 'line');
  assert.equal(computeOrbitArcGeometry(nA, { id: 4, x: -100, y: 0 }, { orbit_x: 0, orbit_y: 0 }).type, 'line');
  assert.equal(computeOrbitArcGeometry(nA, { id: 5, x: 500, y: 0 }, { orbit_x: 0, orbit_y: 0 }).type, 'line');

  const cam0 = fitBoundsCamera(bounds, 1000, 800, 60);
  const cursorScreen = { x: 320, y: 240 };
  const worldBefore = screenToWorld(cursorScreen.x, cursorScreen.y, cam0);
  const cam1 = zoomCameraAtPoint(cam0, cursorScreen.x, cursorScreen.y, 1.5);
  const worldAfter = screenToWorld(cursorScreen.x, cursorScreen.y, cam1);
  assert.ok(Math.abs(worldBefore.x - worldAfter.x) < 1e-6);
  assert.ok(Math.abs(worldBefore.y - worldAfter.y) < 1e-6);
  const backScreen = worldToScreen(worldAfter.x, worldAfter.y, cam1);
  assert.ok(Math.abs(backScreen.x - cursorScreen.x) < 1e-6);

  const sceneCam = { x: 1200, y: -700, scale: 0.1, viewW: 1512, viewH: 1312 };
  const liveCam = { x: 1350, y: -610, scale: 0.13, viewW: 1000, viewH: 800 };
  const blit = computeSceneBlit(sceneCam, liveCam);
  const probe = { x: 1500, y: -400 };
  const inScene = worldToScreen(probe.x, probe.y, sceneCam);
  const live = worldToScreen(probe.x, probe.y, liveCam);
  assert.ok(Math.abs(blit.x + inScene.x * blit.k - live.x) < 1e-6);
  assert.ok(Math.abs(blit.y + inScene.y * blit.k - live.y) < 1e-6);
  assert.equal(blit.covers, true);
  assert.equal(computeSceneBlit(sceneCam, { ...liveCam, x: sceneCam.x + 4000 }).covers, false);

  const spatial = createNodeSpatialIndex(testFixture.geometry.nodes, 256);
  const startNode = nodeMap.get(54447);
  const hit = querySpatialHitNode(spatial, startNode.x + 2, startNode.y - 2, 0.1, false);
  assert.equal(hit?.id, 54447);
  assert.equal(querySpatialHitNode(spatial, 999999, 999999, 0.1, false), null);

  for (const kind of VALID_NODE_KINDS) {
    const spec = getNodeVisualSpec(kind);
    assert.ok(spec.radius > 0 && spec.shape && spec.label);
  }
});

test('Live vs Planned diff, milestone scrubbing, allocation colors, and preview state merging', () => {
  const diffNull = computeLivePlannedDiff(null);
  assert.equal(diffNull.available, false);

  const diff = computeLivePlannedDiff(testFixture.overview.live_tree_diff);
  assert.equal(diff.available, true);
  assert.ok(diff.onlyInPlanned.has(57513));
  assert.ok(diff.onlyInLive.has(22419));

  const endgameView = getMilestoneViewState(testFixture.overview);
  assert.equal(endgameView.level, 91, 'the live tree shows the live sheet level, not the compared plan stage level');
  assert.ok(endgameView.set0.has(57513));

  const allocSet0 = resolveNodeAllocation(51184, endgameView, { classStartId: 54447 });
  assert.equal(allocSet0.color, NODE_COLORS.set0);

  const ws1Id = testFixture.overview.tree_state.weapon_set_1[0];
  const allocWs1 = resolveNodeAllocation(ws1Id, endgameView, { classStartId: 54447 });
  assert.equal(allocWs1.color, NODE_COLORS.ws1);

  const ws2Id = testFixture.overview.tree_state.weapon_set_2[0];
  const allocWs2 = resolveNodeAllocation(ws2Id, endgameView, { classStartId: 54447 });
  assert.equal(allocWs2.color, NODE_COLORS.ws2);

  const customWs3View = {
    ...endgameView,
    ws3: new Set([12345]),
  };
  assert.equal(resolveNodeAllocation(12345, customWs3View).color, NODE_COLORS.ws3);

  const allocAnoint = resolveNodeAllocation(42077, endgameView);
  assert.equal(allocAnoint.isAnointed, true);

  const allocDiffAdd = resolveNodeAllocation(57513, endgameView, { diffSets: diff, showDiff: true });
  assert.equal(allocDiffAdd.diffState, 'added_planned');
  assert.equal(allocDiffAdd.color, NODE_COLORS.diffAdd);

  const allocDiffRespec = resolveNodeAllocation(22419, endgameView, { diffSets: diff, showDiff: true });
  assert.equal(allocDiffRespec.diffState, 'removed_live');
  assert.equal(allocDiffRespec.color, NODE_COLORS.diffRespec);

  const pendingAdd = new Map([[999, { id: 999, weapon_set: 2, attribute: 'int' }]]);
  const pendingRemove = new Set([ws1Id]);
  const previewReq = buildEvalPreviewRequest(pendingAdd, pendingRemove, 'endgame');
  assert.deepEqual(previewReq, {
    add_nodes: [{ id: 999, weapon_set: 2, attribute: 'int' }],
    remove_nodes: [ws1Id],
    milestone: 'endgame',
  });

  const savePayload = buildEffectiveTreePayload(testFixture.overview.tree_state, pendingAdd, pendingRemove, 'endgame');
  assert.ok(savePayload.weapon_set_2.includes(999));
  assert.ok(!savePayload.weapon_set_1.includes(ws1Id));
  assert.ok(savePayload.attributes.int.includes(999));
});

test('Search filtering, tooltip formatters, escaping, and verdict badges', () => {
  const prepared = prepareTreeGeometry(testFixture.geometry);
  const search = filterPreparedTreeNodes(prepared.preparedNodes, 'Eldritch');
  assert.ok(search.matchedIds.has(57513));
  assert.equal(search.results[0].id, 57513);

  const statSearch = filterPreparedTreeNodes(prepared.preparedNodes, 'Recoup');
  assert.ok(statSearch.matchedIds.size >= 1);

  assert.equal(cleanStatText('[EnergyShield|Energy Shield]'), 'Energy Shield');
  assert.deepEqual(formatAnointRecipe(['LiquidEnvy', 'DilutedLiquidGreed']), ['Liquid Envy', 'Diluted Liquid Greed']);

  const nodeMap = new Map(testFixture.geometry.nodes.map((n) => [n.id, n]));
  const constraints = formatUnlockConstraints([8415], nodeMap);
  assert.equal(constraints[0], 'Requires node: Sanguimancy (#8415)');

  assert.equal(escapeHtml('<script>alert("x")</script>'), '&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;');
  assert.equal(formatCompactNumber(168420), '168.4K');
  assert.equal(formatSignedDelta(1240, 7.4), '+1,240 (+7.4%)');
  assert.equal(formatSignedDelta(124000, 18.2), '+124.0K (+18.2%)');
  assert.deepEqual(formatVerdictBadge('upgrade'), { text: 'UPGRADE', tone: 'good' });
  assert.deepEqual(formatVerdictBadge('warning'), { text: 'WARNING', tone: 'warn' });
  assert.deepEqual(formatVerdictBadge('downgrade'), { text: 'DOWNGRADE', tone: 'bad' });

  const parsed = parseRawItemHeader(testFixture.overview.spec.items[0].raw);
  assert.equal(parsed.rarity, 'RARE');
  assert.equal(parsed.title, 'Bloodspike Spire');
  assert.equal(parsed.baseName, 'Attuned Wand');
  assert.equal(getFallbackFloors('balanced', 'endgame').phys, 8000);
});

test('Bootstrap detection & live/offline API client conformance', async () => {
  const offlineWin = {
    __POE2LAB_BOOTSTRAP__: {
      offline: true,
      characters: testFixture.characters.characters,
      active_slug: testFixture.characters.active_slug,
      geometry: testFixture.geometry,
      overview: testFixture.overview,
    },
    location: { search: '' },
  };
  const offDet = detectBootstrapMode(offlineWin);
  assert.equal(offDet.mode, 'offline');

  let fetchCallsInOffline = 0;
  const offlineApi = createApiClient({
    mode: offDet.mode,
    bootstrap: offDet.bootstrap,
    fetchFn: async () => {
      fetchCallsInOffline += 1;
      throw new Error('fetch should never be called in offline mode');
    },
  });
  const offHealth = await offlineApi.getHealth();
  assert.equal(offHealth.offline, true);
  const offChars = await offlineApi.listCharacters();
  assert.equal(offChars.active_slug, 'witch-bloodmage-sanguine');
  const offGeom = await offlineApi.getTreeGeometry('Witch', 'Witch2');
  assert.equal(offGeom.class_start_node_id, 54447);
  const offOv = await offlineApi.getOverview('witch-bloodmage-sanguine');
  assert.equal(offOv.eval.headline.full_dps, 168420.5);
  assert.equal(fetchCallsInOffline, 0);

  await assert.rejects(() => offlineApi.evalPreview('witch-bloodmage-sanguine', {}), (err) => err instanceof ApiError && err.code === 'OFFLINE_READ_ONLY');
  await assert.rejects(() => offlineApi.saveLiveTree('witch-bloodmage-sanguine', {}), (err) => err instanceof ApiError && err.code === 'OFFLINE_READ_ONLY');

  const liveDet = detectBootstrapMode({ location: { search: '' } });
  assert.equal(liveDet.mode, 'live');

  const recorded = [];
  const liveApi = createApiClient({
    mode: 'live',
    fetchFn: async (url, init = {}) => {
      recorded.push({
        url,
        method: init.method || 'GET',
        body: init.body ? JSON.parse(init.body) : null,
      });
      if (url.endsWith('/live/tree')) {
        return new Response(
          JSON.stringify({ violations: [{ rule: 1, code: 'DISCONNECTED_NODE', node_ids: [99], message: 'Disconnected' }] }),
          { status: 422, headers: { 'Content-Type': 'application/json' } }
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    },
  });

  await liveApi.getHealth();
  await liveApi.listCharacters();
  await liveApi.createCharacter({ slug: 'test-char', class: 'Shadow' });
  await liveApi.setActiveCharacter('test-char');
  await liveApi.patchCharacter('test-char', { guardrail_profile: 'relaxed' });
  await liveApi.getTreeGeometry('Witch', 'Witch2');
  await liveApi.getOverview('test-char', { milestone: 'early-maps' });
  await liveApi.evalPreview('test-char', { add_nodes: [{ id: 100, weapon_set: 0 }], remove_nodes: [], milestone: 'endgame' });
  await liveApi.evalItem('test-char', { raw_text: 'Rarity: RARE', slot: 'Wand' });
  await liveApi.rankSupports('test-char', { group_index: 1, top: 15 });
  await liveApi.runSensitivity('test-char');
  await liveApi.exportBuild('test-char', { install: true, create_dir: true });
  await liveApi.logDeath('test-char', { damage_type: 'chaos', kind: 'dot', source: 'Viper', area_mods: [], notes: '' });
  await liveApi.searchIndex({ q: 'Bonestorm', kind: 'gem', limit: 20 });
  await liveApi.querySynergy({ mechanic: 'bleed', include_unverified: false, limit: 20 });

  await assert.rejects(
    () => liveApi.saveLiveTree('test-char', { set0: [99], weapon_set_1: [], weapon_set_2: [], weapon_set_3: [], attributes: { str: [], dex: [], int: [] }, variants: {} }),
    (err) => err instanceof ApiError && err.status === 422 && err.violations[0]?.code === 'DISCONNECTED_NODE'
  );

  assert.deepEqual(
    recorded.map((r) => `${r.method} ${r.url}`),
    [
      'GET /api/health',
      'GET /api/characters',
      'POST /api/characters',
      'POST /api/characters/active',
      'PATCH /api/characters/test-char',
      'GET /api/tree/geometry?class=Witch&ascendancy=Witch2',
      'GET /api/characters/test-char/overview?milestone=early-maps',
      'POST /api/characters/test-char/eval-preview',
      'POST /api/characters/test-char/item-eval',
      'POST /api/characters/test-char/supports',
      'POST /api/characters/test-char/sensitivity',
      'POST /api/characters/test-char/export',
      'POST /api/characters/test-char/deaths',
      'GET /api/search?q=Bonestorm&kind=gem&limit=20',
      'GET /api/synergy?mechanic=bleed&include_unverified=false&limit=20',
      'POST /api/characters/test-char/live/tree',
    ]
  );
});

test('All UI ES6 modules import cleanly without DOM globals and contain zero external CDN links', async () => {
  const [appMod, appChromeMod, hotReloadMod, compApiMod, compHudMod, compBarMod, spriteSpecMod, spatialMod, spritesMod, renderPassesMod, sceneMod, treeMod, actBarMod, headerMod, statsMod, roadmapOptsMod, roadmapMod, skillsMod, gearMod, copilotMod, explorerMod] = await Promise.all([
    import('./app.js'),
    import('./app_chrome.js'),
    import('./hot_reload.js'),
    import('./companion_api.js'),
    import('./panels/companion_hud_controls.js'),
    import('./panels/companion_bar.js'),
    import('./tree-sprite-spec.js'),
    import('./tree-spatial.js'),
    import('./tree-sprites.js'),
    import('./tree-render-passes.js'),
    import('./tree-scene.js'),
    import('./tree-canvas.js'),
    import('./panels/act_bar.js'),
    import('./panels/header.js'),
    import('./panels/stats.js'),
    import('./panels/skill_roadmap_options.js'),
    import('./panels/skill_roadmap.js'),
    import('./panels/skills.js'),
    import('./panels/gear.js'),
    import('./panels/copilot.js'),
    import('./panels/explorer.js'),
  ]);

  assert.equal(typeof appMod.bootstrapApp, 'function');
  assert.equal(typeof appChromeMod.createWorkbenchDataCache, 'function');
  assert.equal(typeof hotReloadMod.createHotReloadController, 'function');
  assert.equal(typeof compApiMod.createCompanionClient, 'function');
  assert.equal(typeof compHudMod.mountCompanionHudControls, 'function');
  assert.equal(typeof compBarMod.mountCompanionControls, 'function');
  assert.equal(typeof compBarMod.wireCompanionWorkbench, 'function');
  assert.equal(typeof spriteSpecMod.resolveNodeFrameKey, 'function');
  assert.equal(typeof spatialMod.createNodeSpatialIndex, 'function');
  assert.equal(typeof spritesMod.createTreeSpriteStore, 'function');
  assert.equal(typeof renderPassesMod.strokePreparedEdgeList, 'function');
  assert.equal(typeof sceneMod.createTreeSceneRenderer, 'function');
  assert.equal(typeof treeMod.mountSkillTreeCanvas, 'function');
  assert.equal(typeof actBarMod.mountActSplitBar, 'function');
  assert.equal(typeof headerMod.mountHeaderPanel, 'function');
  assert.equal(typeof statsMod.mountStatsPanel, 'function');
  assert.equal(typeof roadmapOptsMod.renderSkillRoadmapOptionsHtml, 'function');
  assert.equal(typeof roadmapMod.renderSkillRoadmapHtml, 'function');
  assert.equal(typeof skillsMod.mountSkillsPanel, 'function');
  assert.equal(typeof gearMod.mountGearPanel, 'function');
  assert.equal(typeof copilotMod.mountCopilotPanel, 'function');
  assert.equal(typeof explorerMod.mountExplorerPanel, 'function');

  const staticAssets = [
    fs.readFileSync(path.join(__dirname, 'index.html'), 'utf8'),
    fs.readFileSync(path.join(__dirname, 'styles.css'), 'utf8'),
  ];
  for (const content of staticAssets) {
    assert.equal(/https?:\/\//i.test(content), false, 'Found unexpected external URL in web static asset');
  }
});

test('Official tree sprite spec & offline base64 atlas store resolve frames, icons, plates, and zero-fetch offline bundles', () => {
  assert.equal(resolveNodeFrameKey({ kind: 'keystone' }, 'alloc'), 'frame:KeystoneFrameAllocated');
  assert.equal(resolveNodeFrameKey({ kind: 'notable' }, 'path'), 'frame:NotableFrameCanAllocate');
  assert.equal(resolveNodeFrameKey({ kind: 'small' }, 'unalloc'), 'frame:PSSkillFrame');
  assert.equal(resolveNodeFrameKey({ kind: 'small' }, 'alloc'), 'frame:PSSkillFrameActive');
  assert.equal(resolveNodeFrameKey({ kind: 'jewel' }, 'alloc'), 'frame:JewelFrameAllocated');
  assert.equal(
    resolveNodeFrameKey({ kind: 'jewel', ascendancy_id: 'Witch3' }, 'alloc'),
    'frame:JewelSocketAltActive'
  );
  assert.equal(
    resolveNodeFrameKey({ kind: 'notable', ascendancy_id: 'Witch2' }, 'alloc'),
    'frame:AscendancyFrameNotableAllocated'
  );
  assert.equal(
    resolveNodeFrameKey({ kind: 'notable', is_oracle: true }, 'unalloc'),
    'frame:OracleFrameNotableUnallocated'
  );
  assert.equal(
    resolveNodeFrameKey({ kind: 'notable', is_blighted: true }, 'alloc'),
    'frame:BlightedNotableFrameAllocated'
  );

  assert.equal(
    resolveNodeIconPath({ kind: 'attribute', icon: 'default.png' }, { attributeChoice: 'int' }),
    ATTRIBUTE_ICON_PATHS.int
  );
  assert.equal(
    resolveNodeIconPath(
      { kind: 'variant', icon: 'base.png', variant_effects: [{ effect_id: 99, icon: 'variant99.png' }] },
      { variantEffectId: 99 }
    ),
    'variant99.png'
  );
  assert.deepEqual(resolveSkillSpriteLookupKeys({ kind: 'keystone' }, 'k.png', true), [
    'keystoneActive:k.png',
    'notableActive:k.png',
    'normalActive:k.png',
  ]);
  assert.equal(resolveNodeSpriteDimensions({ kind: 'keystone' }).frameRadius, 120);
  assert.ok(Math.abs(computeMainCircleAngle({ x: 0, y: -1490.58 })) < 1e-6);

  const plates = [
    { ascendancy_id: 'Witch3', replaced_by: 'Witch3b', atlas: 'background-witch' },
    { ascendancy_id: 'Witch3b', replaces: 'Witch3', atlas: 'background-witch' },
    { ascendancy_id: 'Witch2', atlas: 'background-witch' },
  ];
  assert.deepEqual(
    filterVisibleAscendancyPlates(plates, 'Witch2').map((p) => p.ascendancy_id),
    ['Witch3', 'Witch2']
  );
  assert.deepEqual(
    filterVisibleAscendancyPlates(plates, 'Witch3b').map((p) => p.ascendancy_id),
    ['Witch3b', 'Witch2']
  );

  class FakeImage {
    set src(val) {
      this._src = val;
      if (this.onload) this.onload();
    }
    get src() {
      return this._src;
    }
  }

  let fetchCalls = 0;
  const offlineAssets = {
    manifests: {
      frame: { frames: { 'frame:NotableFrameAllocated': { frame: { x: 1, y: 2, w: 76, h: 76 } } } },
      skills: { frames: { 'notableActive:Art/test.png': { frame: { x: 10, y: 20, w: 49, h: 49 } } } },
      'skills-disabled': { frames: { 'notableInactive:Art/test.png': { frame: { x: 10, y: 20, w: 49, h: 49 } } } },
      'background-witch': { frames: { 'classWitch:Class2': { frame: { x: 0, y: 0, w: 1500, h: 1500 } } } },
    },
    images: {
      frame: 'data:image/webp;base64,UklGRg==',
      skills: 'data:image/webp;base64,UklGRg==',
      'skills-disabled': 'data:image/webp;base64,UklGRg==',
      'background-witch': 'data:image/webp;base64,UklGRg==',
    },
  };
  const store = createTreeSpriteStore({
    isOffline: true,
    offlineAssets,
    fetchFn: async () => {
      fetchCalls += 1;
      throw new Error('unexpected fetch in offline sprite store');
    },
    ImageCtor: FakeImage,
  });
  store.ensureForGeometry({
    backgrounds: { center: { atlas: 'background-witch' }, ascendancies: plates },
  });
  assert.equal(fetchCalls, 0);
  assert.equal(store.hasCoreReady(), true);
  assert.equal(store.getSprite('frame', 'frame:NotableFrameAllocated')?.w, 76);
  assert.equal(store.getSkillSprite({ kind: 'notable' }, 'Art/test.png', true)?.w, 49);
  const split = splitRequiredAtlasNames(
    { backgrounds: { center: { atlas: 'background-witch' }, ascendancies: plates } },
    { isOffline: false }
  );
  assert.ok(split.priority.concat(split.deferred).includes('background-witch'));
});

test('Panel formatting helpers: human ascendancy names, skill roles, weapon sets, gear mod stripping, pluralization, and Pass 0 blocked state', () => {
  assert.equal(formatAscendancyName('Sorceress3', 'Sorceress'), 'Disciple of Varashta');
  assert.equal(formatAscendancyName('Witch2', 'Witch'), 'Blood Mage');
  assert.equal(formatAscendancyName('Witch3b'), 'Abyssal Lich');
  assert.equal(formatAscendancyName(''), '');

  const sorcLabel = formatCharacterOptionLabel({
    slug: 'sorc-varashta',
    display_name: 'Zero-Djinn Varashta Cannon',
    class: 'Sorceress',
    ascendancy: 'Sorceress3',
    current_level: 16,
  });
  assert.ok(sorcLabel.includes('Disciple of Varashta'));
  assert.ok(sorcLabel.includes('Lv16'));
  assert.equal(sorcLabel.includes('Sorceress3'), false);

  const baseLabel = formatCharacterOptionLabel({
    slug: 'new-witch',
    class: 'Witch',
    ascendancy: '',
    current_level: 1,
  });
  assert.equal(baseLabel, 'new-witch (Lv1 · Witch)');

  assert.equal(formatSkillRole('CLEAR_PRIMARY'), 'Clear');
  assert.equal(formatSkillRole('BOSS'), 'Boss');
  assert.equal(formatSkillRole('MAINTENANCE_BUFF'), 'Buff');
  assert.equal(formatSkillRole('maintenance_buff:10s'), 'Buff');
  assert.equal(formatSkillRole('DEBUFF'), 'Debuff');
  assert.equal(formatSkillRole('UTILITY'), 'Utility');
  assert.equal(formatWeaponSetsLabel([1]), 'WS 1');
  assert.equal(formatWeaponSetsLabel([1, 2]), 'WS 1+2');

  const rawItem = [
    'Item Class: Wands',
    'Rarity: RARE',
    'Ember Rod',
    'Dueling Wand',
    'Quality: 20',
    'LevelReq: 61',
    'Sockets: S S',
    'Implicits: 1',
    '--------',
    '{tags:caster}+72% increased Spell Damage',
    '+3 to Level of all Fire Spell Skills',
  ].join('\n');
  assert.deepEqual(extractGearCardModLines(rawItem), [
    '+72% increased Spell Damage',
    '+3 to Level of all Fire Spell Skills',
  ]);

  assert.equal(formatCountLabel(1, 'claim'), '1 claim');
  assert.equal(formatCountLabel(0, 'claim'), '0 claims');
  assert.equal(formatCountLabel(3, 'claim'), '3 claims');
  assert.equal(formatCountLabel(1, 'affix', 'affixes'), '1 affix');
  assert.equal(formatCountLabel(4, 'affix', 'affixes'), '4 affixes');

  const ratioMeta = formatMaxHitRatioMeta({
    damage_type: 'physical',
    max_hit_to_enemy_damage_ratio: 3.39,
    enemy_damage: 3200,
  });
  assert.equal(ratioMeta.label, '3.39× vs hit');
  assert.ok(ratioMeta.title.includes('3.39×'));
  assert.ok(ratioMeta.title.includes('3,200'));

  const listeners = new Map();
  const makeChip = (key, disabled = false) => {
    const attrs = {
      'aria-expanded': 'false',
      ...(disabled ? { 'aria-disabled': 'true' } : {}),
    };
    const el = {
      dataset: { auditPass: key },
      focused: false,
      getAttribute: (name) => attrs[name] ?? null,
      setAttribute: (name, value) => {
        attrs[name] = String(value);
      },
      focus: () => {
        el.focused = true;
      },
      closest: (sel) => {
        if (sel === '[data-audit-pass]') return el;
        if (sel === '[data-audit-card]') return statsBox;
        return null;
      },
    };
    return el;
  };
  const makePanel = (key) => {
    const el = {
      dataset: { auditPanel: key },
      hidden: 'until-found',
      removeAttribute: (name) => {
        if (name === 'hidden') el.hidden = false;
      },
      closest: (sel) => {
        if (sel === '[data-audit-panel]') return el;
        if (sel === '[data-audit-card]') return statsBox;
        return null;
      },
    };
    return el;
  };
  let mockChips = ['p1', 'p2', 'p3', 'p4', 'p5', 'p6'].map((k) => makeChip(k));
  let mockPanels = ['p1', 'p2', 'p3', 'p4', 'p5', 'p6'].map((k) => makePanel(k));
  const statsBox = {
    innerHTML: '',
    addEventListener: (type, fn) => listeners.set(type, fn),
    querySelectorAll: (sel) => {
      if (sel === '[data-audit-pass]') return mockChips;
      if (sel === '[data-audit-panel]') return mockPanels;
      return [];
    },
    querySelector: (sel) => {
      const m = /^\[data-audit-pass="([^"]+)"\]$/.exec(sel);
      return m ? mockChips.find((c) => c.dataset.auditPass === m[1]) || null : null;
    },
  };
  const statsPanel = mountStatsPanel(statsBox);
  statsPanel.render(testFixture.overview);
  assert.ok(statsBox.innerHTML.includes('data-audit-chip-bar'));
  assert.ok(statsBox.innerHTML.includes('1 claim'));
  assert.equal(statsBox.innerHTML.includes('1 claims'), false);
  assert.ok(statsBox.innerHTML.includes('3.39× vs hit'));
  assert.equal((statsBox.innerHTML.match(/hidden="until-found"/g) || []).length, 6);

  listeners.get('click')({ target: mockChips[1] });
  assert.equal(mockChips[1].getAttribute('aria-expanded'), 'true');
  assert.equal(mockPanels[1].hidden, false);
  assert.equal(mockPanels[0].hidden, 'until-found');

  listeners.get('click')({ target: mockChips[3] });
  assert.equal(mockChips[1].getAttribute('aria-expanded'), 'false');
  assert.equal(mockChips[3].getAttribute('aria-expanded'), 'true');
  assert.equal(mockPanels[1].hidden, 'until-found');
  assert.equal(mockPanels[3].hidden, false);

  listeners.get('click')({ target: mockChips[3] });
  assert.equal(mockChips[3].getAttribute('aria-expanded'), 'false');
  assert.equal(mockPanels[3].hidden, 'until-found');

  listeners.get('beforematch')({ target: mockPanels[4] });
  assert.equal(mockChips[4].getAttribute('aria-expanded'), 'true');
  assert.equal(mockPanels[4].hidden, false);

  let escPrevented = false;
  listeners.get('keydown')({
    key: 'Escape',
    target: mockPanels[4],
    preventDefault: () => {
      escPrevented = true;
    },
  });
  assert.equal(escPrevented, true);
  assert.equal(mockChips[4].getAttribute('aria-expanded'), 'false');
  assert.equal(mockPanels[4].hidden, 'until-found');
  assert.equal(mockChips[4].focused, true);

  const pass0FailOverview = {
    ...testFixture.overview,
    audit: {
      passed: false,
      engine_unverified: false,
      profile: 'balanced',
      milestone: 'act1',
      tree_legality: {
        legal: false,
        violations: [{ rule: 3, code: 'POINT_BUDGET_EXCEEDED', message: 'Allocated 24 points > budget 18' }],
      },
      pass1_coverage: null,
      pass2_config: null,
      pass3_starter_gear: null,
      pass4_survivability: null,
      pass5_resources: null,
      pass6_playability: null,
      findings: [{ pass: 0, severity: 'error', code: 'POINT_BUDGET_EXCEEDED', message: '[Tree Rule 3] Allocated 24 points > budget 18' }],
    },
  };
  statsPanel.render(pass0FailOverview);
  assert.ok(statsBox.innerHTML.includes('data-tree-legality-banner'));
  assert.ok(statsBox.innerHTML.includes('POINT_BUDGET_EXCEEDED'));
  assert.equal(statsBox.innerHTML.includes('data-audit-panel'), false);
  for (let i = 1; i <= 6; i += 1) {
    assert.ok(statsBox.innerHTML.includes(`Pass ${i} ·`), `Expected blocked chip for Pass ${i}`);
  }
  assert.equal((statsBox.innerHTML.match(/BLOCKED/g) || []).length >= 6, true);
  mockChips = ['p1', 'p2', 'p3', 'p4', 'p5', 'p6'].map((k) => makeChip(k, true));
  mockPanels = [];
  listeners.get('click')({ target: mockChips[0] });
  assert.equal(mockChips[0].getAttribute('aria-expanded'), 'false');

  assert.equal(isEditableTarget({ tagName: 'INPUT' }), true);
  assert.equal(isEditableTarget({ tagName: 'TEXTAREA' }), true);
  assert.equal(isEditableTarget({ tagName: 'SELECT' }), true);
  assert.equal(isEditableTarget({ tagName: 'DIV', isContentEditable: true }), true);
  assert.equal(isEditableTarget({ tagName: 'DIV', isContentEditable: false }), false);
  assert.equal(isEditableTarget({ tagName: 'BODY' }), false);
  assert.equal(isEditableTarget(null), false);
});

test('Spatial hash grid hit-test parity, precomputed search index, atlas priority, and deduplicated offline bootstrap', async () => {
  const nodes = testFixture.geometry.nodes;
  const spatial = createNodeSpatialIndex(nodes, 256);

  for (const scale of [0.03, 0.08, 0.22]) {
    for (const spritesReady of [false, true]) {
      for (const node of nodes) {
        for (const [dx, dy] of [[0, 0], [8, -6], [-12, 11]]) {
          const wx = node.x + dx;
          const wy = node.y + dy;
          const expected = bruteHitTestNode(nodes, wx, wy, scale, spritesReady);
          const actual = querySpatialHitNode(spatial, wx, wy, scale, spritesReady);
          assert.equal(actual?.id ?? null, expected?.id ?? null);
        }
      }
      assert.equal(querySpatialHitNode(spatial, 999999, 999999, scale, spritesReady), null);
    }
  }

  const prepared = prepareTreeGeometry(testFixture.geometry);
  for (const q of ['Eldritch', 'Recoup', '54447', 'Liquid', 'nonexistent_xyz']) {
    const linear = bruteFilterTreeNodes(nodes, q, 20);
    const fast = filterPreparedTreeNodes(prepared.preparedNodes, q, 20);
    assert.deepEqual(
      fast.results.map((n) => n.id),
      linear.results.map((n) => n.id)
    );
    assert.deepEqual(Array.from(fast.matchedIds).sort((a, b) => a - b), Array.from(linear.matchedIds).sort((a, b) => a - b));
  }

  const split = splitRequiredAtlasNames(
    {
      backgrounds: {
        center: { atlas: 'background-witch' },
        ascendancies: [
          { atlas: 'background-witch' },
          { atlas: 'background-shadow' },
          { atlas: 'background-druid' },
        ],
      },
    },
    { isOffline: false }
  );
  assert.ok(split.priority.includes('background-witch'));
  assert.equal(split.priority.includes('background-shadow'), false);
  assert.deepEqual(split.deferred, ['background-shadow', 'background-druid']);

  let fetchCalls = 0;
  const dedupBootstrap = {
    offline: true,
    pob2_rev: 'abc1234',
    skilltree_rev: 'def5678',
    active_slug: 'witch-bloodmage-sanguine',
    characters: testFixture.characters.characters,
    geometries: { 'Witch:Witch2': testFixture.geometry },
    overviews: { 'witch-bloodmage-sanguine': testFixture.overview },
  };
  const dedupApi = createApiClient({
    mode: 'offline',
    bootstrap: dedupBootstrap,
    fetchFn: async () => {
      fetchCalls += 1;
      throw new Error('unexpected fetch');
    },
  });
  const health = await dedupApi.getHealth();
  assert.equal(health.skilltree_rev, 'def5678');
  const geom = await dedupApi.getTreeGeometry('Witch', 'Witch2');
  assert.equal(geom, testFixture.geometry);
  const ov = await dedupApi.getOverview('witch-bloodmage-sanguine');
  assert.equal(ov.eval.headline.full_dps, testFixture.overview.eval.headline.full_dps);
  assert.equal(fetchCalls, 0);
});

test('Roving focus index navigation and dialog backdrop hit-testing behave correctly across LTR/RTL and boundaries', () => {
  assert.equal(resolveRovingIndex(0, 4, 'ArrowRight'), 1);
  assert.equal(resolveRovingIndex(3, 4, 'ArrowRight'), 0);
  assert.equal(resolveRovingIndex(0, 4, 'ArrowLeft'), 3);
  assert.equal(resolveRovingIndex(2, 4, 'Home'), 0);
  assert.equal(resolveRovingIndex(1, 4, 'End'), 3);
  assert.equal(resolveRovingIndex(1, 4, 'ArrowDown'), -1);
  assert.equal(resolveRovingIndex(1, 4, 'Tab'), -1);
  assert.equal(resolveRovingIndex(0, 0, 'ArrowRight'), -1);

  assert.equal(resolveRovingIndex(1, 4, 'ArrowRight', { rtl: true }), 0);
  assert.equal(resolveRovingIndex(1, 4, 'ArrowLeft', { rtl: true }), 2);
  assert.equal(resolveRovingIndex(0, 3, 'ArrowDown', { vertical: true }), 1);
  assert.equal(resolveRovingIndex(0, 3, 'ArrowUp', { vertical: true }), 2);
  assert.equal(resolveRovingIndex(2, 3, 'ArrowRight', { wrap: false }), 2);
  assert.equal(resolveRovingIndex(0, 3, 'ArrowLeft', { wrap: false }), 0);

  const rect = { left: 100, right: 640, top: 80, bottom: 420 };
  assert.equal(isPointerOutsideRect(rect, 300, 200), false);
  assert.equal(isPointerOutsideRect(rect, 100, 80), false);
  assert.equal(isPointerOutsideRect(rect, 640, 420), false);
  assert.equal(isPointerOutsideRect(rect, 99, 200), true);
  assert.equal(isPointerOutsideRect(rect, 641, 200), true);
  assert.equal(isPointerOutsideRect(rect, 300, 79), true);
  assert.equal(isPointerOutsideRect(rect, 300, 421), true);
  assert.equal(isPointerOutsideRect(null, 0, 0), false);

  const statsBox = { innerHTML: '' };
  const overviewWithPartial = structuredClone(testFixture.overview);
  overviewWithPartial.audit.pass1_coverage.passive_issues = [
    { node_id: 42, name: 'Test Node', unparsed_lines: [], partial_lines: [{ line: '+10% test mod', extra: 'if recent' }] },
  ];
  mountStatsPanel(statsBox).render(overviewWithPartial);
  assert.ok(statsBox.innerHTML.includes('<h2 class="card-title">'));
  assert.ok(statsBox.innerHTML.includes('<th scope="col">Var</th>'));
  assert.ok(statsBox.innerHTML.includes('+10% test mod (extra: if recent)'));
  assert.ok(!statsBox.innerHTML.includes('[object Object]'));
});

test('Companion SSE state reducer, banner/upstream/death formatters, and live vs offline client isolation', async () => {
  assert.equal(COMPANION_SSE_EVENTS.length, 13);
  assert.ok(COMPANION_SSE_EVENTS.includes('clipboard_insight'));
  assert.ok(COMPANION_SSE_EVENTS.includes('death_updated'));
  assert.ok(COMPANION_SSE_EVENTS.includes('quest_zone'));
  assert.ok(COMPANION_SSE_EVENTS.includes('hot_reload'));

  let state = createDefaultCompanionState();
  assert.equal(hasCompanionAlert(state), false);
  assert.equal(getCompanionIndicator(state, 'open', 'live').label, 'Idle');
  assert.equal(getCompanionIndicator(state, 'open', 'offline').label, 'Offline');

  state = applyCompanionSseEvent(state, 'companion_state', {
    companion_mode: true,
    watch_enabled: true,
    auto_install_build: true,
    client_log_enabled: true,
    client_log_attached: true,
    upstream: {
      update_available: true,
      current_pob2_rev: '1111111aaaa',
      remote_pob2_rev: '2222222bbbb',
      current_skilltree_rev: '3333333cccc',
      remote_skilltree_rev: '3333333cccc',
    },
  });
  assert.equal(getCompanionIndicator(state, 'open', 'live').label, 'Live');
  assert.equal(hasCompanionAlert(state), true);
  assert.equal(
    formatUpstreamUpdateToast(state.upstream),
    'PoB2 upstream update available (PoB2 1111111→2222222)'
  );
  assert.equal(upstreamUpdateKey(state.upstream), '2222222bbbb|3333333cccc');
  assert.equal(formatUpstreamUpdateToast({ update_available: false }), '');
  const upCardHtml = renderUpstreamCardHtml(state.upstream, { activeSlug: 'sorc-varashta', isLive: true });
  assert.ok(upCardHtml.includes('Update Available'));
  assert.ok(upCardHtml.includes('Apply & Reload'));
  assert.ok(renderShareBannerHtml({ source_app: 'PathOfBuilding', preview: { class: 'Witch', level: 10, passive_count: 8 } }).includes('Save Live Snapshot'));

  state = applyCompanionSseEvent(state, 'zone_entered', {
    timestamp: '2026/12/13 14:10:00',
    area_id: 'G1_3',
    area_level: 3,
    inferred_milestone: 'act1',
  });
  assert.equal(formatCompanionZone(state.current_zone), 'G1_3 · Lv 3');

  const pendingShare = {
    code: 'eNrt',
    source_app: 'PathOfBuilding',
    preview: { class: 'Sorceress', ascendancy: 'Sorceress3', level: 42, passive_count: 37 },
    detected_at: '2026-12-13T14:15:00Z',
  };
  state = applyCompanionSseEvent(state, 'share_code_detected', pendingShare);
  assert.equal(
    formatShareCodeBanner(state.pending_share_code),
    'Detected PoB2 Share Code: Lv42 Sorceress/Disciple of Varashta (37 passives)'
  );

  const lootToast = formatLootEvalNotification({
    slug: 'sorc-varashta',
    verdict: 'upgrade',
    record: { item_name: 'Stormcaller Wand', dps_delta_pct: 12.34, phys_max_hit_delta_pct: 1.5 },
  });
  assert.equal(lootToast.tone, 'good');
  assert.equal(lootToast.message, 'UPGRADE · Stormcaller Wand · DPS +12.3% · Max Hit +1.5%');
  const warnToast = formatLootEvalNotification({
    verdict: 'warning',
    record: {
      base_type: 'Attuned Wand',
      dps_delta_pct: -2.0,
      report: { warnings: ['Requires Level 61; character is level 3'] },
    },
  });
  assert.equal(warnToast.tone, 'warn');
  assert.ok(warnToast.message.endsWith('Requires Level 61; character is level 3'));

  const pendingDeath = {
    timestamp: '2026/12/13 14:20:00',
    character_name: 'SorcRunner',
    slug: 'sorc-varashta',
    area_id: 'G2_3',
    area_level: 28,
  };
  state = applyCompanionSseEvent(state, 'player_slain', pendingDeath);
  assert.equal(formatPendingDeathToast(state.pending_death), 'Slain in G2_3 (Lv 28) — Pre-fill Death Recap');
  const prefill = buildDeathRecapPrefill(pendingDeath);
  assert.equal(prefill.source, 'Slain in G2_3 (Lv 28)');
  assert.ok(prefill.notes.includes('Zone: G2_3 (Lv 28)'));
  assert.ok(prefill.notes.includes('SorcRunner'));

  state = applyCompanionSseEvent(state, 'build_auto_installed', {
    slug: 'sorc-varashta',
    ok: true,
    installed_paths: ['/mnt/c/BuildPlanner/sorc.build'],
    error: null,
  });
  assert.equal(formatAutoInstallSummary(state.last_auto_install), 'Last install (sorc-varashta): 1 file synced');

  const qualReport = {
    doctor_ok: true,
    ingest_ok: true,
    regress_ok: true,
    coverage_delta: { gem: { full: { before: 200, after: 206, delta: 6 } } },
    superseded_overlays: ['skill:old_gem'],
    regress: { ok: true, passed: 5, failed: 0 },
    live_characters: [
      {
        slug: 'alpha-other',
        milestone: 'endgame',
        before: { full_dps: 50000, total_ehp: 18000, unparsed_lines: 0 },
        after: { full_dps: 50000, total_ehp: 18000, unparsed_lines: 0 },
      },
      {
        slug: 'sorc-varashta',
        milestone: 'act1',
        before: { full_dps: 1450, total_ehp: 4200, unparsed_lines: 3 },
        after: { full_dps: 1620, total_ehp: 4350, unparsed_lines: 1 },
      },
    ],
  };
  const summary = summarizeUpstreamQualification(qualReport, 'sorc-varashta');
  assert.equal(summary.doctorOk, true);
  assert.equal(summary.coverageChanges[0], 'gem full +6 (200→206)');
  assert.equal(summary.characters[0].slug, 'sorc-varashta');
  assert.equal(summary.characters[0].unparsedAfter, 1);
  assert.equal(summarizeUpstreamQualification(qualReport, 'alpha-other').characters[0].slug, 'alpha-other');
  const qualHtml = renderUpstreamQualificationHtml(qualReport, 'sorc-varashta');
  assert.ok(qualHtml.includes('sorc-varashta'));
  assert.ok(qualHtml.includes('gem full +6 (200→206)'));
  assert.ok(qualHtml.includes('Unparsed 3→1'));

  let fetchCount = 0;
  let sseCount = 0;
  const offlineClient = createCompanionClient({
    mode: 'offline',
    fetchFn: async () => {
      fetchCount += 1;
      throw new Error('unexpected fetch in offline mode');
    },
    EventSourceCtor: class UnexpectedEventSource {
      constructor() {
        sseCount += 1;
        throw new Error('unexpected EventSource in offline mode');
      }
    },
  });
  const offSub = offlineClient.subscribe({ onEvent: () => {} });
  offSub.close();
  const st = await offlineClient.getStatus();
  assert.equal(st.companion_mode, false);
  const up = await offlineClient.getUpstreamStatus();
  assert.equal(up.update_available, false);
  await assert.rejects(() => offlineClient.updateCompanion({ watch_enabled: true }), (err) => err instanceof ApiError && err.code === 'COMPANION_LIVE_ONLY');
  await assert.rejects(() => offlineClient.shutdownSession(), (err) => err instanceof ApiError && err.code === 'COMPANION_LIVE_ONLY');
  assert.equal(fetchCount, 0);
  assert.equal(sseCount, 0);

  const calls = [];
  let createdEs = null;
  const winListeners = new Map();
  class FakeEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.closed = false;
      this.handlers = new Map();
      createdEs = this;
    }
    addEventListener(type, fn) {
      this.handlers.set(type, fn);
    }
    removeEventListener(type, fn) {
      if (this.handlers.get(type) === fn) this.handlers.delete(type);
    }
    emit(type, data) {
      this.handlers.get(type)?.({ data: typeof data === 'string' ? data : JSON.stringify(data) });
    }
    close() {
      this.closed = true;
    }
  }

  const liveClient = createCompanionClient({
    mode: 'live',
    EventSourceCtor: FakeEventSource,
    windowObj: {
      addEventListener: (ev, fn) => winListeners.set(ev, fn),
      removeEventListener: (ev) => winListeners.delete(ev),
    },
    fetchFn: async (url, init = {}) => {
      calls.push({ url, method: init.method || 'GET', body: init.body ? JSON.parse(init.body) : null });
      return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    },
  });

  const seenEvents = [];
  let connState = null;
  const sub = liveClient.subscribe({
    onEvent: (name, payload) => seenEvents.push([name, payload]),
    onConnectionChange: (s) => { connState = s; },
  });
  assert.equal(createdEs.url, '/api/events');
  createdEs.handlers.get('open')?.();
  assert.equal(connState, 'open');
  createdEs.emit('zone_entered', { area_id: 'G1_3', area_level: 3 });
  createdEs.emit('loot_eval', { slug: 'sorc-varashta', verdict: 'upgrade' });
  assert.deepEqual(seenEvents.map((e) => e[0]), ['zone_entered', 'loot_eval']);

  winListeners.get('pagehide')?.();
  assert.equal(createdEs.closed, true);
  sub.close();

  await liveClient.getStatus();
  await liveClient.updateCompanion({ watch_enabled: true, auto_install_build: true, hud_overlay_enabled: true, audio_cues_enabled: true, hud_corner: 'bottom_right' });
  await liveClient.testHud({ corner: 'bottom_right' });
  await liveClient.snapshotClipboard('sorc-varashta', { note: 'live sync' });
  await liveClient.getUpstreamStatus();
  await liveClient.checkUpstream();
  await liveClient.applyUpstream();
  await liveClient.shutdownSession();

  assert.deepEqual(
    calls.map((c) => `${c.method} ${c.url}`),
    [
      'GET /api/companion',
      'POST /api/companion',
      'POST /api/companion/hud-test',
      'POST /api/characters/sorc-varashta/snapshot-clipboard',
      'GET /api/upstream/status',
      'POST /api/upstream/check',
      'POST /api/upstream/apply',
      'POST /api/session/shutdown',
    ]
  );
});

test('Layout focus normalization, readable zone/auto-logged death helpers, updateDeath API, and Co-Pilot drawer/tagger', async () => {
  assert.equal(normalizeLayoutMode('tree'), 'tree');
  assert.equal(normalizeLayoutMode('PLAY'), 'play');
  assert.equal(normalizeLayoutMode('invalid'), 'split');

  assert.equal(
    formatCompanionZone({ area_id: 'G1_4', area_name: 'The Grelwood', area_level: 4 }),
    'The Grelwood · Lv 4'
  );
  const autoPending = {
    timestamp: '2026/12/13 14:25:00',
    character_name: 'plenx',
    slug: 'sorc-varashta',
    area_id: 'G1_4',
    area_name: 'The Grelwood',
    area_level: 4,
    death_id: 'death-123-1',
  };
  assert.equal(
    formatPendingDeathToast(autoPending),
    'Death logged in The Grelwood (Lv 4) — Tag damage type?'
  );
  const autoPrefill = buildDeathRecapPrefill(autoPending);
  assert.equal(autoPrefill.isAutoLogged, true);
  assert.equal(autoPrefill.deathId, 'death-123-1');
  assert.equal(autoPrefill.zoneLabel, 'The Grelwood (Lv 4)');

  let sseState = applyCompanionSseEvent(createDefaultCompanionState(), 'player_slain', autoPending);
  assert.equal(sseState.pending_death?.death_id, 'death-123-1');
  sseState = applyCompanionSseEvent(sseState, 'death_updated', {
    slug: 'sorc-varashta',
    entry: { id: 'death-123-1', damage_type: 'chaos', kind: 'dot' },
  });
  assert.equal(sseState.pending_death, null);

  const patchCalls = [];
  const liveApi = createApiClient({
    mode: 'live',
    fetchFn: async (url, init = {}) => {
      patchCalls.push({ url, method: init.method || 'GET', body: init.body ? JSON.parse(init.body) : null });
      return new Response(
        JSON.stringify({ entry: { id: 'death-123-1', damage_type: 'chaos', kind: 'dot' } }),
        { status: 200, headers: { 'Content-Type': 'application/json' } }
      );
    },
  });
  const deathKey = getDeathEntryKey({ id: 'death-123-1', timestamp_utc: '2026-12-13T14:25:00Z' });
  assert.equal(deathKey, 'death-123-1');
  const patched = await liveApi.updateDeath('witch-bm', deathKey, { damage_type: 'chaos', kind: 'dot' });
  assert.equal(patched.entry.damage_type, 'chaos');
  assert.equal(patched.entry.kind, 'dot');
  assert.deepEqual(patchCalls, [
    { url: '/api/characters/witch-bm/deaths/death-123-1', method: 'PATCH', body: { damage_type: 'chaos', kind: 'dot' } },
  ]);
  const offlineApi = createApiClient({ mode: 'offline', bootstrap: {} });
  await assert.rejects(
    () => offlineApi.updateDeath('witch-bm', deathKey, { damage_type: 'chaos' }),
    (err) => err instanceof ApiError && err.code === 'OFFLINE_READ_ONLY'
  );

  const panelBox = {
    innerHTML: '',
    querySelector: () => null,
    querySelectorAll: () => [],
  };
  const copilot = mountCopilotPanel(panelBox, {
    isOffline: false,
    onUpdateDeath: async () => ({}),
    onLogDeath: async () => ({}),
  });
  copilot.update({
    loot_evals: [
      {
        verdict: 'upgrade',
        item_name: 'Dusk Wand',
        base_type: 'Attuned Wand',
        slot: 'Weapon 1',
        dps_delta_pct: 9.4,
        phys_max_hit_delta_pct: 0,
        ehp_delta_pct: 1.2,
      },
    ],
    deaths: [
      {
        id: 'death-auto-1',
        timestamp_utc: '2026-12-13T14:25:00Z',
        damage_type: 'unknown',
        kind: 'hit',
        source: 'The Grelwood (Lv 4)',
        auto_logged: true,
        implicated_floors: [],
        recommendation: 'Check floors.',
      },
    ],
  });
  assert.ok(panelBox.innerHTML.includes('Dusk Wand') && panelBox.innerHTML.includes('+9.4% DPS') && panelBox.innerHTML.includes('+1.2% EHP'));
  assert.ok(panelBox.innerHTML.includes('data-death-tagger="death-auto-1"'));
  assert.ok(panelBox.innerHTML.includes('data-death-manual-drawer>'));
  assert.ok(!panelBox.innerHTML.includes('data-death-manual-drawer open>'));
});

test('Client logger batches via fetchLater, falls back with low-priority keepalive, and no-ops offline', () => {
  const scheduled = [];
  let now = 1_000;
  let currentActivated = false;

  const logger = createClientLogger({
    mode: 'live',
    batchWindowMs: 1200,
    dedupeWindowMs: 4000,
    nowFn: () => now,
    fetchLaterFn: (url, init) => {
      const rec = { url, init, aborted: false };
      init.signal?.addEventListener('abort', () => { rec.aborted = true; });
      scheduled.push(rec);
      return { get activated() { return currentActivated; } };
    },
  });

  assert.equal(logger.report({ level: 'error', kind: 'window_error', message: 'boom 1' }), true);
  assert.equal(logger.report({ level: 'error', kind: 'window_error', message: 'boom 1' }), false);
  assert.equal(logger.report({ level: 'warn', kind: 'api_error', url: CLIENT_LOG_ENDPOINT, message: 'ignore self' }), false);
  assert.equal(logger.reportApiError({ url: '/api/characters/x/overview', method: 'GET', status: 500, code: 'INTERNAL_ERROR', message: 'worker crashed' }), true);

  assert.equal(scheduled.length, 2);
  assert.equal(scheduled[0].aborted, true);
  assert.equal(scheduled[1].aborted, false);
  assert.equal(scheduled[1].init.activateAfter, 1200);
  const batch1 = JSON.parse(scheduled[1].init.body);
  assert.equal(batch1.events.length, 2);
  assert.equal(batch1.events[0].kind, 'window_error');
  assert.equal(batch1.events[1].code, 'INTERNAL_ERROR');

  currentActivated = true;
  now += 6_000;
  assert.equal(logger.reportSseState('reconnecting'), true);
  const batch2 = JSON.parse(scheduled[2].init.body);
  assert.equal(batch2.events.length, 1);
  assert.equal(batch2.events[0].kind, 'sse_state');

  const offlineLogger = createClientLogger({
    mode: 'offline',
    fetchLaterFn: () => { throw new Error('offline mode must not call fetchLater'); },
  });
  assert.equal(offlineLogger.report({ level: 'error', kind: 'window_error', message: 'ignored' }), false);

  const fallbackCalls = [];
  const docListeners = new Map();
  const fakeDoc = {
    visibilityState: 'visible',
    addEventListener: (ev, fn) => docListeners.set(ev, fn),
    removeEventListener: (ev) => docListeners.delete(ev),
  };
  const fallbackLogger = createClientLogger({
    mode: 'live',
    batchWindowMs: 60_000,
    documentObj: fakeDoc,
    fetchLaterFn: undefined,
    fetchFn: async (url, init) => {
      fallbackCalls.push({ url, init });
      return new Response('', { status: 202 });
    },
  });

  const winListeners = new Map();
  const fakeWin = {
    location: { href: 'http://127.0.0.1:3737/' },
    addEventListener: (ev, fn) => winListeners.set(ev, fn),
    removeEventListener: (ev) => winListeners.delete(ev),
  };
  const uninstall = installGlobalClientLogger(fallbackLogger, { windowObj: fakeWin });
  winListeners.get('unhandledrejection')?.({ reason: new ApiError('save failed', { status: 422, code: 'TREE_ILLEGAL' }) });
  fakeDoc.visibilityState = 'hidden';
  docListeners.get('visibilitychange')?.();
  uninstall();
  fallbackLogger.dispose();

  assert.equal(fallbackCalls.length, 1);
  assert.equal(fallbackCalls[0].url, CLIENT_LOG_ENDPOINT);
  assert.equal(fallbackCalls[0].init.keepalive, true);
  assert.equal(fallbackCalls[0].init.priority, 'low');
  const fbBody = JSON.parse(fallbackCalls[0].init.body);
  assert.equal(fbBody.events[0].kind, 'unhandled_rejection');
  assert.equal(fbBody.events[0].code, 'TREE_ILLEGAL');
});

test('Stats lists audit failures in plain words and colors resistances by the milestone floor', () => {
  const overview = structuredClone(testFixture.overview);
  const { audit } = overview;
  const resist = (damage_type, value, floor, passed, overcap = 0) => ({ damage_type, resist: value, floor, passed, overcap });
  const error = (pass, code, message) => ({ pass, code, message, severity: 'error' });
  audit.passed = false;
  audit.pass3_starter_gear = { ...audit.pass3_starter_gear, passed: false };
  audit.pass4_survivability.passed = false;
  audit.pass4_survivability.resists = [
    resist('Fire', 29, 20, true),
    resist('Cold', -1, 20, false),
    resist('Lightning', 75, 75, false, 14),
    resist('Chaos', -30, -75, true),
  ];
  audit.pass4_survivability.max_hits[0] = { damage_type: 'Physical', max_hit: 540, floor: 550, passed: false };
  audit.pass5_resources = {
    passed: false,
    weapon_sets: [{ weapon_set: 1, passed: false, mana_sustain_covered: false, mana_per_second_cost: 12.8, mana_regen_recovery: 6.6 }],
  };
  audit.findings = [
    error(0, 'PRIMARY_SKILL_DISABLED_OR_ZERO_DPS', 'omitted `TotalDPS`'),
    error(3, 'STARTER_GEAR_SURVIVABILITY_FAILED', 'starter gear failed'),
    error(4, 'BELOW_PHYS_MAX_HIT_FLOOR', 'phys'),
    error(4, 'BELOW_ELEMENTAL_RESIST_FLOOR', 'cold'),
    error(4, 'BELOW_ELEMENTAL_OVERCAP_FLOOR', 'Lightning Resistance overcap is +14%, below required +30%'),
    error(5, 'INSUFFICIENT_MANA_SUSTAIN', 'mana'),
    error(5, 'SOMETHING_NEW', 'A check with no plain wording'),
    { pass: 6, code: 'NOTE', message: 'only a warning', severity: 'warning' },
  ];

  assert.deepEqual(
    buildAuditFixes(audit).map((fix) => [fix.title, ...fix.lines]),
    [
      ['Main skill deals no damage', 'It may be disabled, or your weapon can’t use it'],
      ['Survive bigger hits', 'Physical 540, needs 550'],
      ['Raise resistances', 'Cold -1%, needs 20%', 'Lightning Resistance overcap is +14%, below required +30%'],
      ['Fix mana sustain', 'Skills cost 12.8/s, regen 6.6/s'],
      ['Weapon-Set Swap & Resources', 'A check with no plain wording'],
      ['Starter gear is too weak', 'Basic gear for this act misses the survivability minimums'],
    ]
  );
  assert.deepEqual(buildAuditFixes({ ...audit, tree_legality: { legal: false } }), []);

  const host = { innerHTML: '' };
  mountStatsPanel(host).render(overview);
  const chips = [...host.innerHTML.matchAll(/resist-chip tone-(\w+)"><span class="res-name">(\w+)<\/span><strong class="mono">(-?\d+)%<\/strong>(?:<span class="res-over mono">([^<]+))?/g)];
  assert.deepEqual(
    chips.map(([, tone, type, value, note = '']) => [type, value, tone, note]),
    [
      ['FIRE', '29', 'good', ''],
      ['COLD', '-1', 'bad', 'needs 20%'],
      ['LIGHTNING', '75', 'bad', '+14/30% over'],
      ['CHAOS', '-30', 'good', ''],
    ]
  );
});

test('PoE 2 v1.0 UI fidelity: CI immunity, cleaned variant search, variant edits, and gear tags', () => {
  const statsHost = { innerHTML: '', querySelectorAll: () => [], addEventListener: () => {} };
  const stats = mountStatsPanel(statsHost);
  const ciOverview = structuredClone(testFixture.overview);
  ciOverview.eval.headline.life = 1;
  ciOverview.eval.headline.chaos_max_hit = null;
  ciOverview.audit.pass4_survivability.chaos_inoculation = true;
  ciOverview.audit.pass4_survivability.max_hits[4].max_hit = 'inf';
  stats.render(ciOverview);
  assert.ok(statsHost.innerHTML.includes('IMMUNE (CI)'));

  const copilotHost = { innerHTML: '', querySelector: () => null, querySelectorAll: () => [] };
  const copilot = mountCopilotPanel(copilotHost, { isOffline: true });
  ciOverview.deaths = [{
    timestamp_utc: '2026-12-13T10:00:00Z',
    damage_type: 'chaos',
    kind: 'hit',
    source: 'Chaos Orb',
    implicated_floors: [{ floor_key: 'chaos_max_hit', layer: 'Chaos Max Hit', current_value: 'inf', floor_requirement: '>= 8000', floor_passed: true }],
  }];
  copilot.update(ciOverview);
  assert.ok(copilotHost.innerHTML.includes('IMMUNE (CI)'));
  assert.ok(!copilotHost.innerHTML.includes('NaN'));

  const prep = prepareTreeGeometry({
    ...testFixture.geometry,
    nodes: [
      ...testFixture.geometry.nodes,
      {
        id: 70001,
        string_id: 'v_test',
        name: '[Armour|Bulwark]',
        x: 50,
        y: 50,
        kind: 'variant',
        stats: ['10% increased [Deflection|Deflection Rating]'],
        variant_effects: [{ effect_id: 99, name: 'Iron Guard', stats: ['+40 to [Ward|Ward]'], coverage: 'full' }],
        coverage: 'full',
      },
    ],
  });
  assert.ok(filterPreparedTreeNodes(prep.preparedNodes, 'deflection rating').matchedIds.has(70001));
  assert.ok(filterPreparedTreeNodes(prep.preparedNodes, 'iron guard').matchedIds.has(70001));

  const payload = buildEffectiveTreePayload(
    { ...testFixture.overview.tree_state, variants: { 60301: 11 } },
    new Map([[70001, { id: 70001, weapon_set: 0, variant_effect_id: 99 }]]),
    new Set([60301]),
    'endgame'
  );
  assert.equal(payload.variants['60301'], undefined);
  assert.equal(payload.variants['70001'], 99);
  assert.equal(payload.milestone, 'endgame');

  const mods = extractGearCardModLines(
    'Rarity: UNIQUE\nAstramentis\nStellar Amulet\nItem Level: 82\nCorrupted\n{enchant}Allocates Open Mind\n{implicit}+10 to all Attributes\n+85 to all Attributes'
  );
  assert.ok(mods.includes('[enchant] Allocates Open Mind'));
  assert.ok(mods.includes('[implicit] +10 to all Attributes'));
  assert.ok(!mods.some((m) => m.includes('Corrupted') || m.includes('Item Level')));
});

test('Skill Gem Roadmap renders priority strip, act steps, live checkmarks, persistence, and raw fallback', async () => {
  const mem = new Map();
  const fakeStorage = {
    getItem: (k) => (mem.has(k) ? mem.get(k) : null),
    setItem: (k, v) => mem.set(k, String(v)),
  };

  saveRoadmapChecks('poison-ranger', { 'act2:swap': true }, fakeStorage);
  const loadedChecks = loadSavedRoadmapChecks('poison-ranger', fakeStorage);
  assert.equal(loadedChecks['act2:swap'], true);
  assert.equal(isRoadmapStepChecked({ id: 'act1:pba', live_done: true }, loadedChecks), true);
  assert.equal(isRoadmapStepChecked({ id: 'act1:pba', live_done: true }, { 'act1:pba': false }), false);
  assert.equal(isRoadmapStepChecked({ id: 'act2:swap', live_done: false }, loadedChecks), true);

  const roadmap = {
    current_milestone: 'act1',
    current_level: 15,
    has_live_spec: true,
    rank_order: [
      { name: 'Poisonburst Arrow', attr: 'dex', park: false, note: 'Always max first' },
      { name: 'Vine Arrow', attr: 'dex', park: true, note: 'Park @ L3' },
    ],
    jeweller_order: ['Poisonburst Arrow 3L'],
    quality_order: ['Poisonburst Arrow'],
    group_options: [{ group_index: 1, label: 'Poisonburst Arrow', active_name: 'Poisonburst Arrow' }],
    acts: [
      {
        milestone: 'act1',
        label: 'Act 1',
        sub: 'Lv 1–16 · Gems ≤ L5 · 2-Link',
        is_current: true,
        steps: [
          {
            id: 'act1:pba',
            kind: 'Skill',
            attr: 'dex',
            main: 'Poisonburst Arrow',
            meta: 'Skill T1 · WS 1',
            detail: 'Link: 1. Rapid Attacks I → 2. Fire Attunement',
            live_done: true,
          },
        ],
      },
      {
        milestone: 'act2',
        label: 'Act 2',
        sub: 'Lv 17–32 · Gems ≤ L9 · 2-Link',
        is_current: false,
        steps: [
          {
            id: 'act2:swap',
            kind: 'Swap',
            attr: 'dex',
            main: 'Fire Attunement → Bursting Plague',
            meta: 'Support T2',
            detail: 'On Poisonburst Arrow (socket #2)',
            live_done: false,
          },
        ],
      },
    ],
    optional_acts: [
      {
        milestone: 'act1',
        label: 'Act 1',
        sub: 'Gems T1–T5',
        max_gem_level: 5,
        is_current: true,
        from_earlier: false,
        options: [
          {
            id: 'act1:opt:vine',
            gem_id: 'Metadata/Items/Gem/SkillGemVineArrow',
            name: 'Vine Arrow',
            attr: 'dex',
            category: 'Combo',
            tier: 3,
            is_spirit: false,
            spirit_cost: 0,
            req_label: 'Dex · On-stat',
            why: 'Poison combo',
            description: 'Plants vines that slow and scale from Poison.',
            pob_verified: false,
            unparsed_count: 4,
            live_equipped: false,
          },
        ],
      },
      {
        milestone: 'act2',
        label: 'Act 2',
        sub: 'Gems T7–T9',
        max_gem_level: 9,
        is_current: false,
        from_earlier: false,
        options: [
          {
            id: 'act2:opt:despair',
            gem_id: 'Metadata/Items/Gems/SkillGemDespair',
            name: 'Despair',
            attr: 'int',
            category: 'Curse',
            tier: 9,
            is_spirit: false,
            spirit_cost: 0,
            req_label: 'Int · Off-stat',
            why: 'Lowers enemy Chaos Resistance',
            description: 'Curses enemies to lower Chaos Resistance.',
            pob_verified: true,
            unparsed_count: 0,
            live_equipped: false,
          },
        ],
      },
    ],
  };

  const fullHtml = renderSkillRoadmapHtml(roadmap, { instanceId: 7, overrides: {}, hideDone: false });
  assert.ok(fullHtml.includes('Rank-Up Order:'));
  assert.ok(fullHtml.includes('1. Poisonburst Arrow'));
  assert.ok(fullHtml.includes('Vine Arrow (Park @ L3)'));
  assert.ok(fullHtml.includes('Jeweller’s:'));
  assert.ok(fullHtml.includes('You are here'));
  assert.ok(fullHtml.includes('for="rm-step-7-1"'));
  assert.ok(fullHtml.includes('id="rm-step-7-1"'));
  assert.ok(fullHtml.includes('aria-describedby="rm-step-7-1-desc"'));
  assert.ok(fullHtml.includes('Rapid Attacks I'));
  assert.ok(fullHtml.includes('roadmap-options-drawer'));
  assert.ok(fullHtml.includes('<article class="roadmap-option-card">'));
  assert.ok(fullHtml.includes('Partial PoB2 (4 unparsed)'));
  assert.ok(fullHtml.includes('PoB2 Verified'));
  assert.ok(fullHtml.includes('Despair'));
  const summaryMatch = fullHtml.match(/<summary class="roadmap-options-summary">([\s\S]*?)<\/summary>/);
  assert.ok(summaryMatch && !/<h[1-6]\b/i.test(summaryMatch[1]));

  const act1OnlyHtml = renderSkillRoadmapHtml(roadmap, {
    instanceId: 7,
    overrides: {},
    hideDone: false,
    showAllActs: false,
    activeMilestone: 'act1',
  });
  assert.ok(act1OnlyHtml.includes('Optional skills in Act 1'));
  assert.ok(act1OnlyHtml.includes('Vine Arrow'));
  assert.ok(act1OnlyHtml.includes('data-action="rank-optional-supports"'));
  assert.ok(act1OnlyHtml.includes('aria-label="Rank supports for Vine Arrow"'));
  assert.ok(!act1OnlyHtml.includes('Lowers enemy Chaos Resistance'));

  const offlineOptHtml = renderSkillRoadmapHtml(roadmap, {
    instanceId: 7,
    overrides: {},
    hideDone: false,
    showAllActs: false,
    activeMilestone: 'act1',
    isOffline: true,
  });
  assert.ok(offlineOptHtml.includes('Disabled in Offline Snapshot mode'));

  const optReportHtml = renderSupportReportHtml(
    {
      milestone: 'act1',
      group_index: 3,
      group_label: 'Vine Arrow',
      active_stat_set_index: 2,
      active_stat_set_label: 'Vines',
      available_stat_sets: [
        { index: 1, label: 'Impact' },
        { index: 2, label: 'Vines' },
      ],
      metric: 'combined_dps',
      evaluated_count: 10,
      compatible_count: 50,
      rankings: [
        {
          rank: 1,
          gem_id: 'Metadata/Items/Gems/SupportGemSwiftAffliction',
          name: 'Swift Affliction I',
          coverage_status: 'full',
          combined_dps: { delta: 4.2, pct: 35.0 },
          spirit_cost_delta: 0,
          mana_per_second_cost: { delta: 0 },
          attributes_met_after: true,
          spirit_non_negative_after: true,
        },
      ],
    },
    testFixture.overview,
    {
      instanceId: 7,
      supportTarget: {
        optional: true,
        gem_id: 'Metadata/Items/Gem/SkillGemVineArrow',
        name: 'Vine Arrow',
        unparsed_count: 4,
      },
    }
  );
  assert.ok(optReportHtml.includes('Support Rankings · Optional (Vine Arrow · Vines)'));
  assert.ok(optReportHtml.includes('data-report-stat-set="1"'));
  assert.ok(optReportHtml.includes('data-report-stat-set="2"'));
  assert.ok(optReportHtml.includes('Vine Arrow has 4 unparsed line(s)'));

  const hiddenHtml = renderSkillRoadmapHtml(roadmap, { instanceId: 7, overrides: {}, hideDone: true });
  assert.ok(!hiddenHtml.includes('act1:pba'));
  assert.ok(hiddenHtml.includes('Fire Attunement → Bursting Plague'));

  const fallback = resolveSkillRoadmap({
    milestone: 'act1',
    character: { current_level: 14 },
    spec: {
      skills: [
        {
          role: 'clear_primary',
          full_dps: true,
          sets: [1],
          gems: [
            { id: 'Metadata/Items/Gems/SkillGemPoisonburstArrow', level: 5 },
            { id: 'Metadata/Items/Gems/SupportGemMartialTempo' },
          ],
        },
      ],
    },
  });
  assert.equal(fallback.acts.length, 1);
  assert.equal(fallback.acts[0].steps[0].main, 'Poisonburst Arrow');

  const host = { innerHTML: '', querySelector: () => null, querySelectorAll: () => [] };
  const panel = mountSkillsPanel(host, { isOffline: true });
  panel.update({ ...testFixture.overview, skill_roadmap: roadmap });
  assert.ok(host.innerHTML.includes('Skill Gem Roadmap'));

  let rankCalls = 0;
  const liveHost = { innerHTML: '', querySelector: () => null, querySelectorAll: () => [] };
  const livePanel = mountGearPanel(liveHost, {
    onRunSensitivity: async () => {
      rankCalls += 1;
      return {
        weapon_set: 1, milestone: 'act2', probes: [],
        next_upgrades: [{ slot: 'Ring 1', base: 'Iron Ring', action: 'upgrade', lines: ['+39 to maximum Life'], replaces: [{ lines: ['+13 to maximum Life'], worth: 3.4 }], dps_gain_pct: 0, ehp_gain_pct: 4.2, score: 4.2 }],
        slots: [{ slot: 'Ring 1', base: 'Amethyst Ring', equipped: true, open_prefixes: 1, open_suffixes: 2, affixes: [{ rank: 1, action: 'add', lines: ['+39 to maximum Life'], dps_gain_pct: 0, ehp_gain_pct: 6.5, score: 6.5 }] }],
        gear_targets: [{
          slot: 'Body Armour', item_type: 'Body Armour', any_base: false, drop_affix_count: 1,
          worn: { name: 'Pelt Mantle', sub_type: 'Armour/Energy Shield', req_level: 10 },
          base: { name: 'Marabout Garb', sub_type: 'Evasion/Energy Shield', req_level: 16 },
          affixes: [
            { group: 'ColdResistance', is_prefix: false, lines: ['+(11-15)% to Cold Resistance'], dps_gain_pct: 0, ehp_gain_pct: 3.2, fixes: ['resist'], score: 23.2 },
            { group: 'IncreasedLife', is_prefix: true, lines: ['+(30-39) to maximum Life'], dps_gain_pct: 0, ehp_gain_pct: 8.4, score: 8.4 },
          ],
          drop: { dps_gain_pct: -1.5, ehp_gain_pct: 12, score: 30.5 },
          goal: { milestone: 'act6', level: 62, raw: "Rarity: RARE\nWindrunner Coat\nHawker's Jacket\nImplicits: 0\n+125 to maximum Life" },
        }],
      };
    },
  });
  const liveOverview = testFixture.overview;
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  livePanel.update(liveOverview);
  await settle();
  livePanel.update(liveOverview);
  await settle();
  assert.equal(rankCalls, 1, 'an unchanged build is not re-ranked');
  assert.ok(liveHost.innerHTML.includes('Ring 1') && liveHost.innerHTML.includes('Next upgrades') && liveHost.innerHTML.includes('Upgrade') && liveHost.innerHTML.includes('replaces +13 to maximum Life') && liveHost.innerHTML.includes('+39 to maximum Life') && liveHost.innerHTML.includes('EHP +6.5%'));
  for (const text of ['Marabout Garb', '+11–15% to Cold Resistance', 'low resist', 'Also good: +30–39 to maximum Life', 'DPS −1.5%', 'EHP +12.0%', 'You wear: Pelt Mantle (Armour/Energy Shield)', 'Hawker&#39;s Jacket', '+125 to maximum Life']) {
    assert.ok(liveHost.innerHTML.includes(text), `gear target shows ${text}`);
  }
  const spec = liveOverview.spec;
  livePanel.update({ ...liveOverview, spec: { ...spec, character: { ...spec.character, level: Number(spec.character.level) + 1 } } });
  await settle();
  assert.equal(rankCalls, 2, 'a level-up re-ranks the slots');
});

test('Act Splits filter toolbar, offline switching, tree annotations, roadmap, co-pilot, and explorer consistently', async () => {
  assert.equal(stepMilestone('act1', -1), 'act1');
  assert.equal(stepMilestone('act1', 1), 'act2');
  assert.equal(stepMilestone('endgame', 1), 'endgame');
  assert.equal(stepMilestone('act1', 1, ['act1', 'act4', 'endgame']), 'act4');
  assert.equal(getMilestoneMeta('act1').maxSupportTier, 1);
  assert.equal(getMilestoneMeta('act1').allowLineage, false);
  assert.equal(getMilestoneMeta('endgame').allowLineage, true);
  assert.ok(formatMilestoneFilterSummary('act2').includes('Act 2'));
  assert.ok(formatMilestoneFilterSummary('act2').includes('Supports ≤ T2'));

  const firstByNode = getNodeFirstMilestoneMap(testFixture.overview.staged_milestones);
  assert.equal(firstByNode.get(51184), 'act1');
  assert.equal(firstByNode.get(60101), 'act2');
  assert.equal(firstByNode.get(57513), 'early-maps');
  const prevAct2 = getPreviousMilestoneNodes(testFixture.overview.staged_milestones, 'act2');
  assert.equal(prevAct2.has(51184), true);
  assert.equal(prevAct2.has(60101), false);

  const prep = prepareTreeGeometry(testFixture.geometry);
  const liveAct2Overview = {
    ...testFixture.overview,
    milestone: 'act2',
    tree_state: { ...testFixture.overview.tree_state, set0: [54447, 51184, 60101], weapon_set_1: [], weapon_set_2: [], ascendancy: [59822] },
  };
  const derivedAct2 = buildDerivedAllocState(prep, liveAct2Overview);
  assert.equal(derivedAct2.allocById.get(60101).isNewInAct, true);
  assert.equal(derivedAct2.allocById.get(57513).isFuturePlanned, true);
  assert.ok(derivedAct2.newInActCount >= 1);
  assert.ok(derivedAct2.futureEdges.length > 0);

  const futureTooltip = buildNodeTooltipHtml(
    prep.nodeById.get(57513),
    derivedAct2.allocById.get(57513),
    { nodeById: prep.nodeById, overview: testFixture.overview, previewMode: false, activeMilestone: 'act2' }
  );
  assert.ok(futureTooltip.includes('Planned: Early Maps'));
  const newTooltip = buildNodeTooltipHtml(
    prep.nodeById.get(60101),
    derivedAct2.allocById.get(60101),
    { nodeById: prep.nodeById, overview: testFixture.overview, previewMode: false, activeMilestone: 'act2' }
  );
  assert.ok(newTooltip.includes('New in Act 2'));
  const splitSaveHud = buildPreviewHudHtml({
    pendingAddCount: 1,
    pendingRemoveCount: 0,
    previewEval: { legal: true, points_delta: 1, deltas: {} },
    previewLoading: false,
    previewError: null,
  });
  assert.ok(splitSaveHud.includes('Save to Live'));

  const makeMockBtn = (attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const listeners = {};
    return {
      dataset: {},
      title: '',
      tabIndex: 0,
      setAttribute: (k, v) => map.set(k, String(v)),
      getAttribute: (k) => (map.has(k) ? map.get(k) : null),
      removeAttribute: (k) => map.delete(k),
      toggleAttribute: (k, force) => { if (force) map.set(k, ''); else map.delete(k); },
      addEventListener: (ev, fn) => { (listeners[ev] ||= []).push(fn); },
      click: () => (listeners.click || []).forEach((fn) => fn()),
      focus: () => {},
    };
  };
  const prevBtn = makeMockBtn();
  const nextBtn = makeMockBtn();
  const splitBtns = MILESTONES_ORDER.map((m) => {
    const b = makeMockBtn();
    b.dataset.actBtn = m;
    return b;
  });
  const toolbarEl = { classList: { toggle: () => {} }, addEventListener: () => {} };
  const barHost = {
    innerHTML: '',
    querySelector: (sel) => {
      if (sel === '[data-milestone-scrubber]') return toolbarEl;
      if (sel === '[data-act-step="-1"]') return prevBtn;
      if (sel === '[data-act-step="1"]') return nextBtn;
      return null;
    },
    querySelectorAll: (sel) => (sel === '[data-act-btn]' ? splitBtns : []),
  };
  const picked = [];
  const bar = mountActSplitBar(barHost, { mode: 'offline', onSelectMilestone: (m) => picked.push(m) });
  assert.ok(barHost.innerHTML.includes('role="toolbar"'));
  assert.ok(barHost.innerHTML.includes('focusgroup="toolbar wrap"'));
  bar.update({
    milestone: 'act1',
    liveMilestone: 'act2',
    stagedMilestones: [{ milestone: 'act1', level: 16, point_count: 19, has_override: true }],
    availableMilestones: ['act1', 'act2', 'endgame'],
  });
  assert.equal(splitBtns[0].getAttribute('aria-pressed'), 'true');
  assert.equal(splitBtns[0].dataset.hasOverride, 'true');
  assert.equal(splitBtns[1].dataset.isLiveCurrent, 'true');
  assert.equal(splitBtns[2].getAttribute('aria-disabled'), 'true');
  assert.equal(prevBtn.getAttribute('aria-disabled'), 'true');
  prevBtn.click();
  splitBtns[2].click();
  assert.deepEqual(picked, []);
  nextBtn.click();
  assert.deepEqual(picked, ['act2']);

  const offlineClient = createApiClient({
    mode: 'offline',
    bootstrap: {
      active_slug: 'hero',
      overviews: { hero: { milestone: 'endgame', eval: { headline: { full_dps: 9000 } } } },
      overviews_by_milestone: {
        hero: {
          act1: { milestone: 'act1', eval: { headline: { full_dps: 450 } } },
          endgame: { milestone: 'endgame', eval: { headline: { full_dps: 9000 } } },
        },
      },
    },
  });
  assert.deepEqual(offlineClient.getAvailableOfflineMilestones('hero'), ['act1', 'endgame']);
  assert.equal((await offlineClient.getOverview('hero', { milestone: 'act1' })).eval.headline.full_dps, 450);
  assert.equal((await offlineClient.getOverview('hero', { milestone: 'endgame' })).eval.headline.full_dps, 9000);

  const fetchedUrls = [];
  const liveClient = createApiClient({
    mode: 'live',
    fetchFn: async (url) => {
      fetchedUrls.push(url);
      return { ok: true, status: 200, text: async () => JSON.stringify({ hits: [], pairs: [] }) };
    },
  });
  await liveClient.searchIndex({ q: 'wand', kind: 'base', limit: 10, milestone: 'act1' });
  await liveClient.querySynergy({ mechanic: 'bleed', include_unverified: false, limit: 10, milestone: 'act2' });
  assert.ok(fetchedUrls[0].includes('milestone=act1'));
  assert.ok(fetchedUrls[1].includes('milestone=act2'));

  const filteredRecs = filterRecordsByMilestone(
    [{ id: 1, milestone: 'act1' }, { id: 2, milestone: 'endgame' }, { id: 3 }],
    'act1'
  );
  assert.deepEqual(filteredRecs.map((r) => r.id), [1, 3]);
  assert.equal(filterRecordsByMilestone([{ id: 1, milestone: 'act1' }, { id: 2, milestone: 'endgame' }], 'act1', { includeAll: true }).length, 2);

  const act1RoadmapHtml = renderSkillRoadmapHtml(
    {
      current_milestone: 'act1',
      rank_order: [
        { name: 'Poisonburst Arrow', gem_id: 'Metadata/Items/Gem/SkillGemPoisonBurstArrow', attr: 'dex', park: false, note: 'Always max first' },
        { name: 'Attrition', gem_id: 'Metadata/Items/Gem/SkillGemAttrition', attr: 'str', park: false, note: 'Max' },
      ],
      jeweller_order: [],
      quality_order: [],
      group_options: [{ group_index: 1, label: 'Poisonburst Arrow', active_name: 'Poisonburst Arrow' }],
      active_groups: [
        {
          group_index: 1,
          label: 'Poisonburst Arrow',
          active_id: 'Metadata/Items/Gem/SkillGemPoisonBurstArrow',
          active_name: 'Poisonburst Arrow',
          active_level: 5,
          attr: 'dex',
          sets: [1],
          full_dps: true,
          active_stat_set: 1,
          stat_sets: [{ index: 1, label: 'Arrow' }, { index: 2, label: 'Poison Burst' }],
          supports: [
            { gem_index: 2, id: 'Metadata/Items/Gems/SupportGemFireInfusion', name: 'Fire Attunement', level: 1, attr: 'str', tier: 1 },
            { gem_index: 3, id: 'Metadata/Items/Gems/SupportGemMartialTempo', name: 'Rapid Attacks I', level: 1, attr: 'dex', tier: 1 },
          ],
        },
      ],
      acts: [
        { milestone: 'act1', label: 'Act 1', sub: 'Lv 16', is_current: true, steps: [{ id: 'a1', kind: 'Skill', attr: 'dex', main: 'Poisonburst Arrow', meta: '', detail: '', live_done: false }] },
        { milestone: 'act2', label: 'Act 2', sub: 'Lv 32', is_current: false, steps: [{ id: 'a2', kind: 'Swap', attr: 'dex', main: 'Act2OnlySwap', meta: '', detail: '', live_done: false }] },
      ],
    },
    {
      showAllActs: false,
      activeMilestone: 'act1',
      selectedGroupIndex: 1,
      selectedStatSet: 2,
      selectedReplaceGemIndex: 2,
      specSkills: [
        {
          enabled: true,
          full_dps: true,
          sets: [1],
          gems: [
            { id: 'Metadata/Items/Gem/SkillGemPoisonBurstArrow', level: 5 },
            { id: 'Metadata/Items/Gems/SupportGemFireInfusion', level: 1 },
            { id: 'Metadata/Items/Gems/SupportGemMartialTempo', level: 1 },
          ],
        },
      ],
    }
  );
  assert.ok(act1RoadmapHtml.includes('Live Active Gems (1 group)'));
  assert.ok(act1RoadmapHtml.includes('Fire Attunement'));
  assert.ok(act1RoadmapHtml.includes('Rapid Attacks I'));
  assert.ok(!act1RoadmapHtml.includes('Fire Infusion'));
  assert.ok(!act1RoadmapHtml.includes('Martial Tempo'));
  assert.ok(act1RoadmapHtml.includes('1. Poisonburst Arrow'));
  assert.ok(act1RoadmapHtml.includes('data-support-stat-set-select'));
  assert.ok(act1RoadmapHtml.includes('Poison Burst'));
  assert.ok(act1RoadmapHtml.includes('Replace: Fire Attunement'));
  assert.ok(!act1RoadmapHtml.includes('Act2OnlySwap'));

  const { renderSupportReportHtml } = await import('./panels/skills_gear_reports.js');
  const supportReportHtml = renderSupportReportHtml(
    {
      milestone: 'act1',
      group_index: 1,
      group_label: 'Poisonburst Arrow',
      replace_gem_index: 2,
      active_stat_set_index: 2,
      active_stat_set_label: 'Poison Burst',
      available_stat_sets: [{ index: 1, label: 'Arrow' }, { index: 2, label: 'Poison Burst' }],
      metric: 'combined_dps',
      evaluated_count: 42,
      compatible_count: 278,
      rankings: [
        {
          rank: 1,
          gem_id: 'Metadata/Items/Gems/SupportGemBrutality',
          name: 'Brutality I',
          coverage_status: 'full',
          combined_dps: { delta: 4.2, pct: 8.2 },
          full_dps: { delta: 4.2, pct: 8.2 },
          spirit_cost_delta: 0,
          mana_per_second_cost: { delta: 1.3 },
          attributes_met_after: true,
          spirit_non_negative_after: true,
        },
        {
          rank: 2,
          gem_id: 'Metadata/Items/Gems/SupportGemFireInfusion',
          name: 'Fire Attunement',
          coverage_status: 'full',
          combined_dps: { delta: 0, pct: 0 },
          full_dps: { delta: 0, pct: 0 },
          spirit_cost_delta: 0,
          mana_per_second_cost: { delta: 0 },
          attributes_met_after: true,
          spirit_non_negative_after: true,
        },
      ],
    },
    {
      milestone: 'act1',
      skill_roadmap: {
        active_groups: [
          {
            group_index: 1,
            active_name: 'Poisonburst Arrow',
            supports: [{ gem_index: 2, id: 'Metadata/Items/Gems/SupportGemFireInfusion', name: 'Fire Attunement' }],
          },
        ],
      },
    },
    { instanceId: 7 }
  );
  assert.ok(supportReportHtml.includes('Poison Burst'));
  assert.ok(supportReportHtml.includes('Replacing Fire Attunement'));
  assert.ok(supportReportHtml.includes('Other stat sets: Arrow'));
  assert.ok(supportReportHtml.includes('EQUIPPED'));
  assert.ok(supportReportHtml.includes('role="region" aria-labelledby="support-rankings-head-7"'));

  const cpBox = { innerHTML: '', querySelector: () => null, querySelectorAll: () => [] };
  const cp = mountCopilotPanel(cpBox, { isOffline: false });
  cp.update({
    milestone: 'act1',
    loot_evals: [
      { verdict: 'upgrade', item_name: 'Act1Wand', milestone: 'act1', slot: 'Weapon 1', dps_delta_pct: 5 },
      { verdict: 'upgrade', item_name: 'EndgameWand', milestone: 'endgame', slot: 'Weapon 1', dps_delta_pct: 12 },
    ],
    deaths: [
      { id: 'd1', milestone: 'act1', damage_type: 'physical', kind: 'hit', source: 'Act1Boss' },
      { id: 'd2', milestone: 'endgame', damage_type: 'chaos', kind: 'hit', source: 'EndgameBoss' },
    ],
  });
  assert.ok(cpBox.innerHTML.includes('Act1Wand'));
  assert.ok(!cpBox.innerHTML.includes('EndgameWand'));
  assert.ok(cpBox.innerHTML.includes('Act1Boss'));
  assert.ok(!cpBox.innerHTML.includes('EndgameBoss'));
  assert.ok(cpBox.innerHTML.includes('Log Death (Act 1)'));

  const expCalls = [];
  const expBox = { innerHTML: '', querySelector: () => null, querySelectorAll: () => [] };
  const exp = mountExplorerPanel(expBox, {
    isOffline: false,
    onSearch: async (o) => { expCalls.push(['search', o]); return { query: o.q, hits: [] }; },
    onSynergy: async (o) => { expCalls.push(['synergy', o]); return { pairs: [] }; },
  });
  exp.setMilestone('act1');
  assert.ok(expBox.innerHTML.includes('Filter to <strong>Act 1</strong>'));
  assert.ok(expBox.innerHTML.includes('Supports ≤ T1'));
});

test('Game assets resolver, PoE 2 tooltips, rune sockets, and Mobalytics paper-doll layout', async () => {
  await loadGameAssets({
    mode: 'offline',
    bootstrap: {
      game_assets: {
        manifest: {
          version: 1,
          bases: {
            'recurve bow': { icon: 'icons/bow.webp', w: 2, h: 4 },
            'sacral quiver': { icon: 'icons/quiver.webp', w: 2, h: 3 },
            'gothic quarterstaff': { icon: 'icons/staff.webp', w: 2, h: 4 },
          },
          uniques: {
            "death's harp": { icon: 'icons/harp.webp', w: 2, h: 4 },
          },
          skills: {
            'poisonburst arrow': 'icons/pba.webp',
            'metadata/items/gems/skillgempoisonburstarrow': 'icons/pba.webp',
          },
          supports: {
            'rapid attacks i': { icon: 'icons/rapid.webp', lineage: false },
            'atalui\'s bloodletting': { icon: 'icons/blood.webp', lineage: true },
          },
          runes: {
            'iron rune': 'icons/iron.webp',
          },
        },
        images: {
          'icons/bow.webp': 'data:image/webp;base64,BOW',
          'icons/quiver.webp': 'data:image/webp;base64,QUIVER',
          'icons/staff.webp': 'data:image/webp;base64,STAFF',
          'icons/harp.webp': 'data:image/webp;base64,HARP',
          'icons/pba.webp': 'data:image/webp;base64,PBA',
          'icons/rapid.webp': 'data:image/webp;base64,RAPID',
          'icons/blood.webp': 'data:image/webp;base64,BLOOD',
          'icons/iron.webp': 'data:image/webp;base64,IRON',
        },
      },
    },
  });

  assert.equal(resolveItemArt({ title: "Death's Harp", baseName: 'Dualstring Bow', rarity: 'Unique' })?.url, 'data:image/webp;base64,HARP');
  assert.equal(resolveItemArt({ baseName: 'Serrated Recurve Bow of the Fox', rarity: 'Magic' })?.url, 'data:image/webp;base64,BOW');
  assert.equal(resolveSkillIcon({ id: 'Metadata/Items/Gem/SkillGemPoisonBurstArrow', name_spec: 'Poison Burst Arrow' }), 'data:image/webp;base64,PBA');
  assert.deepEqual(resolveSupportArt('Rapid Attacks II'), { url: 'data:image/webp;base64,RAPID', lineage: false });
  assert.deepEqual(resolveSupportArt("Atalui's Bloodletting"), { url: 'data:image/webp;base64,BLOOD', lineage: true });
  assert.equal(resolveRuneIcon('Iron Rune'), 'data:image/webp;base64,IRON');
  assert.equal(resolveEntityIcon({ kind: 'unique', name: "Death's Harp" })?.frame, 'unique');

  const runeMap = extractSlotRunesMap({ 'Weapon 1 Rune 2': 'Storm Rune', 'Weapon 1 Rune 1': 'Iron Rune' });
  assert.deepEqual(runeMap.get('weapon 1'), ['Iron Rune', 'Storm Rune']);

  const bowRaw = 'Item Class: Bows\nRarity: Magic\nRecurve Bow\nSockets: S S\nItem Level: 16\n45% increased Physical Damage\n';
  const staffRaw = 'Item Class: Quarterstaves\nRarity: Rare\nDoom Spire\nGothic Quarterstaff\nSockets: S S\n';
  assert.equal(isTwoHandBlockingOffhand(bowRaw), false);
  assert.equal(isTwoHandBlockingOffhand(staffRaw), true);

  const detailed = parseDetailedPoeItem(bowRaw, ['Iron Rune']);
  assert.equal(detailed.socketCount, 2);
  assert.equal(detailed.itemLevel, '16');
  const tipHtml = renderPoeItemTooltipHtml({ raw: bowRaw }, { slotLabel: 'Weapon 1', slotRunes: ['Iron Rune'] });
  assert.ok(tipHtml.includes('poe-item-tooltip rarity-magic'));
  assert.ok(tipHtml.includes('data:image/webp;base64,IRON'));

  const paperdollHtml = renderGearPaperdollHtml(
    [{ key: 'w1', slot: 'Weapon 1', raw: staffRaw }],
    { instanceId: 9, runesBySlotRaw: { 'Weapon 1 Rune 1': 'Iron Rune' } }
  );
  assert.ok(paperdollHtml.includes('pd-ghost-img'));
  assert.ok(paperdollHtml.includes('pd-rune-socket is-filled'));
  assert.ok(paperdollHtml.includes('pd-rune-socket is-empty'));
  assert.ok(paperdollHtml.includes('popover="hint"'));

  const cardsHtml = renderGearCardsHtml(
    [{ key: 'w1', slot: 'Weapon 1', raw: bowRaw }],
    { runesBySlotRaw: { 'Weapon 1 Rune 1': 'Iron Rune' }, extractLines: extractGearCardModLines }
  );
  assert.ok(cardsHtml.includes('data:image/webp;base64,BOW'));
  assert.ok(cardsHtml.includes('gear-rune-chip'));

  setGameAssetsForTest(null, 'live');
});

test('Tree progression clusters, scrubber derived allocation, tooltip step badge, and check persistence', () => {
  const prog = {
    current_milestone: 'act1',
    current_level: 16,
    has_live_spec: true,
    total_points: 3,
    total_ascendancy_points: 0,
    live_allocated_count: 1,
    next_step_index: 2,
    acts: [
      { milestone: 'act1', label: 'Act 1', level: 16, is_current: true, start_step_index: 1, end_step_index: 2, points_added: 2, asc_added: 0 },
      { milestone: 'act2', label: 'Act 2', level: 32, is_current: false, start_step_index: 3, end_step_index: 3, points_added: 1, asc_added: 0 },
    ],
    steps: [
      {
        step_index: 1, point_number: 1, node_id: 51184, name: 'Spell Damage', kind: 'small', pool: 'set0',
        action: 'allocate', milestone: 'act1', estimated_level: 2, source_kind: 'level', source_label: 'Lv 2',
        short_badge: 'L2', cluster_name: 'Open Mind', stats: ['12% increased Spell Damage'], live_done: true,
      },
      {
        step_index: 2, point_number: 2, node_id: 42077, name: 'Open Mind', kind: 'notable', pool: 'set0',
        action: 'allocate', milestone: 'act1', estimated_level: 10, source_kind: 'quest', source_label: 'Q · Crowbell 1/2',
        short_badge: 'Q1', quest_banner: 'Act 1: Hunting Grounds — Crowbell (+2 WS pts · ~Lv 10)',
        cluster_name: 'Open Mind', attribute_choice: null, stats: ['25% increased Mana Regeneration Rate'], live_done: false,
      },
      {
        step_index: 3, point_number: 3, node_id: 60101, name: 'Attribute', kind: 'attribute', pool: 'set0',
        action: 'allocate', milestone: 'act2', estimated_level: 17, source_kind: 'level', source_label: 'Lv 17',
        short_badge: 'L17', cluster_name: 'Path to Keystone', attribute_choice: 'INT', stats: ['+5 to Intelligence'], live_done: false,
      },
    ],
  };

  const clusters = buildProgressionClusterGroups(prog.steps);
  assert.equal(clusters.length, 2);
  assert.equal(clusters[0].name, 'Open Mind');
  assert.equal(clusters[0].steps.length, 2);
  assert.equal(clusters[0].minLevel, 2);
  assert.equal(clusters[0].maxLevel, 10);

  const storeMap = new Map();
  const mockStorage = {
    getItem: (k) => (storeMap.has(k) ? storeMap.get(k) : null),
    setItem: (k, v) => storeMap.set(k, String(v)),
  };
  saveTreeChecks('hero', { '42077': true }, mockStorage);
  const loaded = loadSavedTreeChecks('hero', mockStorage);
  assert.equal(isTreeStepChecked(prog.steps[0], loaded), true);
  assert.equal(isTreeStepChecked(prog.steps[1], loaded), true);
  assert.equal(isTreeStepChecked(prog.steps[2], loaded), false);

  const groupedHtml = renderTreeProgressionHtml(prog, {
    grouped: true,
    showBadges: true,
    showAllActs: true,
    activeMilestone: 'act1',
    scrubStepIndex: 1,
    overrides: {},
  });
  assert.ok(groupedHtml.includes('data-tp-cluster="act1:set0:Open Mind"'));
  assert.ok(groupedHtml.includes('Hunting Grounds — Crowbell'));
  assert.ok(groupedHtml.includes('Step 1/3 · Lv 2'));
  assert.ok(groupedHtml.includes('+5 INT'));
  assert.ok(groupedHtml.includes('Reset to Act'));

  const act1OnlyHtml = renderTreeProgressionHtml(prog, {
    grouped: false,
    showAllActs: false,
    activeMilestone: 'act1',
    overrides: {},
  });
  assert.ok(act1OnlyHtml.includes('Open Mind'));
  assert.ok(!act1OnlyHtml.includes('Lv 17'));

  const fallback = resolveTreeProgression(testFixture.overview, testFixture.geometry);
  assert.ok(fallback.steps.length > 0);
  assert.equal(fallback.steps[0].source_label, 'Lv 2');

  const prepared = prepareTreeGeometry(testFixture.geometry);
  const byId = buildProgressionStepByNodeMap(prog);
  const derived = buildDerivedAllocState(prepared, testFixture.overview, {
    progressionStepById: byId,
    progressionSteps: prog.steps,
    scrubStepIndex: 1,
    showStepBadges: true,
    progTargetNodeId: 42077,
  });
  assert.equal(derived.viewState.isStepScrub, true);
  assert.equal(derived.viewState.set0.has(51184), true);
  assert.equal(derived.viewState.set0.has(42077), false);
  assert.equal(derived.allocById.get(42077).isFuturePlanned, true);
  assert.equal(derived.allocById.get(42077).isProgTarget, true);
  assert.equal(derived.allocById.get(42077).progStep.short_badge, 'Q1');

  const tt = buildNodeTooltipHtml(
    testFixture.geometry.nodes.find((n) => n.id === 42077),
    derived.allocById.get(42077),
    { nodeById: prepared.nodeById, overview: testFixture.overview, previewMode: false, activeMilestone: 'act1' }
  );
  assert.ok(tt.includes('Pt #2 · Q · Crowbell 1/2'));
  assert.ok(tt.includes('Open Mind'));
});

test('Hot reload controller swaps CSS in place, clears caches on boot_id change, busts asset URLs, and stays inert offline', async () => {
  const {
    appendAssetRevision,
    consumeHotReloadViewState,
    createHotReloadController,
    saveHotReloadViewState,
    setAssetRevision,
  } = await import('./hot_reload.js');

  setAssetRevision(42);
  assert.equal(appendAssetRevision('/tree-assets/skills.webp'), '/tree-assets/skills.webp?v=42');
  assert.equal(appendAssetRevision('/game-assets/manifest.json?raw=1'), '/game-assets/manifest.json?raw=1&v=42');
  assert.equal(appendAssetRevision('data:image/png;base64,AAA'), 'data:image/png;base64,AAA');

  const store = new Map();
  const mockStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  };
  assert.equal(
    saveHotReloadViewState(
      { activeTab: 'skills', activeSlug: 'sorc', milestone: 'act2', camera: { x: 1, y: 2, scale: 0.5 }, selectedNodeId: 123 },
      mockStorage
    ),
    true
  );
  const restored = consumeHotReloadViewState(mockStorage);
  assert.equal(restored.activeTab, 'skills');
  assert.equal(restored.activeSlug, 'sorc');
  assert.equal(restored.selectedNodeId, 123);
  assert.equal(consumeHotReloadViewState(mockStorage), null);

  const offlineHr = createHotReloadController({ mode: 'offline' });
  assert.equal(offlineHr.consumeSavedState(), null);
  assert.equal(offlineHr.getBootId(), '');

  let removedOld = false;
  const insertedLinks = [];
  const oldLink = {
    getAttribute: (k) => (k === 'href' ? 'styles.css' : null),
    parentNode: {},
    after(el) { insertedLinks.push(el); },
    remove() { removedOld = true; },
  };
  const mockDoc = {
    querySelectorAll: () => [oldLink],
    createElement: () => {
      const listeners = new Map();
      return {
        rel: '',
        href: '',
        addEventListener(ev, fn) { listeners.set(ev, fn); },
        fire(ev) { listeners.get(ev)?.(); },
        remove() {},
      };
    },
  };
  const deletedCaches = [];
  let reloaded = false;
  const mockWin = {
    caches: {
      keys: async () => ['poe2-cache-v1'],
      delete: async (k) => { deletedCaches.push(k); return true; },
    },
    location: { reload: () => { reloaded = true; } },
  };

  let assetsReloadCount = 0;
  let dataReloadCount = 0;
  const toasts = [];
  const hr = createHotReloadController({
    mode: 'live',
    documentObj: mockDoc,
    windowObj: mockWin,
    storage: mockStorage,
    getViewState: () => ({ activeTab: 'copilot', activeSlug: 'sorc', milestone: 'act1' }),
    onAssetsReload: () => { assetsReloadCount += 1; },
    onDataReload: () => { dataReloadCount += 1; },
    onToast: (msg) => toasts.push(msg),
  });

  hr.noteBootId('boot-aaa', 1);
  assert.equal(hr.getBootId(), 'boot-aaa');
  hr.handleHotReload({ kind: 'css', rev: 2, boot_id: 'boot-aaa', paths: ['styles.css'] });
  assert.equal(insertedLinks.length, 1);
  assert.equal(insertedLinks[0].href, 'styles.css?v=2');
  insertedLinks[0].fire('load');
  assert.equal(removedOld, true);

  hr.handleHotReload({ kind: 'assets', rev: 3, boot_id: 'boot-aaa', paths: ['data/game-assets/manifest.json'] });
  assert.equal(assetsReloadCount, 1);

  hr.markLocalMutation();
  hr.handleHotReload({ kind: 'data', rev: 4, boot_id: 'boot-aaa', slug: 'sorc', paths: ['sorc/spec.toml'] });
  assert.equal(dataReloadCount, 0);

  hr.noteBootId('boot-bbb', 1);
  await new Promise((r) => setTimeout(r, 120));
  assert.equal(reloaded, true);
  assert.deepEqual(deletedCaches, ['poe2-cache-v1']);
  const afterRestart = consumeHotReloadViewState(mockStorage);
  assert.equal(afterRestart?.activeTab, 'copilot');
  assert.ok(toasts.some((m) => m.includes('Styles updated')));
});

test('Companion HUD controls normalize corners, surface Exclusive Fullscreen warning, and drive browser Web Audio chimes', () => {
  assert.equal(COMPANION_HUD_CORNER_OPTIONS.length, 4);
  assert.equal(normalizeCompanionHudCorner('BOTTOM-LEFT'), 'bottom_left');
  assert.equal(normalizeCompanionHudCorner('unknown'), 'top_right');
  assert.equal(formatPoe2DisplayModeLabel('borderless_windowed'), 'Windowed Fullscreen');
  assert.equal(formatPoe2DisplayModeLabel('fullscreen'), 'Exclusive Fullscreen');
  assert.equal(formatPoe2DisplayModeLabel('windowed'), 'Windowed');

  assert.equal(resolveCompanionHudChime('loot_eval', { verdict: 'upgrade' }), 'upgrade');
  assert.equal(resolveCompanionHudChime('loot_eval', { verdict: 'downgrade' }), 'downgrade');
  assert.equal(resolveCompanionHudChime('loot_eval', { verdict: 'warning' }), 'warning');
  assert.equal(resolveCompanionHudChime('loot_eval', { verdict: 'sidegrade' }), null);
  assert.equal(resolveCompanionHudChime('level_up', { level: 18 }), 'level_up');
  assert.equal(resolveCompanionHudChime('player_slain', {}), 'warning');
  assert.equal(
    resolveCompanionHudChime('zone_entered', { inferred_milestone: 'act2' }, { inferred_milestone: 'act1' }),
    'quest'
  );
  assert.equal(
    resolveCompanionHudChime('zone_entered', { inferred_milestone: 'act2' }, { inferred_milestone: 'act2' }),
    null
  );

  const fsWarn = renderCompanionHudDisplayNotice({
    found: true,
    display_mode: 'fullscreen',
    overlay_compatible: false,
    warning: 'Exclusive Fullscreen blocks overlay; audio cues still work.',
  });
  assert.ok(fsWarn.includes('alert-warn'));
  assert.ok(fsWarn.includes('Exclusive Fullscreen'));
  assert.equal(
    renderCompanionHudDisplayNotice({ found: true, display_mode: 'borderless_windowed', overlay_compatible: true }),
    ''
  );

  const startedNotes = [];
  class FakeAudioContext {
    constructor() {
      this.currentTime = 1.0;
      this.state = 'running';
      this.destination = {};
    }
    createOscillator() {
      const osc = {
        type: '',
        frequency: { setValueAtTime: (freq, at) => startedNotes.push({ freq, at }) },
        connect() {},
        start() {},
        stop() {},
      };
      return osc;
    }
    createGain() {
      return {
        gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} },
        connect() {},
      };
    }
  }
  assert.equal(playBrowserHudChime('upgrade', FakeAudioContext), true);
  assert.equal(startedNotes.length, 3);
  assert.equal(playBrowserHudChime('unknown_chime', FakeAudioContext), false);
  assert.equal(typeof mountCompanionHudControls, 'function');
});

test('WorldAreas zone pill, quest_zone SSE checklist, filter export preview, and F8 death screenshot thumbnail', async () => {
  const { formatLiveZonePill, createCompanionZoneCoordinator } = await import('./panels/companion_zone.js');
  const { formatQuestZoneToast, renderDeathScreenshotHtml, renderQuestChecklistHtml } = await import('./panels/copilot_quests.js');
  const { renderFilterExportHtml } = await import('./panels/header_export.js');

  assert.equal(
    formatCompanionZone({ area_id: 'MapUberBoss_IronCitadel', area_name: 'The Iron Citadel', area_level: 82, zone_tag: 'pinnacle' }),
    'The Iron Citadel · Lv 82 · Pinnacle'
  );
  const pill = formatLiveZonePill({
    area_id: 'G1_12',
    area_name: 'Freythorn',
    area_level: 11,
    act: 1,
    zone_tag: 'campaign',
    loading_duration_ms: 1450,
  });
  assert.equal(pill.text, 'Freythorn · Lv 11');
  assert.ok(pill.title.includes('Act 1'));
  assert.ok(pill.title.includes('1.45s'));

  let state = createDefaultCompanionState();
  const alert = {
    slug: 'sorc',
    area_id: 'G1_12',
    area_name: 'Freythorn',
    act: 1,
    dialogue_hint: 'King in the Mists spotted',
    rewards: [
      {
        entry: {
          id: 'act1_king_in_the_mists',
          act: 1,
          area: 'Freythorn',
          area_ids: ['G1_12'],
          boss: 'The King in the Mists',
          info: 'Ritual Altar',
          stat: '+30 to Spirit',
          options: [],
          is_overlay_hint: false,
          upstream_drift: false,
        },
        claimed: false,
        selected_option: null,
      },
    ],
  };
  state = applyCompanionSseEvent(state, 'quest_zone', alert);
  assert.equal(state.active_quest_zone?.area_id, 'G1_12');
  assert.ok(formatQuestZoneToast(alert).includes('Permanent Reward in Freythorn'));
  assert.ok(formatQuestZoneToast(alert).includes('+30 to Spirit'));

  state = applyCompanionSseEvent(state, 'zone_entered', { area_id: 'G2_1', area_name: 'Ardura Caravan', area_level: 17 });
  assert.equal(state.active_quest_zone, null);

  const checklistHtml = renderQuestChecklistHtml(
    {
      claimed_count: 1,
      total_count: 2,
      entries: [
        alert.rewards[0],
        {
          entry: {
            id: 'act3_venom_crypts',
            act: 3,
            area: 'Venom Crypts',
            area_ids: ['G3_4'],
            info: 'Servi Draught',
            stat: 'Choice',
            options: ['25% Stun Threshold', '30% Ailment Threshold', '25% Mana Regen'],
            is_overlay_hint: false,
            upstream_drift: false,
          },
          claimed: true,
          selected_option: '25% Mana Regen',
        },
      ],
    },
    { currentZone: { area_id: 'G1_12', act: 1 }, activeQuestZone: alert, showAllActs: true }
  );
  assert.ok(checklistHtml.includes('IN ZONE'));
  assert.ok(checklistHtml.includes('data-quest-claim="act1_king_in_the_mists"'));
  assert.ok(checklistHtml.includes('data-quest-choice="act3_venom_crypts"'));
  assert.ok(checklistHtml.includes('King in the Mists spotted'));

  const thumbHtml = renderDeathScreenshotHtml(
    { id: 'd1', source: 'Zarokh slam', screenshot_file: 'd1.png' },
    '/api/characters/sorc/deaths/d1/screenshot'
  );
  assert.ok(thumbHtml.includes('loading="lazy"'));
  assert.ok(thumbHtml.includes('width="220"'));
  assert.ok(thumbHtml.includes('height="124"'));
  assert.ok(!thumbHtml.includes('fetchpriority="low"'));

  const filterHtml = renderFilterExportHtml({
    filename: 'poe2lab_sorc.filter',
    rule_blocks_count: 14,
    base_types_count: 28,
    level: 45,
    weapon_types: ['Staff'],
    armour_archetypes: ['ES'],
    target_unique_bases: ['Gold Ring'],
    filter_text: 'Show\n    Class == "Staves"',
  });
  assert.ok(filterHtml.includes('14 rules'));
  assert.ok(filterHtml.includes('28 bases'));
  assert.ok(filterHtml.includes('Unique: Gold Ring'));
  assert.ok(filterHtml.includes('data-action="install-filter-file"'));

  const liveCalls = [];
  const liveApi = createApiClient({
    mode: 'live',
    fetchFn: async (url, opts) => {
      liveCalls.push({ url, method: opts.method });
      return { ok: true, status: 200, text: async () => '{}' };
    },
  });
  assert.equal(liveApi.getDeathScreenshotUrl('sorc', 'd1'), '/api/characters/sorc/deaths/d1/screenshot');
  await liveApi.updateCharacterQuest('sorc', { quest_id: 'act1_king_in_the_mists', claimed: true });
  await liveApi.exportFilter('sorc', { install: false });
  assert.deepEqual(liveCalls.map((c) => c.url), [
    '/api/characters/sorc/quests',
    '/api/characters/sorc/export-filter',
  ]);
  const offlineApi = createApiClient({ mode: 'offline' });
  assert.equal(offlineApi.getDeathScreenshotUrl('sorc', 'd1'), null);

  const toasts = [];
  let switchedMs = null;
  const coord = createCompanionZoneCoordinator({
    headerPanel: { setCurrentZone() {} },
    copilotPanel: { setZoneContext() {} },
    appState: { milestone: 'act1' },
    showToast: (msg, tone, action) => toasts.push({ msg, tone, action }),
    onSwitchMilestone: (ms) => { switchedMs = ms; },
  });
  coord.handleZoneEntered({ area_id: 'G2_4_1', area_name: 'Keth', area_level: 25, inferred_milestone: 'act2', is_town: false });
  assert.equal(toasts.length, 1);
  assert.equal(toasts[0].action.label, 'Switch to Act 2');
  toasts[0].action.onClick();
  assert.equal(switchedMs, 'act2');
});

test('Live-first UX, baseline provenance, progression sync, Live HUD save, and Co-Pilot/Skills SSE fixes', async () => {
  const {
    formatBaselineProvenance,
    formatLiveUpdatedToast,
  } = await import('./live_state.js');
  const { renderItemEvalResultHtml } = await import('./panels/skills_gear_reports.js');
  const { renderGearPaperdollHtml } = await import('./panels/gear_paperdoll.js');
  const { renderDeathCardHtml, renderLootHistoryHtml } = await import('./panels/copilot_death_card.js');
  const { isTreeStepChecked } = await import('./panels/tree_progression_view.js');
  const { createTreeProgressionController } = await import('./panels/tree_progression.js');
  const { isRoadmapStepChecked } = await import('./panels/skill_roadmap.js');
  const { buildPreviewHudHtml } = await import('./tree-hud.js');

  assert.ok(COMPANION_SSE_EVENTS.includes('live_updated'));
  assert.equal(hasCompanionAlert({ last_error: 'Clipboard watcher warning' }), true);

  const liveProv = formatBaselineProvenance({ baselineSource: 'live', baselineLevel: 9 });
  assert.equal(liveProv.tone, 'good');
  assert.equal(liveProv.label, 'vs Live Lv 9');
  const plannedProv = formatBaselineProvenance({ baselineSource: 'planned', baselineLevel: 16 });
  assert.equal(plannedProv.tone, 'info');
  assert.equal(plannedProv.label, 'vs Planned Lv 16');
  assert.equal(formatLiveUpdatedToast({ kind: 'equip', item_name: 'Iron Ring', slot: 'Ring 1' }), 'Equipped Iron Ring → Ring 1');
  assert.equal(formatLiveUpdatedToast({ kind: 'milestone', milestone: 'act2' }), 'Live act → Act 2 (Client.txt zone)');
  assert.equal(formatLiveUpdatedToast({ kind: 'passive', names: ['Blur'] }), 'Allocated Blur on live tree (Client.txt)');

  const lootToast = formatLootEvalNotification({
    verdict: 'downgrade',
    record: {
      item_name: 'Bronze Bow',
      dps_delta_pct: -12.4,
      baseline_source: 'planned',
      baseline_level: 16,
    },
  });
  assert.ok(lootToast.message.includes('vs Planned Lv 16'));

  assert.equal(isTreeStepChecked({ node_id: 101, live_done: false }, { '101': true }, true), false);
  assert.equal(isTreeStepChecked({ node_id: 101, live_done: true }, { '101': false }, true), true);
  assert.equal(isTreeStepChecked({ node_id: 101, live_done: false }, { '101': true }, false), true);
  assert.equal(isRoadmapStepChecked({ id: 'act1:cut:g1', live_done: false }, { 'act1:cut:g1': true }, true), false);
  assert.equal(isRoadmapStepChecked({ id: 'act1:cut:g1', live_done: true }, { 'act1:cut:g1': false }, true), true);

  const liveHudHtml = buildPreviewHudHtml({
    pendingAddCount: 1,
    pendingRemoveCount: 0,
    previewEval: { legal: true, points_delta: 1, deltas: { full_dps: 120, full_dps_pct: 5 } },
    previewLoading: false,
    previewError: null,
  });
  assert.ok(liveHudHtml.includes('Save to Live'));
  assert.ok(!liveHudHtml.includes('data-action="apply-preview" disabled'));

  const evalCardHtml = renderItemEvalResultHtml(
    {
      verdict: 'upgrade',
      report: {
        item_name: 'Tempest Bow',
        resolved_slot: 'Weapon 1',
        baseline_source: 'planned',
        baseline_level: 16,
        weapon_sets: [],
      },
    },
    { itemDraftText: 'Item Class: Bows\nRarity: Rare\nTempest Bow', isOffline: false }
  );
  assert.ok(evalCardHtml.includes('data-action="equip-eval-item"'));
  assert.ok(evalCardHtml.includes('vs Planned Lv 16'));

  const livePdHtml = renderGearPaperdollHtml([], { isLiveEditable: true });
  assert.ok(livePdHtml.includes('data-live-slot="Weapon 1"'));
  assert.ok(livePdHtml.includes('data-live-slot="Ring 1"'));

  const deathCardHtml = renderDeathCardHtml(
    {
      id: 'd-auto-1',
      timestamp_utc: '2026-12-19T12:00:00Z',
      damage_type: 'unknown',
      kind: 'hit',
      milestone: 'act1',
      auto_logged: true,
      source: 'Clearfell (Lv 9)',
      baseline_source: 'live',
      baseline_level: 9,
      area_mods: ['Extra Cold'],
      notes: 'stood in slam',
    },
    { hasUpdateCallback: true, editingDeathId: 'd-auto-1' }
  );
  assert.ok(deathCardHtml.includes('vs Live Lv 9'));
  assert.ok(deathCardHtml.includes('data-toggle-death-edit="d-auto-1"'));
  assert.ok(deathCardHtml.includes('data-death-edit-form="d-auto-1"'));

  const crudeBow = { verdict: 'downgrade', item_name: 'Crude Bow', slot: 'Weapon 1', raw_text: 'Item Class: Bows\nRarity: Normal\nCrude Bow' };
  const lootHtml = renderLootHistoryHtml(
    [
      { ...crudeBow, id: 'loot-0004', dps_delta_pct: -74.7, unparsed_lines: ['Mystery mod'] },
      {
        id: 'loot-0003',
        verdict: 'upgrade',
        item_name: 'Iron Ring',
        slot: 'Ring 1',
        dps_delta_pct: 4.5,
        raw_text: 'Item Class: Rings\nRarity: Magic\nIron Ring',
        baseline_source: 'live',
        baseline_level: 9,
      },
      { ...crudeBow, id: 'loot-0002', dps_delta_pct: -12.3 },
      { ...crudeBow, id: 'loot-0001', slot: 'Weapon 1 Swap', dps_delta_pct: -5 },
    ],
    { allLootCount: 3, msLabel: 'Act 1', canEquip: true }
  );
  const lootRows = lootHtml.split('<li').slice(1);
  assert.equal(lootRows.length, 3, 'only the same item in the same slot merges');
  assert.ok(lootRows[0].includes('×2') && lootRows[0].includes('-74.7% DPS') && !lootHtml.includes('-12.3%'), 'a repeat shows its latest result');
  assert.ok(lootRows[0].includes('data-equip-loot-id="loot-0004"') && !lootRows[0].includes('btn-gold'), 'a downgrade does not invite equipping');
  assert.ok(lootRows[0].includes('1 unparsed line'));
  assert.ok(lootRows[1].includes('data-equip-loot-id="loot-0003"') && lootRows[1].includes('btn-gold') && lootRows[1].includes('vs Live Lv 9'));

  const liveCalls = [];
  const liveApi = createApiClient({
    mode: 'live',
    fetchFn: async (url, opts) => {
      liveCalls.push({ url, method: opts.method, body: opts.body ? JSON.parse(opts.body) : null });
      return { ok: true, status: 200, text: async () => '{}' };
    },
  });
  await liveApi.initLiveSpec('ranger', { mode: 'fresh', milestone: 'act1' });
  await liveApi.equipLiveItem('ranger', { raw_text: 'Item Class: Rings\nRarity: Normal\nIron Ring' });
  await liveApi.saveLiveTree('ranger', { toggle_node: { node_id: 1001, allocated: true } });
  await liveApi.updateLiveSkills('ranger', { action: 'add_group', gem_id: 'Lightning Arrow' });
  assert.deepEqual(
    liveCalls.map((c) => `${c.method} ${c.url}`),
    [
      'POST /api/characters/ranger/live/init',
      'POST /api/characters/ranger/live/equip',
      'POST /api/characters/ranger/live/tree',
      'POST /api/characters/ranger/live/skills',
    ]
  );

  const overlays = [];
  const listeners = new Map();
  const fakePanel = {
    hidden: false,
    innerHTML: '',
    querySelector: () => null,
    querySelectorAll: () => [],
    addEventListener: (ev, fn) => listeners.set(ev, fn),
  };
  const progCtrl = createTreeProgressionController({
    panelMount: fakePanel,
    onOverlayChange: (ov) => overlays.push(ov),
  });
  progCtrl.update(
    {
      character: { slug: 'ranger', current_level: 9, current_milestone: 'act1' },
      milestone: 'act1',
      tree_progression: {
        current_milestone: 'act1',
        current_level: 9,
        has_live_spec: false,
        total_points: 2,
        total_ascendancy_points: 0,
        live_allocated_count: 0,
        next_step_index: 1,
        acts: [{ milestone: 'act1', label: 'Act 1', level: 16, is_current: true, start_step_index: 1, end_step_index: 2, points_added: 2, asc_added: 0 }],
        steps: [
          { step_index: 1, point_number: 1, node_id: 501, name: 'Node A', kind: 'small', pool: 'set0', action: 'allocate', milestone: 'act1', estimated_level: 2, source_label: 'Lv 2', short_badge: 'L2', cluster_name: 'Start', stats: [], live_done: false },
          { step_index: 2, point_number: 2, node_id: 502, name: 'Node B', kind: 'small', pool: 'set0', action: 'allocate', milestone: 'act1', estimated_level: 3, source_label: 'Lv 3', short_badge: 'L3', cluster_name: 'Start', stats: [], live_done: false },
        ],
      },
    },
    null,
    { renderPanel: false, emit: true }
  );
  assert.equal(progCtrl.getCanvasOverlay().targetNodeId, 501);
  const changeFn = listeners.get('change');
  await changeFn({
    target: {
      closest: (sel) => (sel === '[data-tp-check]' ? { dataset: { tpCheck: '501' }, checked: true } : null),
      matches: () => false,
    },
  });
  assert.equal(progCtrl.getCanvasOverlay().targetNodeId, 502);
  assert.equal(overlays.at(-1).targetNodeId, 502);
});

test('Smart Clipboard Intelligence: SSE reducer, all 5 insight card kinds, Item Tester integration, and inspectClipboard API', async () => {
  const {
    formatClipboardInsightNotification,
    mergeClipboardInsight,
    renderClipboardInsightCardHtml,
  } = await import('./panels/copilot_insights.js');
  const { renderItemEvalResultHtml } = await import('./panels/skills_gear_reports.js');

  const waystoneInsight = {
    id: 'insight-00001',
    timestamp: '2026-12-19T20:00:00Z',
    slug: 'ranger',
    milestone: 'endgame',
    kind: 'waystone',
    severity: 'danger',
    headline: 'WAYSTONE DANGER (T15) — 2 dangerous mod(s)',
    summary: '-11% maximum Player Resistances: Reduces elemental caps.',
    detail: {
      kind: 'waystone',
      verdict: 'danger',
      danger_count: 2,
      caution_count: 0,
      safe_mod_count: 1,
      compound_warnings: ['Compounding lethality: -Max Res + Elemental Penetration stack multiplicatively.'],
      flagged_mods: [
        {
          mod_line: '-11% maximum Player Resistances',
          modmap_affix: 'Exposed',
          category: 'max_res',
          severity: 'danger',
          explanation: 'Drops effective Fire/Cold/Lightning cap to 64%.',
        },
      ],
      waystone: {
        tier: 15,
        area_level: 79,
        waystone_drop_chance_pct: 120,
        item_quantity_pct: 32,
        item_rarity_pct: 64,
        pack_size_pct: 18,
        revives_available: 1,
        mods: [
          { normalized: '-11% maximum Player Resistances', affix_name: 'Exposed' },
          { normalized: '25% increased Monster Life', affix_name: 'Armoured' },
        ],
      },
      defenses: { fire_res: 75, fire_overcap: 14, cold_overcap: 20, lightning_overcap: 8 },
    },
  };

  let st = applyCompanionSseEvent({ ...createDefaultCompanionState(), last_error: 'stale err' }, 'clipboard_insight', waystoneInsight);
  assert.equal(st.last_error, null);
  assert.equal(st.recent_insights.length, 1);
  assert.equal(st.recent_insights[0].id, 'insight-00001');
  st = applyCompanionSseEvent(st, 'clipboard_insight', waystoneInsight);
  assert.equal(st.recent_insights.length, 1);

  const toast = formatClipboardInsightNotification(waystoneInsight);
  assert.equal(toast.tone, 'bad');
  assert.ok(toast.message.includes('WAYSTONE DANGER (T15)'));

  const wsHtml = renderClipboardInsightCardHtml(waystoneInsight);
  assert.ok(wsHtml.includes('<article class="insight-card insight-sev-danger"'));
  assert.ok(wsHtml.includes('Compounding lethality'));
  assert.ok(wsHtml.includes('Safe / Unflagged Modifiers (1)'));
  assert.ok(wsHtml.includes('14/20/8%'));

  const tabletHtml = renderClipboardInsightCardHtml({
    id: 'insight-00002',
    kind: 'precursor_tablet',
    severity: 'info',
    headline: 'TABLET — Breach: Breach Precursor Tablet · 6 uses',
    summary: '6 Maps in Range contain a Breach',
    detail: {
      kind: 'precursor_tablet',
      tablet_type: 'Breach',
      rarity: 'Magic',
      uses_remaining: 6,
      maps_in_range: 6,
      implicit_mods: ['6 Maps in Range contain a Breach'],
      explicit_mods: ['14% increased Quantity of Items found in your Maps'],
    },
  });
  assert.ok(tabletHtml.includes('Breach'));
  assert.ok(tabletHtml.includes('[implicit] 6 Maps in Range contain a Breach'));

  const gemHtml = renderClipboardInsightCardHtml({
    id: 'insight-00003',
    kind: 'gem',
    severity: 'good',
    headline: 'GEM UPGRADE — Spark Lv 18 (20% Q)',
    summary: 'Upgrades live Spark Lv 15 (0% Q) in Group #1.',
    detail: {
      kind: 'gem',
      status: 'upgrade',
      parsed: { name: 'Spark', gem_kind: 'skill', level: 18, quality: 20, sockets: 4 },
      planned_matches: [
        { group_index: 1, group_label: 'Spark', active_name: 'Spark', planned_level: 20, planned_quality: 20, in_live: true, live_level: 15, live_quality: 0 },
      ],
      support_probe: { group_index: 1, active_name: 'Spark', compatible: true, coverage_verified: true, dps_delta_pct: 11.4, note: '+11.4% Full DPS' },
    },
  });
  assert.ok(gemHtml.includes('PoB2 Support Probe'));
  assert.ok(gemHtml.includes('Planned Lv 20/20%'));

  const uncutHtml = renderClipboardInsightCardHtml({
    id: 'insight-00004',
    kind: 'uncut_gem',
    severity: 'good',
    headline: 'UNCUT SUPPORT GEM (T2) — 1 recommendation',
    summary: 'Cut Considered Casting (T2) for Group #1 Spark.',
    detail: {
      kind: 'uncut_gem',
      has_live_spec: true,
      parsed: { name: 'Uncut Support Gem', gem_kind: 'support', level_or_tier: 2 },
      recommendations: [
        { priority: 1, action: 'cut_new', gem_name: 'Considered Casting', attr: 'Int', gem_tier: 2, group_index: 1, group_label: 'Spark', reason: 'Planned in Group #1' },
      ],
      already_satisfied: ['Arcane Tempo'],
      future_unlocks: ['Spell Echo (T3)'],
    },
  });
  assert.ok(uncutHtml.includes('role="region" aria-labelledby='));
  assert.ok(uncutHtml.includes('<th scope="col">Gem</th>'));
  assert.ok(uncutHtml.includes('Considered Casting'));
  assert.ok(uncutHtml.includes('Higher-Tier Planned Unlocks (1)'));

  const runeInsight = {
    id: 'insight-00005',
    kind: 'socketable',
    severity: 'good',
    headline: 'RUNE — Iron Rune · Best: Weapon 1 (+6.4% DPS)',
    summary: 'Simulated across 2 eligible slots on WS 1.',
    detail: {
      kind: 'socketable',
      weapon_set: 1,
      best_slot: 'Weapon 1',
      parsed: { name: 'Iron Rune' },
      db_rune: { mod_type: 'Rune' },
      slot_simulations: [
        {
          slot: 'Weapon 1',
          item_name: 'Dusk Bow',
          socket_mode: 'fill_open',
          applied_lines: ['20% increased Physical Damage'],
          dps_delta: { delta: 420, pct: 6.4 },
          ehp_delta: { delta: 0, pct: 0 },
          phys_max_hit_delta: { delta: 0, pct: 0 },
          fire_res_delta: 0,
          cold_res_delta: 0,
          lightning_res_delta: 0,
          chaos_res_delta: 0,
          spirit_delta: 0,
        },
      ],
      warnings: [],
    },
  };
  const runeHtml = renderClipboardInsightCardHtml(runeInsight);
  assert.ok(runeHtml.includes('BEST'));
  assert.ok(runeHtml.includes('Dusk Bow'));
  assert.ok(runeHtml.includes('+6.4%'));

  const testerInsightHtml = renderItemEvalResultHtml({ result_kind: 'insight', insight: runeInsight });
  assert.ok(testerInsightHtml.includes('data-insight-kind="socketable"'));
  assert.ok(!testerInsightHtml.includes('data-action="equip-eval-item"'));

  assert.equal(mergeClipboardInsight([waystoneInsight], runeInsight, 2).length, 2);

  const cpBox = { innerHTML: '', hidden: false, querySelector: () => null, querySelectorAll: () => [] };
  const cp = mountCopilotPanel(cpBox, { isOffline: false });
  cp.update({ character: { slug: 'ranger' }, milestone: 'endgame', loot_evals: [], deaths: [] });
  cp.addClipboardInsight(waystoneInsight);
  assert.ok(cpBox.innerHTML.includes('Clipboard Intelligence (1)'));
  assert.ok(cpBox.innerHTML.includes('WAYSTONE DANGER (T15)'));
  assert.ok(!cpBox.innerHTML.includes('<textarea'), 'items are pasted in one place, on the Gear tab');

  const calls = [];
  const liveApi = createApiClient({
    mode: 'live',
    fetchFn: async (url, opts) => {
      calls.push({ url, method: opts.method, body: JSON.parse(opts.body) });
      return { ok: true, status: 200, text: async () => JSON.stringify({ result_kind: 'insight', insight: runeInsight }) };
    },
  });
  const inspectRes = await liveApi.inspectClipboard('ranger', { raw_text: 'Item Class: Socketable\nRarity: Currency\nIron Rune\n--------\nMartial Weapons: 20% increased Physical Damage' });
  assert.equal(calls[0].method, 'POST');
  assert.equal(calls[0].url, '/api/characters/ranger/clipboard-inspect');
  assert.equal(inspectRes.result_kind, 'insight');

  const offlineApi = createApiClient({ mode: 'offline', bootstrap: {} });
  await assert.rejects(() => offlineApi.inspectClipboard('ranger', { raw_text: 'test' }), { code: 'OFFLINE_READ_ONLY' });
});

test('bootstrapApp initializes hotReload and panels without TDZ ReferenceError', async () => {
  const { bootstrapApp } = await import('./app.js');
  const prevWindow = globalThis.window;
  const prevDocument = globalThis.document;
  const prevFetch = globalThis.fetch;
  const prevEventSource = globalThis.EventSource;
  const prevRaf = globalThis.requestAnimationFrame;
  const prevHtmlEl = globalThis.HTMLElement;
  const prevResizeObs = globalThis.ResizeObserver;

  const makeEl = (id = '') => {
    const attrs = new Map();
    const classes = new Set();
    const children = [];
    const subEls = new Map();
    const el = {
      id,
      tagName: 'DIV',
      dataset: {},
      style: {},
      innerHTML: '',
      textContent: '',
      value: '',
      hidden: false,
      disabled: false,
      checked: false,
      open: false,
      tabIndex: 0,
      scrollTop: 0,
      clientWidth: 800,
      clientHeight: 600,
      classList: {
        add: (...xs) => xs.forEach((x) => classes.add(x)),
        remove: (...xs) => xs.forEach((x) => classes.delete(x)),
        toggle: (x, force) => (force === undefined ? (classes.has(x) ? (classes.delete(x), false) : (classes.add(x), true)) : (force ? classes.add(x) : classes.delete(x), Boolean(force))),
        contains: (x) => classes.has(x),
      },
      setAttribute: (k, v) => attrs.set(k, String(v)),
      getAttribute: (k) => (attrs.has(k) ? attrs.get(k) : null),
      removeAttribute: (k) => attrs.delete(k),
      toggleAttribute: (k, force) => (force ? attrs.set(k, '') : attrs.delete(k)),
      addEventListener() {},
      removeEventListener() {},
      appendChild: (c) => { children.push(c); c.parentNode = el; return c; },
      remove() {},
      showModal() { el.open = true; },
      close() { el.open = false; },
      focus() {},
      scrollIntoView() {},
      querySelector: (sel) => {
        if (!subEls.has(sel)) subEls.set(sel, makeEl(sel));
        return subEls.get(sel);
      },
      querySelectorAll: () => [],
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 800, height: 600 }),
      getContext: () => ({
        save() {}, restore() {}, setTransform() {}, clearRect() {}, fillRect() {},
        beginPath() {}, arc() {}, fill() {}, stroke() {}, moveTo() {}, lineTo() {},
        fillText() {}, measureText: () => ({ width: 0 }), drawImage() {}, setLineDash() {},
        createRadialGradient: () => ({ addColorStop() {} }),
        createLinearGradient: () => ({ addColorStop() {} }),
      }),
    };
    return el;
  };

  const ids = {
    app: makeEl('app'),
    'header-mount': makeEl('header-mount'),
    'tree-mount': makeEl('tree-mount'),
    'empty-state-mount': makeEl('empty-state-mount'),
    'toast-mount': makeEl('toast-mount'),
    'panel-stats': makeEl('panel-stats'),
    'panel-skills': makeEl('panel-skills'),
    'panel-gear': makeEl('panel-gear'),
    'panel-copilot': makeEl('panel-copilot'),
    'panel-explorer': makeEl('panel-explorer'),
    'panel-progression': makeEl('panel-progression'),
  };
  const workspaceGrid = makeEl('workspace-grid');
  const inspectorBody = makeEl('inspector-body');
  const tablistEl = makeEl('tablist');
  const fetchUrls = [];
  const errors = [];

  globalThis.window = {
    location: { protocol: 'http:', host: '127.0.0.1:3737', origin: 'http://127.0.0.1:3737', href: 'http://127.0.0.1:3737/' },
    devicePixelRatio: 1,
    sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    addEventListener() {},
    removeEventListener() {},
    matchMedia: () => ({ matches: false, addEventListener() {} }),
  };
  globalThis.document = {
    readyState: 'complete',
    documentElement: makeEl('html'),
    body: makeEl('body'),
    getElementById: (id) => ids[id] || null,
    querySelector: (sel) => ({
      '.workspace-grid': workspaceGrid,
      '.inspector-body': inspectorBody,
      '.inspector-tabs': tablistEl,
    }[sel] || null),
    querySelectorAll: () => [],
    createElement: (tag) => Object.assign(makeEl(tag), { tagName: String(tag).toUpperCase() }),
    addEventListener() {},
    removeEventListener() {},
  };
  globalThis.EventSource = class {
    addEventListener() {}
    close() {}
  };
  globalThis.HTMLElement = class {};
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.requestAnimationFrame = () => 1;
  globalThis.fetch = async (url) => {
    const u = String(url);
    fetchUrls.push(u);
    if (u.includes('/api/client-log')) {
      errors.push(u);
      return { ok: true, status: 204, text: async () => '' };
    }
    if (u.includes('/api/health')) {
      return { ok: true, status: 200, text: async () => JSON.stringify({ ok: true, boot_id: 'boot-1', asset_rev: '1', upstream: {} }) };
    }
    if (u.includes('/api/characters')) {
      return { ok: true, status: 200, text: async () => JSON.stringify({ active_slug: null, characters: [] }) };
    }
    if (u.includes('/api/companion/status')) {
      return { ok: true, status: 200, text: async () => JSON.stringify({ active: false, client_log_path: null, current_zone: null }) };
    }
    return { ok: true, status: 200, text: async () => '{}' };
  };

  try {
    await bootstrapApp();
    assert.equal(ids.app.dataset.booted, '1');
    assert.ok(fetchUrls.some((u) => u.includes('/api/health')));
    assert.ok(fetchUrls.some((u) => u.includes('/api/characters')));
    assert.deepEqual(errors, []);
  } finally {
    globalThis.window = prevWindow;
    globalThis.document = prevDocument;
    globalThis.fetch = prevFetch;
    globalThis.EventSource = prevEventSource;
    globalThis.requestAnimationFrame = prevRaf;
    globalThis.HTMLElement = prevHtmlEl;
    globalThis.ResizeObserver = prevResizeObs;
  }
});

test('attribute picks banner is one line and opens the form in a dialog', async () => {
  const attrPicks = await import('./panels/live_attribute_picks.js');
  const picks = [
    { node_id: 1140, pool: 'set0', current: 'str' },
    { node_id: 15507, pool: 'set0', current: 'dex' },
    { node_id: 48401, pool: 'set0', current: 'int' },
    { node_id: 10909, pool: 'set0', current: 'dex' },
  ];

  const onlineHtml = attrPicks.renderAttributePicksHtml(picks, { offline: false, instanceId: 't1' });
  assert.ok(onlineHtml.includes('ATTRIBUTE PICKS'));
  assert.ok(onlineHtml.includes('4 attribute picks to confirm'));
  assert.ok(onlineHtml.includes('data-attr-review'));
  assert.ok(onlineHtml.includes('>Review<'));
  assert.ok(onlineHtml.includes('data-attr-later'));
  assert.ok(!onlineHtml.includes('<fieldset'));
  assert.ok(!onlineHtml.includes('type="radio"'));

  const singularHtml = attrPicks.renderAttributePicksHtml([picks[0]], { offline: false, instanceId: 't1' });
  assert.ok(singularHtml.includes('1 attribute pick to confirm'));
  assert.ok(!singularHtml.includes('1 attribute picks'));

  assert.equal(typeof attrPicks.renderAttributePicksFormHtml, 'function');
  const formHtml = attrPicks.renderAttributePicksFormHtml(picks, { instanceId: 't1' });
  assert.equal((formHtml.match(/<fieldset\b/g) || []).length, 4);
  for (const p of picks) {
    assert.ok(formHtml.includes(`name="attr-${p.node_id}" value="${p.current}" checked`));
    assert.ok(formHtml.includes(`data-attr-show="${p.node_id}"`));
  }
  assert.ok(formHtml.includes('>Confirm picks<'));
  assert.ok(formHtml.includes('data-attr-later'));

  const offlineHtml = attrPicks.renderAttributePicksHtml(picks, { offline: true, instanceId: 't1' });
  assert.ok(offlineHtml.includes('attr-picks-offline-list'));
  assert.ok(offlineHtml.includes('Node 1140: Str'));
  assert.ok(offlineHtml.includes('Node 15507: Dex'));
  assert.ok(offlineHtml.includes('Node 48401: Int'));
  assert.ok(offlineHtml.includes('Node 10909: Dex'));
  assert.ok(!offlineHtml.includes('data-attr-review'));
  assert.ok(!offlineHtml.includes('>Review<'));
});
