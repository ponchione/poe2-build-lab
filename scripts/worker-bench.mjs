#!/usr/bin/env node
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const FIXTURE_XML = path.join(
  REPO_ROOT,
  'tests',
  'fixtures',
  'regress',
  'shadow_infiltrator_savedb.xml'
);
const DB_PATH = path.join(REPO_ROOT, 'data', 'poe2.db');
const LUAJIT_BIN = path.join(REPO_ROOT, '.runtime', 'bin', 'luajit');
const WORKER_SCRIPT = path.join(REPO_ROOT, 'lua', 'pob2_worker.lua');
const POB2_SRC_DIR = path.join(REPO_ROOT, 'vendor', 'PathOfBuilding-PoE2', 'src');
const LUAUTF8_LIB_DIR = path.join(REPO_ROOT, '.runtime', 'lib');

const MISMATCH_ARRAY_FIELDS = [
  'identity_mismatches',
  'dropped_passives',
  'weapon_set_mismatches',
  'illegal_weapon_set_nodes',
  'unassigned_attribute_nodes',
  'attribute_override_mismatches',
  'variant_override_mismatches',
  'unresolved_gems',
  'skill_mismatches',
  'unequipped_items',
  'config_mismatches',
  'rune_mismatches',
];

function parseBudget(envName, fallback) {
  const raw = process.env[envName];
  if (raw === undefined || raw.trim() === '') return fallback;
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error(`${envName} must be a positive number, got ${JSON.stringify(raw)}`);
  }
  return parsed;
}

function readProcMemoryMb(pid) {
  const text = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
  const rssMatch = /^VmRSS:\s+(\d+)\s+kB/m.exec(text);
  const hwmMatch = /^VmHWM:\s+(\d+)\s+kB/m.exec(text);
  if (!rssMatch || !hwmMatch) {
    throw new Error(`Could not parse VmRSS/VmHWM from /proc/${pid}/status`);
  }
  return {
    rssMb: Number(rssMatch[1]) / 1024,
    hwmMb: Number(hwmMatch[1]) / 1024,
  };
}

function selectDeltaNodes(xmlText, targetAdds, targetRemoves) {
  const specMatch = /<Spec[^>]*\bnodes="([^"]+)"/.exec(xmlText);
  if (!specMatch) {
    throw new Error(`Could not extract allocated nodes from ${FIXTURE_XML}`);
  }
  const allocated = new Set(
    specMatch[1]
      .split(',')
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n > 0)
  );

  if (!fs.existsSync(DB_PATH)) {
    throw new Error(`Missing ${DB_PATH}; run 'make ingest' first.`);
  }
  const db = new DatabaseSync(DB_PATH, { open: true, readOnly: true });
  try {
    const edges = db.prepare('SELECT from_id, to_id FROM passive_edges').all();
    const unallocNeighbors = new Set();
    for (const edge of edges) {
      if (allocated.has(edge.from_id) && !allocated.has(edge.to_id)) {
        unallocNeighbors.add(edge.to_id);
      }
    }

    const getPassive = db.prepare(
      "SELECT name, json FROM entities WHERE kind = 'passive' AND id = ?"
    );

    const isSimpleStatNode = (row) => {
      if (!row) return false;
      const data = JSON.parse(row.json);
      if (
        row.name === 'Attribute' ||
        data.isAttribute ||
        data.is_attribute ||
        data.isKeystone ||
        data.is_keystone ||
        data.isJewelSocket ||
        data.is_jewel_socket ||
        data.ascendancyName ||
        data.ascendancy_name ||
        data.isMultipleChoice ||
        data.isMultipleChoiceOption ||
        data.isClassStart ||
        data.classStartIndex !== undefined ||
        data.kind === 'class_start' ||
        data.kind === 'asc_start'
      ) {
        return false;
      }
      return Array.isArray(data.stats) && data.stats.length > 0;
    };

    const addNodes = [];
    for (const nid of [...unallocNeighbors].sort((a, b) => a - b)) {
      if (isSimpleStatNode(getPassive.get(String(nid)))) {
        addNodes.push(nid);
        if (addNodes.length >= targetAdds) break;
      }
    }

    const removeNodes = [];
    for (const nid of [...allocated].sort((a, b) => a - b)) {
      if (isSimpleStatNode(getPassive.get(String(nid)))) {
        removeNodes.push(nid);
        if (removeNodes.length >= targetRemoves) break;
      }
    }

    if (addNodes.length < targetAdds || removeNodes.length < targetRemoves) {
      throw new Error(
        `Insufficient delta test nodes found (add=${addNodes.length}/${targetAdds}, remove=${removeNodes.length}/${targetRemoves})`
      );
    }
    return { addNodes, removeNodes };
  } finally {
    db.close();
  }
}

function findAppliedStateMismatches(appliedState) {
  const issues = [];
  for (const field of MISMATCH_ARRAY_FIELDS) {
    const val = appliedState?.[field];
    if (Array.isArray(val) && val.length > 0) {
      issues.push(`${field}=${JSON.stringify(val)}`);
    }
  }
  return issues;
}

function percentile(sortedValues, p) {
  if (sortedValues.length === 0) return 0;
  const idx = Math.min(
    sortedValues.length - 1,
    Math.max(0, Math.ceil((sortedValues.length * p) / 100) - 1)
  );
  return sortedValues[idx];
}

function median(sortedValues) {
  if (sortedValues.length === 0) return 0;
  const mid = Math.floor(sortedValues.length / 2);
  if (sortedValues.length % 2 === 1) return sortedValues[mid];
  return (sortedValues[mid - 1] + sortedValues[mid]) / 2;
}

function assertValidOutputs(label, outputs, nonFinite) {
  const nonFiniteKeys = Object.keys(nonFinite || {});
  if (nonFiniteKeys.length > 0) {
    throw new Error(`${label} produced non-finite outputs: ${JSON.stringify(nonFinite)}`);
  }
  for (const key of ['FullDPS', 'Life', 'TotalEHP', 'PhysicalMaximumHitTaken']) {
    const val = outputs?.[key];
    if (typeof val !== 'number' || !Number.isFinite(val) || val <= 0) {
      throw new Error(`${label} invalid output ${key}=${JSON.stringify(val)}`);
    }
  }
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function stopChild(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const exited = new Promise((resolve) => child.once('exit', () => resolve(true)));
  try {
    child.stdin.end();
  } catch {}
  const clean = await Promise.race([exited, sleep(2000).then(() => false)]);
  if (!clean && child.exitCode === null && child.signalCode === null) {
    try {
      child.kill('SIGKILL');
    } catch {}
    await Promise.race([exited, sleep(1000)]);
  }
}

async function main() {
  const jsonMode = process.argv.includes('--json');

  for (const required of [LUAJIT_BIN, WORKER_SCRIPT, POB2_SRC_DIR, FIXTURE_XML]) {
    if (!fs.existsSync(required)) {
      throw new Error(`Missing required path: ${required}`);
    }
  }

  const bootBudgetMs = parseBudget('POE2LAB_BUDGET_BOOT_MS', 5000);
  const loadBudgetMs = parseBudget('POE2LAB_BUDGET_LOAD_MS', 3000);
  const deltaMedianBudgetMs = parseBudget('POE2LAB_BUDGET_DELTA_MS', 50);
  const deltaP95BudgetMs = parseBudget(
    'POE2LAB_BUDGET_DELTA_P95_MS',
    Math.round(deltaMedianBudgetMs * 2)
  );
  const rssBudgetMb = parseBudget('POE2LAB_BUDGET_RSS_MB', 768);
  const rssGrowthBudgetMb = parseBudget('POE2LAB_BUDGET_RSS_GROWTH_MB', 128);

  const xmlText = fs.readFileSync(FIXTURE_XML, 'utf8');
  const { addNodes, removeNodes } = selectDeltaNodes(xmlText, 10, 10);

  const workerEnv = { ...process.env };
  delete workerEnv.REGENERATE_MOD_CACHE;
  delete workerEnv.CI;
  delete workerEnv.LUA_INIT;
  delete workerEnv.LUA_INIT_5_1;
  workerEnv.LUA_PATH = '../runtime/lua/?.lua;../runtime/lua/?/init.lua;;';
  workerEnv.LUA_CPATH = `${LUAUTF8_LIB_DIR}/?.so;;`;

  const bootStart = performance.now();
  const child = spawn(LUAJIT_BIN, [WORKER_SCRIPT], {
    cwd: POB2_SRC_DIR,
    env: workerEnv,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  let stderrBuf = '';
  child.stderr.on('data', (chunk) => {
    if (stderrBuf.length < 32768) {
      stderrBuf += chunk.toString('utf8');
    }
  });

  const rl = createInterface({ input: child.stdout });
  const lineQueue = [];
  const lineWaiters = [];
  let closed = false;

  rl.on('line', (line) => {
    if (lineWaiters.length > 0) {
      const waiter = lineWaiters.shift();
      clearTimeout(waiter.timer);
      waiter.resolve(line);
    } else {
      lineQueue.push(line);
    }
  });

  child.once('exit', (code, signal) => {
    closed = true;
    while (lineWaiters.length > 0) {
      const waiter = lineWaiters.shift();
      clearTimeout(waiter.timer);
      waiter.reject(
        new Error(`Worker exited unexpectedly (code=${code}, signal=${signal}); stderr:\n${stderrBuf}`)
      );
    }
  });

  function readLine(timeoutMs) {
    if (lineQueue.length > 0) {
      return Promise.resolve(lineQueue.shift());
    }
    if (closed) {
      return Promise.reject(new Error(`Worker already exited; stderr:\n${stderrBuf}`));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = lineWaiters.findIndex((w) => w.resolve === resolve);
        if (idx !== -1) lineWaiters.splice(idx, 1);
        reject(new Error(`Timed out after ${timeoutMs}ms waiting for worker frame; stderr:\n${stderrBuf}`));
      }, timeoutMs);
      lineWaiters.push({ resolve, reject, timer });
    });
  }

  let nextReqId = 1;
  async function rpc(method, params, timeoutMs = 30000) {
    const id = nextReqId++;
    const started = performance.now();
    child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
    const raw = await readLine(timeoutMs);
    const elapsedMs = performance.now() - started;
    const frame = JSON.parse(raw);
    if (frame.id !== id) {
      throw new Error(`RPC id mismatch for ${method}: expected ${id}, got ${frame.id}`);
    }
    if (!frame.ok) {
      throw new Error(`RPC ${method} failed: ${JSON.stringify(frame.error)}`);
    }
    return { result: frame.result, elapsedMs };
  }

  try {
    const helloRaw = await readLine(Math.max(bootBudgetMs * 3, 20000));
    const bootMs = performance.now() - bootStart;
    const hello = JSON.parse(helloRaw);
    if (hello.event !== 'hello') {
      throw new Error(`Expected hello frame, got: ${helloRaw}`);
    }
    const bootMem = readProcMemoryMb(child.pid);

    const loadCall = await rpc('load', { xml: xmlText });
    const mismatches = findAppliedStateMismatches(loadCall.result.applied_state);
    if (mismatches.length > 0) {
      throw new Error(`APPLIED_STATE_MISMATCH on load: ${mismatches.join('; ')}`);
    }
    const stateId = loadCall.result.state_id;

    const evalBase = await rpc('eval', { state_id: stateId });
    assertValidOutputs('baseline eval', evalBase.result.outputs, evalBase.result.non_finite_outputs);
    const loadMem = readProcMemoryMb(child.pid);

    const overrides = [
      ...addNodes.map((nid) => ({ add_nodes: [{ node_id: nid, alloc_mode: 0 }] })),
      ...removeNodes.map((nid) => ({ remove_nodes: [nid] })),
    ];

    const deltaLatenciesMs = [];
    let observedStatChange = false;
    const baseEhp = evalBase.result.outputs.TotalEHP;
    const baseDps = evalBase.result.outputs.FullDPS;

    for (let i = 0; i < overrides.length; i += 1) {
      const deltaCall = await rpc('delta', {
        state_id: stateId,
        overrides: [overrides[i]],
      });
      const batch = deltaCall.result.results;
      if (!Array.isArray(batch) || batch.length !== 1) {
        throw new Error(`delta #${i + 1} returned unexpected results count`);
      }
      assertValidOutputs(
        `delta #${i + 1}`,
        batch[0].outputs,
        batch[0].non_finite_outputs
      );
      if (
        Math.abs(batch[0].outputs.TotalEHP - baseEhp) > 1e-6 ||
        Math.abs(batch[0].outputs.FullDPS - baseDps) > 1e-6
      ) {
        observedStatChange = true;
      }
      deltaLatenciesMs.push(deltaCall.elapsedMs);
    }

    if (!observedStatChange) {
      throw new Error('Delta batch produced zero stat changes across all 20 passive overrides');
    }

    const postDeltaMem = readProcMemoryMb(child.pid);
    const rssGrowthMb = Math.max(0, postDeltaMem.rssMb - loadMem.rssMb);
    const peakRssMb = Math.max(postDeltaMem.rssMb, postDeltaMem.hwmMb);

    const evalAfter = await rpc('eval', { state_id: stateId });
    assertValidOutputs('post-delta eval', evalAfter.result.outputs, evalAfter.result.non_finite_outputs);
    for (const key of ['FullDPS', 'Life', 'EnergyShield', 'TotalEHP', 'PhysicalMaximumHitTaken']) {
      const before = evalBase.result.outputs[key];
      const after = evalAfter.result.outputs[key];
      if (Math.abs(before - after) > 1e-6) {
        throw new Error(
          `Worker state leaked across delta batch for ${key}: before=${before}, after=${after}`
        );
      }
    }

    await rpc('shutdown', {}, 5000);
    await stopChild(child);

    const sortedDeltas = [...deltaLatenciesMs].sort((a, b) => a - b);
    const deltaMedianMs = median(sortedDeltas);
    const deltaP95Ms = percentile(sortedDeltas, 95);
    const deltaMinMs = sortedDeltas[0];
    const deltaMaxMs = sortedDeltas[sortedDeltas.length - 1];

    const checks = [
      {
        metric: 'worker_boot_ms',
        actual: Number(bootMs.toFixed(1)),
        budget: bootBudgetMs,
        unit: 'ms',
        passed: bootMs <= bootBudgetMs,
      },
      {
        metric: 'warm_load_ms',
        actual: Number(loadCall.elapsedMs.toFixed(1)),
        budget: loadBudgetMs,
        unit: 'ms',
        passed: loadCall.elapsedMs <= loadBudgetMs,
      },
      {
        metric: 'delta_median_ms',
        actual: Number(deltaMedianMs.toFixed(1)),
        budget: deltaMedianBudgetMs,
        unit: 'ms',
        passed: deltaMedianMs <= deltaMedianBudgetMs,
      },
      {
        metric: 'delta_p95_ms',
        actual: Number(deltaP95Ms.toFixed(1)),
        budget: deltaP95BudgetMs,
        unit: 'ms',
        passed: deltaP95Ms <= deltaP95BudgetMs,
      },
      {
        metric: 'worker_peak_rss_mb',
        actual: Number(peakRssMb.toFixed(1)),
        budget: rssBudgetMb,
        unit: 'MB',
        passed: peakRssMb <= rssBudgetMb,
      },
      {
        metric: 'delta_rss_growth_mb',
        actual: Number(rssGrowthMb.toFixed(1)),
        budget: rssGrowthBudgetMb,
        unit: 'MB',
        passed: rssGrowthMb <= rssGrowthBudgetMb,
      },
    ];

    const allPassed = checks.every((c) => c.passed);
    const report = {
      ok: allPassed,
      hello,
      deltas_count: overrides.length,
      eval_ms: Number(evalBase.elapsedMs.toFixed(1)),
      delta_min_ms: Number(deltaMinMs.toFixed(1)),
      delta_max_ms: Number(deltaMaxMs.toFixed(1)),
      boot_rss_mb: Number(bootMem.rssMb.toFixed(1)),
      load_rss_mb: Number(loadMem.rssMb.toFixed(1)),
      post_delta_rss_mb: Number(postDeltaMem.rssMb.toFixed(1)),
      peak_hwm_mb: Number(postDeltaMem.hwmMb.toFixed(1)),
      applied_state_mismatches: 0,
      post_delta_eval_parity: true,
      checks,
    };

    if (jsonMode) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      console.log(
        `worker-bench: ${allPassed ? 'PASS' : 'FAIL'} (pob2=${hello.pob2_version} tree=${hello.tree_version} deltas=${overrides.length} eval=${report.eval_ms}ms mismatches=0)`
      );
      console.log(
        `  ${'METRIC'.padEnd(22)} ${'ACTUAL'.padStart(10)} ${'BUDGET'.padStart(10)}  STATUS`
      );
      for (const c of checks) {
        const actualStr = `${c.actual.toFixed(1)} ${c.unit}`;
        const budgetStr = `<= ${c.budget} ${c.unit}`;
        console.log(
          `  ${c.metric.padEnd(22)} ${actualStr.padStart(10)} ${budgetStr.padStart(10)}  ${c.passed ? 'PASS' : 'FAIL'}`
        );
      }
      console.log(
        `  rss profile: boot=${report.boot_rss_mb}MB -> load=${report.load_rss_mb}MB -> post_delta=${report.post_delta_rss_mb}MB (hwm=${report.peak_hwm_mb}MB); delta min/max=${report.delta_min_ms}/${report.delta_max_ms}ms`
      );
    }

    if (!allPassed) {
      process.exit(1);
    }
  } finally {
    await stopChild(child);
  }
}

main().catch((err) => {
  console.error(
    `worker-bench: FAIL\n${err instanceof Error ? err.stack || err.message : String(err)}`
  );
  process.exit(1);
});
