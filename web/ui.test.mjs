import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  MILESTONES_ORDER,
  NODE_COLORS,
  VALID_NODE_KINDS,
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
  formatCompactNumber,
  formatSignedDelta,
  formatUnlockConstraints,
  formatVerdictBadge,
  getFallbackFloors,
  getMilestoneViewState,
  getNodeVisualSpec,
  hitTestNode,
  parseRawItemHeader,
  resolveNodeAllocation,
  resolveRovingIndex,
  screenToWorld,
  validateSection613PayloadShape,
  worldToScreen,
  zoomCameraAtPoint,
} from './core.js';

import { ApiError, createApiClient, detectBootstrapMode } from './api.js';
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
  getCompanionIndicator,
  hasCompanionAlert,
  renderUpstreamQualificationHtml,
  summarizeUpstreamQualification,
} from './companion_api.js';
import {
  ATTRIBUTE_ICON_PATHS,
  collectRequiredAtlasNames,
  computeMainCircleAngle,
  filterVisibleAscendancyPlates,
  hitTestSpriteNode,
  resolveNodeFrameKey,
  resolveNodeIconPath,
  resolveNodeSpriteDimensions,
  resolveSkillSpriteLookupKeys,
  splitRequiredAtlasNames,
} from './tree-sprite-spec.js';
import {
  createNodeSpatialIndex,
  filterPreparedTreeNodes,
  prepareTreeGeometry,
  querySpatialHitNode,
} from './tree-spatial.js';
import { createTreeSpriteStore } from './tree-sprites.js';
import { isEditableTarget } from './app.js';
import { formatAscendancyName, formatCharacterOptionLabel, isPointerOutsideRect } from './panels/header.js';
import { buildDeathRecapPrefill } from './panels/copilot.js';
import {
  extractGearCardModLines,
  formatSkillRole,
  formatWeaponSetsLabel,
} from './panels/skills_gear.js';
import { formatCountLabel, formatMaxHitRatioMeta, mountStatsPanel } from './panels/stats.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const mockFixture = JSON.parse(fs.readFileSync(path.join(__dirname, 'mock_fixture.json'), 'utf8'));

test('Syntax check: every .js and .mjs file under web/ passes node --check', () => {
  const files = [
    path.join(__dirname, 'core.js'),
    path.join(__dirname, 'api.js'),
    path.join(__dirname, 'companion_api.js'),
    path.join(__dirname, 'tree-sprite-spec.js'),
    path.join(__dirname, 'tree-spatial.js'),
    path.join(__dirname, 'tree-sprites.js'),
    path.join(__dirname, 'tree-scene.js'),
    path.join(__dirname, 'tree-canvas.js'),
    path.join(__dirname, 'app.js'),
    path.join(__dirname, 'ui.test.mjs'),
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

test('mock_fixture.json strictly conforms to §6.13 geometry, overview, audit, and Witch/Blood Mage data', () => {
  const errors = validateSection613PayloadShape(mockFixture);
  assert.deepEqual(errors, [], `Schema errors: ${errors.join('; ')}`);

  assert.equal(mockFixture.geometry.class, 'Witch');
  assert.equal(mockFixture.geometry.ascendancy, 'Witch2');
  assert.equal(mockFixture.geometry.class_start_node_id, 54447);
  assert.equal(mockFixture.geometry.ascendancy_start_node_id, 59822);
  assert.ok(mockFixture.geometry.nodes.length >= 150);
  assert.ok(mockFixture.geometry.edges.some((e) => e.orbit_x !== null && e.orbit_y !== null));

  const milestoneNames = mockFixture.overview.staged_milestones.map((m) => m.milestone);
  assert.deepEqual(milestoneNames, MILESTONES_ORDER);
  assert.ok(mockFixture.overview.audit && mockFixture.overview.audit.passed === true);
  assert.ok(mockFixture.overview.deaths.length >= 1);
  assert.ok(mockFixture.overview.loot_evals.length >= 1);
});

test('Geometry math: bounds, curved orbital arcs, degenerate fallbacks, camera zoom & hit-testing', () => {
  const bounds = computeTreeBounds(mockFixture.geometry.nodes);
  assert.equal(bounds.min_x, mockFixture.geometry.bounds.min_x);
  assert.equal(bounds.max_y, mockFixture.geometry.bounds.max_y);

  // Valid orbital arc on circle centered at (0, 0), radius 100
  const nA = { id: 1, x: 100, y: 0 };
  const nB = { id: 2, x: 0, y: 100 };
  const arc = computeOrbitArcGeometry(nA, nB, { from: 1, to: 2, orbit: 3, orbit_x: 0, orbit_y: 0 });
  assert.equal(arc.type, 'arc');
  assert.ok(Math.abs(arc.radius - 100) < 1e-6);
  assert.ok(arc.sweepAngle <= Math.PI);
  assert.equal(arc.anticlockwise, false);

  // Shorter arc going clockwise (-90deg)
  const nC = { id: 3, x: 0, y: -100 };
  const arcCCW = computeOrbitArcGeometry(nA, nC, { from: 1, to: 3, orbit: 3, orbit_x: 0, orbit_y: 0 });
  assert.equal(arcCCW.type, 'arc');
  assert.equal(arcCCW.anticlockwise, true);

  // Real curved edge from mock_fixture.json
  const curvedEdge = mockFixture.geometry.edges.find((e) => e.orbit_x !== null && e.orbit_y !== null);
  const nodeMap = new Map(mockFixture.geometry.nodes.map((n) => [n.id, n]));
  const realArc = computeOrbitArcGeometry(nodeMap.get(curvedEdge.from), nodeMap.get(curvedEdge.to), curvedEdge);
  assert.equal(realArc.type, 'arc');
  assert.ok(realArc.radius > 10);

  // Degenerate / collinear / null orbit fallbacks must return straight line
  assert.equal(computeOrbitArcGeometry(nA, nB, { orbit_x: null, orbit_y: null }).type, 'line');
  assert.equal(computeOrbitArcGeometry(nA, { id: 4, x: -100, y: 0 }, { orbit_x: 0, orbit_y: 0 }).type, 'line');
  assert.equal(computeOrbitArcGeometry(nA, { id: 5, x: 500, y: 0 }, { orbit_x: 0, orbit_y: 0 }).type, 'line');

  // Camera zoom pins world coordinate under cursor
  const cam0 = fitBoundsCamera(bounds, 1000, 800, 60);
  const cursorScreen = { x: 320, y: 240 };
  const worldBefore = screenToWorld(cursorScreen.x, cursorScreen.y, cam0);
  const cam1 = zoomCameraAtPoint(cam0, cursorScreen.x, cursorScreen.y, 1.5);
  const worldAfter = screenToWorld(cursorScreen.x, cursorScreen.y, cam1);
  assert.ok(Math.abs(worldBefore.x - worldAfter.x) < 1e-6);
  assert.ok(Math.abs(worldBefore.y - worldAfter.y) < 1e-6);
  const backScreen = worldToScreen(worldAfter.x, worldAfter.y, cam1);
  assert.ok(Math.abs(backScreen.x - cursorScreen.x) < 1e-6);

  // Hit-testing finds start node
  const startNode = nodeMap.get(54447);
  const hit = hitTestNode(mockFixture.geometry.nodes, startNode.x + 2, startNode.y - 2, 0.1);
  assert.equal(hit?.id, 54447);
  assert.equal(hitTestNode(mockFixture.geometry.nodes, 999999, 999999, 0.1), null);

  // All 10 §6.13 node kinds have distinct visual descriptors
  for (const kind of VALID_NODE_KINDS) {
    const spec = getNodeVisualSpec(kind);
    assert.ok(spec.radius > 0 && spec.shape && spec.label);
  }
});

test('Live vs Planned diff, milestone scrubbing, allocation colors, and preview state merging', () => {
  const diffNull = computeLivePlannedDiff(null);
  assert.equal(diffNull.available, false);

  const diff = computeLivePlannedDiff(mockFixture.overview.live_tree_diff);
  assert.equal(diff.available, true);
  assert.ok(diff.onlyInPlanned.has(57513));
  assert.ok(diff.onlyInLive.has(22419));

  // Scrub milestone slider from act1 to endgame
  const act1View = getMilestoneViewState(mockFixture.overview, 'act1');
  assert.equal(act1View.isScrubbed, true);
  assert.equal(act1View.level, 16);
  assert.ok(act1View.set0.has(51184));
  assert.ok(!act1View.set0.has(57513));

  const endgameView = getMilestoneViewState(mockFixture.overview, 'endgame');
  assert.equal(endgameView.isScrubbed, false);
  assert.ok(endgameView.set0.has(57513));

  // Color allocation checks: Set 0 (gold), WS1 (crimson), WS2 (cyan), WS3 (violet), Anointed, Diff
  const allocSet0 = resolveNodeAllocation(51184, endgameView, { classStartId: 54447 });
  assert.equal(allocSet0.color, NODE_COLORS.set0);

  const ws1Id = mockFixture.overview.tree_state.weapon_set_1[0];
  const allocWs1 = resolveNodeAllocation(ws1Id, endgameView, { classStartId: 54447 });
  assert.equal(allocWs1.color, NODE_COLORS.ws1);

  const ws2Id = mockFixture.overview.tree_state.weapon_set_2[0];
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

  // Preview staging builders
  const pendingAdd = new Map([[999, { id: 999, weapon_set: 2, attribute: 'int' }]]);
  const pendingRemove = new Set([ws1Id]);
  const previewReq = buildEvalPreviewRequest(pendingAdd, pendingRemove, 'endgame');
  assert.deepEqual(previewReq, {
    add_nodes: [{ id: 999, weapon_set: 2, attribute: 'int' }],
    remove_nodes: [ws1Id],
    milestone: 'endgame',
  });

  const savePayload = buildEffectiveTreePayload(mockFixture.overview.tree_state, pendingAdd, pendingRemove, 'endgame');
  assert.ok(savePayload.weapon_set_2.includes(999));
  assert.ok(!savePayload.weapon_set_1.includes(ws1Id));
  assert.ok(savePayload.attributes.int.includes(999));
});

test('Search filtering, tooltip formatters, escaping, and verdict badges', () => {
  const search = filterTreeNodes(mockFixture.geometry.nodes, 'Eldritch');
  assert.ok(search.matchedIds.has(57513));
  assert.equal(search.results[0].id, 57513);

  const statSearch = filterTreeNodes(mockFixture.geometry.nodes, 'Recoup');
  assert.ok(statSearch.matchedIds.size >= 1);

  assert.equal(cleanStatText('[EnergyShield|Energy Shield]'), 'Energy Shield');
  assert.deepEqual(formatAnointRecipe(['LiquidEnvy', 'DilutedLiquidGreed']), ['Liquid Envy', 'Diluted Liquid Greed']);

  const nodeMap = new Map(mockFixture.geometry.nodes.map((n) => [n.id, n]));
  const constraints = formatUnlockConstraints([8415], nodeMap);
  assert.equal(constraints[0], 'Requires node: Sanguimancy (#8415)');

  assert.equal(escapeHtml('<script>alert("x")</script>'), '&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;');
  assert.equal(formatCompactNumber(168420), '168.4K');
  assert.equal(formatSignedDelta(1240, 7.4), '+1,240 (+7.4%)');
  assert.equal(formatSignedDelta(124000, 18.2), '+124.0K (+18.2%)');
  assert.deepEqual(formatVerdictBadge('upgrade'), { text: 'UPGRADE', tone: 'good' });
  assert.deepEqual(formatVerdictBadge('warning'), { text: 'WARNING', tone: 'warn' });
  assert.deepEqual(formatVerdictBadge('downgrade'), { text: 'DOWNGRADE', tone: 'bad' });

  const parsed = parseRawItemHeader(mockFixture.overview.spec.items[0].raw);
  assert.equal(parsed.rarity, 'RARE');
  assert.equal(parsed.title, 'Bloodspike Spire');
  assert.equal(parsed.baseName, 'Attuned Wand');
  assert.equal(getFallbackFloors('balanced', 'endgame').phys, 8000);
});

test('Bootstrap detection & 3-mode API client conformance to §6.13', async () => {
  // 1. Offline mode detection and zero fetch calls
  const offlineWin = {
    __POE2LAB_BOOTSTRAP__: {
      offline: true,
      characters: mockFixture.characters.characters,
      active_slug: mockFixture.characters.active_slug,
      geometry: mockFixture.geometry,
      overview: mockFixture.overview,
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
  await assert.rejects(() => offlineApi.saveTree('witch-bloodmage-sanguine', {}), (err) => err instanceof ApiError && err.code === 'OFFLINE_READ_ONLY');

  // 2. Demo mode detection & local fixture operations
  const demoDet = detectBootstrapMode({ location: { search: '?demo=1' } });
  assert.equal(demoDet.mode, 'demo');
  const demoApi = createApiClient({ mode: 'demo', demoFixtureData: mockFixture });
  const demoPreview = await demoApi.evalPreview('witch-bloodmage-sanguine', {
    add_nodes: [{ id: 13511, weapon_set: 1 }],
    remove_nodes: [],
  });
  assert.equal(demoPreview.legal, false); // Jewel socket in WS1 must fail legality rule 2

  // 3. Live mode exact §6.13 URL / method / body verification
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
      if (url.endsWith('/tree/save')) {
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
  await liveApi.getOverview('test-char', { spec: 'live', milestone: 'early-maps' });
  await liveApi.evalPreview('test-char', { add_nodes: [{ id: 100, weapon_set: 0 }], remove_nodes: [], milestone: 'endgame' });
  await liveApi.evalItem('test-char', { raw_text: 'Rarity: RARE', slot: 'Wand' });
  await liveApi.rankSupports('test-char', { group_index: 1, top: 15 });
  await liveApi.runSensitivity('test-char');
  await liveApi.exportBuild('test-char', { install: true, create_dir: true });
  await liveApi.logDeath('test-char', { damage_type: 'chaos', kind: 'dot', source: 'Viper', area_mods: [], notes: '' });
  await liveApi.searchIndex({ q: 'Bonestorm', kind: 'gem', limit: 20 });
  await liveApi.querySynergy({ mechanic: 'bleed', include_unverified: false, limit: 20 });

  await assert.rejects(
    () => liveApi.saveTree('test-char', { set0: [99], weapon_set_1: [], weapon_set_2: [], weapon_set_3: [], attributes: { str: [], dex: [], int: [] }, variants: {} }),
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
      'GET /api/characters/test-char/overview?spec=live&milestone=early-maps',
      'POST /api/characters/test-char/eval-preview',
      'POST /api/characters/test-char/item-eval',
      'POST /api/characters/test-char/supports',
      'POST /api/characters/test-char/sensitivity',
      'POST /api/characters/test-char/export',
      'POST /api/characters/test-char/deaths',
      'GET /api/search?q=Bonestorm&kind=gem&limit=20',
      'GET /api/synergy?mechanic=bleed&include_unverified=false&limit=20',
      'POST /api/characters/test-char/tree/save',
    ]
  );
});

test('All UI ES6 modules import cleanly without DOM globals and contain zero external CDN links', async () => {
  const [appMod, compApiMod, compBarMod, spriteSpecMod, spatialMod, spritesMod, sceneMod, treeMod, headerMod, statsMod, skillsMod, copilotMod, explorerMod] = await Promise.all([
    import('./app.js'),
    import('./companion_api.js'),
    import('./panels/companion_bar.js'),
    import('./tree-sprite-spec.js'),
    import('./tree-spatial.js'),
    import('./tree-sprites.js'),
    import('./tree-scene.js'),
    import('./tree-canvas.js'),
    import('./panels/header.js'),
    import('./panels/stats.js'),
    import('./panels/skills_gear.js'),
    import('./panels/copilot.js'),
    import('./panels/explorer.js'),
  ]);

  assert.equal(typeof appMod.bootstrapApp, 'function');
  assert.equal(typeof compApiMod.createCompanionClient, 'function');
  assert.equal(typeof compBarMod.mountCompanionControls, 'function');
  assert.equal(typeof compBarMod.wireCompanionWorkbench, 'function');
  assert.equal(typeof spriteSpecMod.resolveNodeFrameKey, 'function');
  assert.equal(typeof spatialMod.createNodeSpatialIndex, 'function');
  assert.equal(typeof spritesMod.createTreeSpriteStore, 'function');
  assert.equal(typeof sceneMod.createTreeSceneRenderer, 'function');
  assert.equal(typeof treeMod.mountSkillTreeCanvas, 'function');
  assert.equal(typeof headerMod.mountHeaderPanel, 'function');
  assert.equal(typeof statsMod.mountStatsPanel, 'function');
  assert.equal(typeof skillsMod.mountSkillsGearPanel, 'function');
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
  assert.ok(
    collectRequiredAtlasNames(
      { backgrounds: { center: { atlas: 'background-witch' }, ascendancies: plates } },
      { isOffline: false }
    ).includes('background-witch')
  );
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

  const statsBox = { innerHTML: '' };
  const statsPanel = mountStatsPanel(statsBox);
  statsPanel.render(mockFixture.overview);
  assert.ok(statsBox.innerHTML.includes('1 claim'));
  assert.equal(statsBox.innerHTML.includes('1 claims'), false);
  assert.ok(statsBox.innerHTML.includes('3.39× vs hit'));

  const pass0FailOverview = {
    ...mockFixture.overview,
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
  for (let i = 1; i <= 6; i += 1) {
    assert.ok(statsBox.innerHTML.includes(`Pass ${i} ·`), `Expected blocked row for Pass ${i}`);
  }
  assert.equal((statsBox.innerHTML.match(/BLOCKED/g) || []).length >= 6, true);

  assert.equal(isEditableTarget({ tagName: 'INPUT' }), true);
  assert.equal(isEditableTarget({ tagName: 'TEXTAREA' }), true);
  assert.equal(isEditableTarget({ tagName: 'SELECT' }), true);
  assert.equal(isEditableTarget({ tagName: 'DIV', isContentEditable: true }), true);
  assert.equal(isEditableTarget({ tagName: 'DIV', isContentEditable: false }), false);
  assert.equal(isEditableTarget({ tagName: 'BODY' }), false);
  assert.equal(isEditableTarget(null), false);
});

test('Spatial hash grid hit-test parity, precomputed search index, atlas priority, and deduplicated offline bootstrap', async () => {
  const nodes = mockFixture.geometry.nodes;
  const spatial = createNodeSpatialIndex(nodes, 256);

  for (const scale of [0.03, 0.08, 0.22]) {
    for (const spritesReady of [false, true]) {
      for (const node of nodes.slice(0, 60)) {
        for (const [dx, dy] of [[0, 0], [8, -6], [-12, 11]]) {
          const wx = node.x + dx;
          const wy = node.y + dy;
          const expected = spritesReady
            ? hitTestSpriteNode(nodes, wx, wy, scale, true)
            : hitTestNode(nodes, wx, wy, scale);
          const actual = querySpatialHitNode(spatial, wx, wy, scale, spritesReady);
          assert.equal(actual?.id ?? null, expected?.id ?? null);
        }
      }
      assert.equal(querySpatialHitNode(spatial, 999999, 999999, scale, spritesReady), null);
    }
  }

  const prepared = prepareTreeGeometry(mockFixture.geometry);
  for (const q of ['Eldritch', 'Recoup', '54447', 'Liquid', 'nonexistent_xyz']) {
    const linear = filterTreeNodes(nodes, q, 20);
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
    characters: mockFixture.characters.characters,
    geometries: { 'Witch:Witch2': mockFixture.geometry },
    overviews: { 'witch-bloodmage-sanguine': mockFixture.overview },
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
  assert.equal(geom, mockFixture.geometry);
  const ov = await dedupApi.getOverview('witch-bloodmage-sanguine');
  assert.equal(ov.eval.headline.full_dps, mockFixture.overview.eval.headline.full_dps);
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
  const overviewWithPartial = structuredClone(mockFixture.overview);
  overviewWithPartial.audit.pass1_coverage.passive_issues = [
    { node_id: 42, name: 'Test Node', unparsed_lines: [], partial_lines: [{ line: '+10% test mod', extra: 'if recent' }] },
  ];
  mountStatsPanel(statsBox).render(overviewWithPartial);
  assert.ok(statsBox.innerHTML.includes('<h2 class="card-title">'));
  assert.ok(statsBox.innerHTML.includes('<th scope="col">Var</th>'));
  assert.ok(statsBox.innerHTML.includes('+10% test mod (extra: if recent)'));
  assert.ok(!statsBox.innerHTML.includes('[object Object]'));
});

test('Companion SSE state reducer, banner/upstream/death formatters, and live vs demo/offline client isolation', async () => {
  assert.equal(COMPANION_SSE_EVENTS.length, 8);

  let state = createDefaultCompanionState();
  assert.equal(hasCompanionAlert(state), false);
  assert.equal(getCompanionIndicator(state, 'open', 'live').label, 'Idle');
  assert.equal(getCompanionIndicator(state, 'open', 'offline').label, 'Offline');
  assert.equal(getCompanionIndicator(state, 'open', 'demo').label, 'Demo');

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
  assert.equal(
    formatLootEvalNotification({ verdict: 'warning', record: { base_type: 'Attuned Wand', dps_delta_pct: -2.0 } }).tone,
    'warn'
  );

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
  const summary = summarizeUpstreamQualification(qualReport);
  assert.equal(summary.doctorOk, true);
  assert.equal(summary.coverageChanges[0], 'gem full +6 (200→206)');
  assert.equal(summary.characters[0].slug, 'sorc-varashta');
  assert.equal(summary.characters[0].unparsedAfter, 1);
  const qualHtml = renderUpstreamQualificationHtml(qualReport);
  assert.ok(qualHtml.includes('sorc-varashta'));
  assert.ok(qualHtml.includes('gem full +6 (200→206)'));
  assert.ok(qualHtml.includes('Unparsed 3→1'));

  for (const nonLiveMode of ['demo', 'offline']) {
    let fetchCount = 0;
    let sseCount = 0;
    const client = createCompanionClient({
      mode: nonLiveMode,
      fetchFn: async () => {
        fetchCount += 1;
        throw new Error('unexpected fetch in non-live mode');
      },
      EventSourceCtor: class UnexpectedEventSource {
        constructor() {
          sseCount += 1;
          throw new Error('unexpected EventSource in non-live mode');
        }
      },
    });
    const sub = client.subscribe({ onEvent: () => {} });
    sub.close();
    const st = await client.getStatus();
    assert.equal(st.companion_mode, false);
    const up = await client.getUpstreamStatus();
    assert.equal(up.update_available, false);
    await assert.rejects(() => client.updateCompanion({ watch_enabled: true }), (err) => err instanceof ApiError && err.code === 'COMPANION_LIVE_ONLY');
    await assert.rejects(() => client.shutdownSession(), (err) => err instanceof ApiError && err.code === 'COMPANION_LIVE_ONLY');
    assert.equal(fetchCount, 0);
    assert.equal(sseCount, 0);
  }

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
  await liveClient.updateCompanion({ watch_enabled: true, auto_install_build: true });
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
      'POST /api/characters/sorc-varashta/snapshot-clipboard',
      'GET /api/upstream/status',
      'POST /api/upstream/check',
      'POST /api/upstream/apply',
      'POST /api/session/shutdown',
    ]
  );
});
