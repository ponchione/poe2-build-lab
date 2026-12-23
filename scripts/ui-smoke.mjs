#!/usr/bin/env node
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const FIXTURE_TOML = path.join(REPO_ROOT, 'tests', 'fixtures', 'regress', 'shadow_infiltrator_endgame.toml');
const SMOKE_SLUG = 'smoke-shadow';
const MIN_CANVAS_DIM = 300;
const MIN_FOREGROUND_PIXELS = 5000;
const MIN_BRIGHT_PIXELS = 1000;
const MIN_DISTINCT_FG_COLORS = 20;
const MAX_DESKTOP_HEADER_HEIGHT = 76;
const OVERLAP_TOLERANCE_PX = 0.5;
const CLIP_TOLERANCE_PX = 1;
const DESKTOP_VIEWPORTS = [
  { width: 1440, height: 900 },
  { width: 1280, height: 800 },
  { width: 1080, height: 1920 },
];
const PLAYWRIGHT_LAYOUTS = [
  { re: /^chromium-(\d+)$/, priority: 1, rels: [path.join('chrome-linux64', 'chrome'), path.join('chrome-linux', 'chrome')] },
  {
    re: /^chromium_headless_shell-(\d+)$/,
    priority: 2,
    rels: [path.join('chrome-headless-shell-linux64', 'chrome-headless-shell'), path.join('chrome-linux', 'headless_shell')],
  },
];

function isExecutable(filePath) {
  try {
    if (!fs.statSync(filePath).isFile()) return false;
    fs.accessSync(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function findOnPath(names) {
  const dirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const name of names) {
    for (const dir of dirs) {
      const candidate = path.join(dir, name);
      if (isExecutable(candidate)) return candidate;
    }
  }
  return null;
}

function findPlaywrightChromium() {
  const cacheDir = process.env.PLAYWRIGHT_BROWSERS_PATH || path.join(os.homedir(), '.cache', 'ms-playwright');
  let entries;
  try {
    entries = fs.readdirSync(cacheDir, { withFileTypes: true });
  } catch {
    return null;
  }

  const candidates = [];
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    for (const spec of PLAYWRIGHT_LAYOUTS) {
      const match = spec.re.exec(entry.name);
      if (!match) continue;
      const rev = Number(match[1]);
      for (const rel of spec.rels) {
        const bin = path.join(cacheDir, entry.name, rel);
        if (isExecutable(bin)) candidates.push({ rev, priority: spec.priority, bin });
      }
      break;
    }
  }
  candidates.sort((a, b) => b.rev - a.rev || b.priority - a.priority);
  return candidates[0]?.bin ?? null;
}

function discoverChromium() {
  for (const envKey of ['POE2LAB_CHROME_BIN', 'CHROME_BIN']) {
    const val = process.env[envKey]?.trim();
    if (val) {
      const resolved = path.resolve(val);
      if (!isExecutable(resolved)) throw new Error(`${envKey} points to a non-executable path: ${resolved}`);
      return resolved;
    }
  }

  const found =
    findOnPath(['chromium', 'chromium-browser', 'google-chrome', 'google-chrome-stable']) ||
    findPlaywrightChromium();
  if (found) return found;

  throw new Error(
    'No Chromium/Chrome binary found for headless UI smoke. Checked POE2LAB_CHROME_BIN, CHROME_BIN, PATH (chromium, chromium-browser, google-chrome, google-chrome-stable), and ~/.cache/ms-playwright/. Install Chromium or set POE2LAB_CHROME_BIN=/path/to/chrome.'
  );
}

function resolvePoe2labBin() {
  const override = process.env.POE2LAB_BIN?.trim();
  if (override) {
    const resolved = path.resolve(override);
    if (!isExecutable(resolved)) throw new Error(`POE2LAB_BIN is not executable: ${resolved}`);
    return resolved;
  }

  const targetDir = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(REPO_ROOT, 'target');
  execFileSync('cargo', ['build', '--quiet', '--bin', 'poe2lab'], {
    cwd: REPO_ROOT,
    env: process.env,
    stdio: 'inherit',
  });

  const binPath = path.join(targetDir, 'debug', 'poe2lab');
  if (!isExecutable(binPath)) throw new Error(`Built poe2lab binary not found at ${binPath}`);
  return binPath;
}

function createTempWorkspace() {
  const required = ['vendor', '.runtime', 'data', 'web', 'profiles', 'overlays', 'lua', 'tests', 'vendor.lock'];
  for (const entry of required) {
    const src = path.join(REPO_ROOT, entry);
    if (!fs.existsSync(src)) throw new Error(`Workspace entry missing: ${src}`);
  }
  const dbPath = path.join(REPO_ROOT, 'data', 'poe2.db');
  if (!fs.existsSync(dbPath)) throw new Error(`Missing ${dbPath}; run 'make ingest' first.`);
  if (!fs.existsSync(FIXTURE_TOML)) throw new Error(`Missing regression fixture: ${FIXTURE_TOML}`);

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'poe2lab-ui-smoke-'));
  for (const entry of required) fs.symlinkSync(path.join(REPO_ROOT, entry), path.join(tmpDir, entry));
  fs.mkdirSync(path.join(tmpDir, 'builds'));
  return tmpDir;
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const waitTwoFrames = (cdp) =>
  cdp.evaluate('new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))', true);

function urlPathname(url) {
  if (typeof url !== 'string') return '';
  try {
    return new URL(url).pathname;
  } catch {
    return '';
  }
}

const isApiUrl = (url) => urlPathname(url).startsWith('/api/');
const isResizeObserverLoopError = (text) => /ResizeObserver loop/i.test(String(text || ''));
const isImplicitFavicon404 = (url, status) => status === 404 && urlPathname(url) === '/favicon.ico';
const isImplicitFaviconLogError = (entry) =>
  entry?.source === 'network' && urlPathname(entry.url) === '/favicon.ico' && String(entry.text || '').includes('404');

async function stopChildProcess(child, graceMs = 3000) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const exited = new Promise((resolve) => child.once('exit', () => resolve(true)));
  try {
    child.kill('SIGTERM');
  } catch {
    return;
  }
  const finished = await Promise.race([exited, sleep(graceMs).then(() => false)]);
  if (!finished && child.exitCode === null && child.signalCode === null) {
    try {
      child.kill('SIGKILL');
    } catch {}
    await Promise.race([exited, sleep(1000)]);
  }
}

function awaitProcessReady(child, label, timeoutMs, streamName, onText) {
  let stderrBuf = '';
  const appendStderr = (text) => {
    if (stderrBuf.length < 32768) stderrBuf += text;
  };
  if (streamName !== 'stderr') {
    child.stderr.on('data', (chunk) => appendStderr(chunk.toString('utf8')));
  }
  const ready = new Promise((resolve, reject) => {
    let settled = false;
    const finish = (err, val) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (err) reject(err);
      else resolve(val);
    };
    const timer = setTimeout(
      () => finish(new Error(`${label} timed out after ${timeoutMs}ms; stderr:\n${stderrBuf}`)),
      timeoutMs
    );
    child[streamName].on('data', (chunk) => {
      const text = chunk.toString('utf8');
      if (streamName === 'stderr') appendStderr(text);
      const hit = onText(text, stderrBuf);
      if (hit !== undefined) finish(null, hit);
    });
    child.once('error', (err) => finish(err));
    child.once('exit', (code, signal) =>
      finish(new Error(`${label} exited before ready (code=${code}, signal=${signal}); stderr:\n${stderrBuf}`))
    );
  });
  return { ready, getStderr: () => stderrBuf };
}

async function startUiServer(poe2labBin, tmpDir, timeoutMs = 30000) {
  const child = spawn(poe2labBin, ['--root', tmpDir, '--json', 'ui', '--port', '0'], {
    cwd: REPO_ROOT,
    env: process.env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdoutBuf = '';
  const { ready, getStderr } = awaitProcessReady(child, 'poe2lab ui', timeoutMs, 'stdout', (text) => {
    stdoutBuf += text;
    const lines = stdoutBuf.split('\n');
    stdoutBuf = lines.pop() ?? '';
    for (const raw of lines) {
      const line = raw.trim();
      if (!line) continue;
      try {
        const parsed = JSON.parse(line);
        if (parsed.status === 'listening' && typeof parsed.url === 'string') return parsed;
      } catch {}
    }
    return undefined;
  });
  return { child, listening: await ready, getStderr };
}

async function launchChromiumCdp(chromeBin, profileDir, timeoutMs = 15000) {
  const args = [
    ...(path.basename(chromeBin).includes('headless') ? [] : ['--headless=new']),
    '--remote-debugging-port=0', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage',
    '--no-proxy-server', '--disable-background-networking', '--disable-component-update',
    '--disable-sync', '--no-first-run', '--no-default-browser-check', '--metrics-recording-only',
    '--window-size=1440,900', `--user-data-dir=${profileDir}`, 'about:blank',
  ];
  const child = spawn(chromeBin, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  const { ready } = awaitProcessReady(child, 'Chromium DevTools startup', timeoutMs, 'stderr', (_t, full) => {
    const m = /DevTools listening on (ws:\/\/[^\s]+)/.exec(full);
    return m ? m[1] : undefined;
  });
  const debugOrigin = new URL(await ready).origin.replace(/^ws:/, 'http:');

  let pageTarget = null;
  for (const deadline = Date.now() + 5000; Date.now() < deadline; ) {
    const resp = await fetch(`${debugOrigin}/json/list`);
    if (resp.ok) {
      pageTarget = (await resp.json()).find((t) => t.type === 'page' && t.webSocketDebuggerUrl);
      if (pageTarget) break;
    }
    await sleep(100);
  }
  if (!pageTarget) {
    await stopChildProcess(child);
    throw new Error('Could not find an initial page target from Chromium DevTools');
  }

  const ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('CDP WebSocket open timed out')), 5000);
    ws.addEventListener('open', () => { clearTimeout(timer); resolve(); }, { once: true });
    ws.addEventListener(
      'error',
      (ev) => { clearTimeout(timer); reject(new Error(`CDP WebSocket error: ${ev.message || 'connection failed'}`)); },
      { once: true }
    );
  });

  let nextId = 1;
  const pending = new Map();
  const requestUrlsById = new Map();
  const collectors = {
    requests: [], responses: [], httpErrors: [], apiFailures: [], loadingFailed: [],
    consoleErrors: [], exceptions: [], logErrors: [], resizeObserverErrors: [],
  };
  const resetCollectors = () => {
    requestUrlsById.clear();
    for (const list of Object.values(collectors)) list.length = 0;
  };

  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(String(event.data));
    if (msg.id !== undefined && pending.has(msg.id)) {
      const entry = pending.get(msg.id);
      pending.delete(msg.id);
      clearTimeout(entry.timer);
      if (msg.error) entry.reject(new Error(`CDP ${entry.method} error: ${JSON.stringify(msg.error)}`));
      else entry.resolve(msg.result);
      return;
    }
    const p = msg.params || {};
    if (msg.method === 'Network.requestWillBeSent') {
      const url = p.request?.url || '';
      if (p.requestId) requestUrlsById.set(p.requestId, url);
      collectors.requests.push(url);
    } else if (msg.method === 'Network.responseReceived') {
      const url = p.response?.url || '';
      const status = Number(p.response?.status || 0);
      collectors.responses.push({ url, status });
      if (isApiUrl(url) && (status === 0 || status >= 400)) {
        collectors.apiFailures.push({ url, status, canceled: false, errorText: `HTTP ${status}` });
      }
      if (status >= 400 && !isImplicitFavicon404(url, status)) collectors.httpErrors.push({ url, status });
    } else if (msg.method === 'Network.loadingFailed') {
      const url = requestUrlsById.get(p.requestId) || '';
      const errorText = p.errorText || 'loading failed';
      const canceled = Boolean(p.canceled);
      if (isApiUrl(url)) collectors.apiFailures.push({ url, status: 0, canceled, errorText });
      if (!canceled && !isImplicitFavicon404(url, 404)) collectors.loadingFailed.push({ url, errorText });
    } else if (msg.method === 'Runtime.consoleAPICalled') {
      const text = (p.args || []).map((a) => a.value ?? a.description ?? '').join(' ').trim();
      if (p.type === 'error') collectors.consoleErrors.push(text || 'console.error');
      if (isResizeObserverLoopError(text)) collectors.resizeObserverErrors.push(text);
    } else if (msg.method === 'Runtime.exceptionThrown') {
      const text = p.exceptionDetails?.exception?.description || p.exceptionDetails?.text || 'uncaught exception';
      collectors.exceptions.push(text);
      if (isResizeObserverLoopError(text)) collectors.resizeObserverErrors.push(text);
    } else if (msg.method === 'Log.entryAdded') {
      const entry = p.entry || {};
      const text = entry.text || '';
      if (isResizeObserverLoopError(text)) collectors.resizeObserverErrors.push(text);
      if (entry.level === 'error' && !isImplicitFaviconLogError(entry)) {
        collectors.logErrors.push({ source: entry.source || 'unknown', text, url: entry.url || '' });
      }
    }
  });

  const send = (method, params = {}, cmdTimeoutMs = 15000) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${cmdTimeoutMs}ms`));
      }, cmdTimeoutMs);
      pending.set(id, { method, resolve, reject, timer });
      ws.send(JSON.stringify({ id, method, params }));
    });

  const evaluate = async (expression, awaitPromise = false) => {
    const res = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise });
    if (res.exceptionDetails) {
      throw new Error(`Runtime.evaluate threw: ${res.exceptionDetails.exception?.description || res.exceptionDetails.text}`);
    }
    return res.result?.value;
  };

  for (const domain of ['Page', 'Runtime', 'Network', 'Log']) await send(`${domain}.enable`);
  await send('Page.addScriptToEvaluateOnNewDocument', {
    source: `(() => {
      const errors = (window.__POE2LAB_SMOKE_PAGE_ERRORS__ = []);
      window.addEventListener('error', (ev) => { const m = ev?.error?.stack || ev?.message || ''; if (m) errors.push(String(m)); });
      window.addEventListener('unhandledrejection', (ev) => {
        const r = ev?.reason;
        errors.push(r?.stack || r?.message || String(r || 'unhandledrejection'));
      });
    })();`,
  });

  const close = async () => {
    try { ws.close(); } catch {}
    await stopChildProcess(child);
  };
  return { send, evaluate, collectors, resetCollectors, close };
}

async function waitForHydration(cdp, mode, timeoutMs = 25000) {
  const started = performance.now();
  const deadline = started + timeoutMs;
  let lastSnapshot = null;

  while (performance.now() < deadline) {
    lastSnapshot = await cdp.evaluate(`(() => {
      const rev = (document.querySelector('[data-health-rev]')?.textContent || '').trim();
      const modeBadge = (document.querySelector('[data-mode-badge]')?.textContent || '').trim();
      const charSelect = document.querySelector('[data-char-select]');
      const emptyOverlay = document.getElementById('empty-state-mount');
      const statsText = (document.getElementById('panel-stats')?.textContent || '').trim();
      const canvas = document.querySelector('canvas.tree-canvas');
      const rect = canvas ? canvas.getBoundingClientRect() : null;
      const badToasts = Array.from(document.querySelectorAll('#toast-mount .toast-bad'))
        .map((el) => (el.textContent || '').trim()).filter(Boolean);
      return {
        href: window.location.href, rev, modeBadge,
        selectedChar: charSelect ? charSelect.value : '',
        emptyHidden: Boolean(emptyOverlay?.classList.contains('hidden')),
        statsLen: statsText.length,
        hasPass1: statsText.includes('Pass 1'), hasPass4: statsText.includes('Pass 4'), hasPass6: statsText.includes('Pass 6'),
        hasEmptyPrompt: statsText.includes('Select or create a character'),
        hasBootstrap: Boolean(window.__POE2LAB_BOOTSTRAP__),
        canvasWidth: canvas ? canvas.width : 0, canvasHeight: canvas ? canvas.height : 0,
        rectWidth: rect ? Math.round(rect.width) : 0, rectHeight: rect ? Math.round(rect.height) : 0,
        badToasts,
      };
    })()`);

    const modeReady =
      mode === 'live'
        ? lastSnapshot.rev.includes('PoB2') && !lastSnapshot.rev.includes('Connecting')
        : lastSnapshot.hasBootstrap && lastSnapshot.modeBadge.toUpperCase().includes('OFFLINE');

    if (
      modeReady &&
      lastSnapshot.selectedChar === SMOKE_SLUG &&
      lastSnapshot.emptyHidden &&
      lastSnapshot.hasPass1 && lastSnapshot.hasPass4 && lastSnapshot.hasPass6 &&
      !lastSnapshot.hasEmptyPrompt &&
      lastSnapshot.canvasWidth >= MIN_CANVAS_DIM && lastSnapshot.canvasHeight >= MIN_CANVAS_DIM
    ) {
      await waitTwoFrames(cdp);
      return { hydrationMs: Math.round(performance.now() - started), snapshot: lastSnapshot };
    }
    await sleep(150);
  }
  throw new Error(`${mode} UI failed to hydrate within ${timeoutMs}ms; last DOM snapshot: ${JSON.stringify(lastSnapshot)}`);
}

const readCanvasPixelStats = (cdp) =>
  cdp.evaluate(`(() => {
    const canvas = document.querySelector('canvas.tree-canvas');
    if (!canvas) return { exists: false };
    const rect = canvas.getBoundingClientRect();
    const img = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
    let foregroundPixels = 0, brightPixels = 0;
    const distinctFg = new Set();
    for (let i = 0; i < img.length; i += 4) {
      const r = img[i], g = img[i + 1], b = img[i + 2];
      if (img[i + 3] === 0) continue;
      if (r > 36 || g > 42 || b > 54) {
        foregroundPixels += 1;
        distinctFg.add(((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3));
        if (r > 140 || g > 140 || b > 140) brightPixels += 1;
      }
    }
    return {
      exists: true, width: canvas.width, height: canvas.height,
      rectWidth: Math.round(rect.width), rectHeight: Math.round(rect.height),
      totalPixels: canvas.width * canvas.height, foregroundPixels, brightPixels, distinctFgColors: distinctFg.size,
    };
  })()`);

async function setViewport(cdp, width, height) {
  await cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
  await waitTwoFrames(cdp);
  await sleep(50);
}

async function measureLayoutAtViewport(cdp, width, height) {
  await setViewport(cdp, width, height);
  return cdp.evaluate(`(() => {
    const overlapTolerance = ${OVERLAP_TOLERANCE_PX}, clipTolerance = ${CLIP_TOLERANCE_PX};
    const r1 = (n) => Math.round(n * 10) / 10;
    const roundRect = (r) => ({ left: r1(r.left), top: r1(r.top), right: r1(r.right), bottom: r1(r.bottom), width: r1(r.width), height: r1(r.height) });
    const visRect = (el) => {
      if (!el) return null;
      const s = window.getComputedStyle(el);
      if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return null;
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 ? r : null;
    };
    const box = (el, r) => ({ found: Boolean(el), visible: Boolean(r), rect: r ? roundRect(r) : null });
    const overlapMetrics = (a, b) => {
      const x = Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const y = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      return { overlaps: x > overlapTolerance && y > overlapTolerance, overlapX: r1(Math.max(0, x)), overlapY: r1(Math.max(0, y)) };
    };
    const clipsOutside = (inner, outer) =>
      inner.left < outer.left - clipTolerance || inner.right > outer.right + clipTolerance ||
      inner.top < outer.top - clipTolerance || inner.bottom > outer.bottom + clipTolerance;

    const header = document.querySelector('header.workbench-header, header');
    const pane = document.querySelector('.tree-pane, .tree-stage, canvas.tree-canvas');
    const stepsPill = document.querySelector('[data-tree-steps-toggle]');
    const stepsDrawer = document.querySelector('[data-tree-steps-drawer]');
    const searchInput = document.querySelector('[data-tree-search]');
    const searchContainer = document.querySelector('.tree-search') || searchInput?.closest('.tree-search, .search-input-wrap') || searchInput;
    const legend = document.querySelector('.tree-legend, [data-tree-legend]');
    const milestoneBar = document.querySelector('.milestone-bar, .milestone-scrubber, [data-milestone-scrubber]');

    const [headerRect, paneRect, stepsPillRect, searchRect, legendRect, milestoneRect] =
      [header, pane, stepsPill, searchContainer, legend, milestoneBar].map(visRect);
    stepsPill?.click();
    stepsDrawer?.getAnimations().forEach((animation) => animation.finish());
    const stepsDrawerRect = visRect(stepsDrawer);
    const openSearchRect = visRect(searchContainer);
    const stepRowCount = stepsDrawer?.querySelectorAll('[data-tp-check]').length ?? 0;
    stepsDrawer?.querySelector('[data-tree-steps-close]')?.click();
    const stepsDrawerCloses = Boolean(stepsDrawer?.hidden);

    return {
      viewport: { width: window.innerWidth, height: window.innerHeight },
      header: box(header, headerRect),
      pane: box(pane, paneRect),
      stepsPill: { ...box(stepsPill, stepsPillRect), clippedPane: Boolean(stepsPillRect && paneRect && clipsOutside(stepsPillRect, paneRect)) },
      stepsDrawer: {
        ...box(stepsDrawer, stepsDrawerRect),
        clippedPane: Boolean(stepsDrawerRect && paneRect && clipsOutside(stepsDrawerRect, paneRect)),
        rowCount: stepRowCount,
        closes: stepsDrawerCloses,
      },
      search: box(searchContainer, searchRect),
      stepsPillSearchOverlap: stepsPillRect && searchRect ? overlapMetrics(stepsPillRect, searchRect) : null,
      stepsDrawerSearchOverlap: stepsDrawerRect && openSearchRect ? overlapMetrics(stepsDrawerRect, openSearchRect) : null,
      legend: box(legend, legendRect),
      milestoneBar: box(milestoneBar, milestoneRect),
      legendMilestoneOverlap: legendRect && milestoneRect ? overlapMetrics(legendRect, milestoneRect) : null,
    };
  })()`);
}

async function inspectCanvasAndPanels(cdp, paintTimeoutMs = 5000) {
  const deadline = performance.now() + paintTimeoutMs;
  let canvasStats = await readCanvasPixelStats(cdp);
  while (
    performance.now() < deadline &&
    (!canvasStats.exists ||
      canvasStats.foregroundPixels < MIN_FOREGROUND_PIXELS ||
      canvasStats.brightPixels < MIN_BRIGHT_PIXELS ||
      canvasStats.distinctFgColors < MIN_DISTINCT_FG_COLORS)
  ) {
    await sleep(100);
    await waitTwoFrames(cdp);
    canvasStats = await readCanvasPixelStats(cdp);
  }

  const skillsCheck = await cdp.evaluate(`(async () => {
    const tabBtn = document.querySelector('[data-workbench-tab="skills"]');
    if (!tabBtn) return { ok: false, reason: 'missing skills tab button' };
    tabBtn.click();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    const panel = document.getElementById('panel-skills');
    const text = (panel?.textContent || '').trim();
    const visible = Boolean(panel && !panel.hidden && !panel.hasAttribute('hidden') && getComputedStyle(panel).display !== 'none');
    document.querySelector('[data-workbench-tab="stats"]')?.click();
    return { ok: visible && text.length > 100 && text.includes('Fireball'), visible, textLen: text.length, hasFireball: text.includes('Fireball') };
  })()`, true);

  const layouts = [];
  for (const vp of DESKTOP_VIEWPORTS) layouts.push(await measureLayoutAtViewport(cdp, vp.width, vp.height));
  await setViewport(cdp, DESKTOP_VIEWPORTS[0].width, DESKTOP_VIEWPORTS[0].height);
  const pageErrors = await cdp.evaluate(
    'Array.isArray(window.__POE2LAB_SMOKE_PAGE_ERRORS__) ? window.__POE2LAB_SMOKE_PAGE_ERRORS__.slice() : []'
  );
  return { canvasStats, skillsCheck, layouts, pageErrors };
}

async function checkEquipAnnouncedOnce(cdp) {
  const result = await cdp.evaluate(`(async () => {
    const until = async (fn) => {
      for (let i = 0; i < 200; i += 1) {
        const found = fn();
        if (found) return found;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
      return null;
    };
    const messages = [];
    new MutationObserver((records) => records.forEach((r) => r.addedNodes.forEach((n) => messages.push(n.textContent))))
      .observe(document.getElementById('toast-mount'), { childList: true });
    document.querySelector('[data-workbench-tab="gear"]').click();
    (await until(() => document.querySelector('#panel-gear [data-target-slot="Ring 1"]')))?.click();
    (await until(() => document.querySelector('#panel-gear [data-gear-detail] [data-live-slot="Ring 1"]')))?.click();
    const dialog = await until(() => document.querySelector('#live-slot-dialog[open]'));
    if (!dialog) return { ok: false, reason: 'Ring 1 dialog did not open' };
    dialog.querySelector('textarea').value = 'Item Class: Rings\\nRarity: Normal\\nIron Ring\\n--------\\nItem Level: 10\\n';
    dialog.querySelector('[data-live-slot-submit]').click();
    const equipped = await until(() => document.querySelector('#panel-gear .gear-worn-name')?.textContent.includes('Iron Ring'));
    await new Promise((resolve) => setTimeout(resolve, 1500));
    document.querySelector('[data-workbench-tab="stats"]').click();
    return { ok: Boolean(equipped) && messages.length === 1, equipped: Boolean(equipped), messages };
  })()`, true);
  if (!result.ok) throw new Error(`equipping a ring must update the panel and show one message: ${JSON.stringify(result)}`);
}

function assertPageHealthy(label, hydration, inspection, collectors) {
  const failures = [];
  const { snapshot } = hydration;
  const { canvasStats, skillsCheck, layouts = [], pageErrors = [] } = inspection;

  const resizeObserverErrors = [...collectors.resizeObserverErrors, ...pageErrors.filter(isResizeObserverLoopError)];
  const otherPageErrors = pageErrors.filter((msg) => !isResizeObserverLoopError(msg));

  for (const [items, fmt] of [
    [snapshot.badToasts, (a) => `UI error toasts: ${a.join('; ')}`],
    [resizeObserverErrors, (a) => `ResizeObserver loop error(s) (${a.length}): ${[...new Set(a)].join('; ')}`],
    [collectors.consoleErrors, (a) => `console errors (${a.length}): ${a.join('; ')}`],
    [collectors.exceptions, (a) => `uncaught exceptions (${a.length}): ${a.join('; ')}`],
    [otherPageErrors, (a) => `uncaught page errors (${a.length}): ${a.join('; ')}`],
    [collectors.apiFailures, (a) => `failed or aborted /api/* requests (${a.length}): ${JSON.stringify(a)}`],
    [collectors.httpErrors, (a) => `HTTP >=400 responses: ${JSON.stringify(a)}`],
    [collectors.loadingFailed, (a) => `network load failures: ${JSON.stringify(a)}`],
    [collectors.logErrors, (a) => `browser log errors: ${JSON.stringify(a)}`],
  ]) {
    if (items.length > 0) failures.push(fmt(items));
  }

  for (const layout of layouts) {
    const tag = `layout@${layout.viewport.width}x${layout.viewport.height}`;
    for (const [key, desc] of [
      ['header', 'workbench header'],
      ['pane', 'canvas pane'],
      ['stepsPill', 'Tree Steps pill'],
      ['stepsDrawer', 'open Tree Steps drawer'],
      ['search', 'node search container (.tree-search / [data-tree-search])'],
      ['milestoneBar', 'milestone bar (.milestone-bar / .milestone-scrubber)'],
    ]) {
      if (!layout[key].found || !layout[key].visible) failures.push(`${tag}: ${desc} missing or hidden`);
    }
    if (layout.header.visible && layout.header.rect.height > MAX_DESKTOP_HEADER_HEIGHT) {
      failures.push(`${tag}: header height ${layout.header.rect.height}px exceeds single-row limit ${MAX_DESKTOP_HEADER_HEIGHT}px`);
    }
    for (const key of ['stepsPill', 'stepsDrawer']) {
      if (layout[key].clippedPane) {
        failures.push(`${tag}: ${key} clips outside canvas pane (${key}=${JSON.stringify(layout[key].rect)}, pane=${JSON.stringify(layout.pane.rect)})`);
      }
    }
    if (layout.stepsDrawer.rowCount === 0) failures.push(`${tag}: Tree Steps drawer lists no steps`);
    if (!layout.stepsDrawer.closes) failures.push(`${tag}: Tree Steps drawer did not close`);
    if (!layout.legend.found) failures.push(`${tag}: .tree-legend missing`);
    for (const [ovKey, aName, bName, aKey, bKey] of [
      ['stepsPillSearchOverlap', 'Tree Steps pill', 'node search', 'stepsPill', 'search'],
      ['stepsDrawerSearchOverlap', 'Tree Steps drawer', 'node search', 'stepsDrawer', 'search'],
      ['legendMilestoneOverlap', '.tree-legend', 'milestone bar', 'legend', 'milestoneBar'],
    ]) {
      if (layout[ovKey]?.overlaps) {
        failures.push(
          `${tag}: ${aName} overlaps ${bName} by ${layout[ovKey].overlapX}x${layout[ovKey].overlapY}px (${aKey}=${JSON.stringify(layout[aKey].rect)}, ${bKey}=${JSON.stringify(layout[bKey].rect)})`
        );
      }
    }
  }

  if (!canvasStats.exists) {
    failures.push('passive tree <canvas> not found');
  } else {
    if (canvasStats.rectWidth < MIN_CANVAS_DIM || canvasStats.rectHeight < MIN_CANVAS_DIM) {
      failures.push(`canvas bounding rect too small: ${canvasStats.rectWidth}x${canvasStats.rectHeight}`);
    }
    if (canvasStats.width < MIN_CANVAS_DIM || canvasStats.height < MIN_CANVAS_DIM) {
      failures.push(`canvas backing size too small: ${canvasStats.width}x${canvasStats.height}`);
    }
    for (const [field, min, msg] of [
      ['foregroundPixels', MIN_FOREGROUND_PIXELS, 'canvas appears blank or unloaded'],
      ['brightPixels', MIN_BRIGHT_PIXELS, 'canvas missing allocated tree highlights'],
      ['distinctFgColors', MIN_DISTINCT_FG_COLORS, 'canvas lacks color diversity'],
    ]) {
      if (canvasStats[field] < min) failures.push(`${msg}: ${field}=${canvasStats[field]} (< ${min})`);
    }
  }
  if (!skillsCheck.ok) failures.push(`skills panel check failed: ${JSON.stringify(skillsCheck)}`);
  if (failures.length > 0) throw new Error(`${label} smoke failed:\n  - ${failures.join('\n  - ')}`);
}

async function main() {
  const jsonMode = process.argv.includes('--json');
  const totalStart = performance.now();
  const chromeBin = discoverChromium();
  const poe2labBin = resolvePoe2labBin();
  const tmpDir = createTempWorkspace();
  let uiServer = null;
  let cdp = null;

  try {
    const createRaw = execFileSync(
      poe2labBin,
      ['--root', tmpDir, '--json', 'char', 'new', SMOKE_SLUG, '--from', FIXTURE_TOML, '--activate'],
      { cwd: REPO_ROOT, env: process.env, encoding: 'utf8' }
    );
    if (JSON.parse(createRaw)?.character?.slug !== SMOKE_SLUG) {
      throw new Error(`Unexpected char new output: ${createRaw}`);
    }

    const serverBootStart = performance.now();
    uiServer = await startUiServer(poe2labBin, tmpDir);
    const serverBootMs = Math.round(performance.now() - serverBootStart);

    const chromeProfileDir = path.join(tmpDir, 'chrome-profile');
    fs.mkdirSync(chromeProfileDir, { recursive: true });
    cdp = await launchChromiumCdp(chromeBin, chromeProfileDir);

    const summarizeRun = (hydration, inspection, collectors, extra) => ({
      ...extra,
      hydration_ms: hydration.hydrationMs,
      canvas: inspection.canvasStats,
      layouts: inspection.layouts.map((l) => ({
        viewport: l.viewport,
        header_height: l.header.rect?.height ?? null,
        tree_step_rows: l.stepsDrawer.rowCount,
      })),
      requests: collectors.requests.length,
      console_errors: collectors.consoleErrors.length,
      exceptions: collectors.exceptions.length,
      page_errors: inspection.pageErrors.length,
      resize_observer_errors:
        collectors.resizeObserverErrors.length + inspection.pageErrors.filter(isResizeObserverLoopError).length,
      api_failures: collectors.apiFailures.length,
      http_errors: collectors.httpErrors.length,
    });

    cdp.resetCollectors();
    await setViewport(cdp, DESKTOP_VIEWPORTS[0].width, DESKTOP_VIEWPORTS[0].height);
    await cdp.send('Page.navigate', { url: uiServer.listening.url });
    const liveHydration = await waitForHydration(cdp, 'live');
    const liveInspection = await inspectCanvasAndPanels(cdp);

    const sawGeometry = cdp.collectors.responses.some((r) => r.url.includes('/api/tree/geometry') && r.status === 200);
    const sawOverview = cdp.collectors.responses.some((r) => r.url.includes(`/api/characters/${SMOKE_SLUG}/overview`) && r.status === 200);
    if (!sawGeometry || !sawOverview) {
      throw new Error(`Live UI did not receive expected 200 API responses (geometry=${sawGeometry}, overview=${sawOverview})`);
    }
    await checkEquipAnnouncedOnce(cdp);
    assertPageHealthy('live', liveHydration, liveInspection, cdp.collectors);
    const liveSummary = summarizeRun(liveHydration, liveInspection, cdp.collectors, {
      url: uiServer.listening.url,
      server_boot_ms: serverBootMs,
    });

    const offlineHtmlPath = path.join(tmpDir, 'offline.html');
    const exportStart = performance.now();
    const exportRaw = execFileSync(
      poe2labBin,
      ['--root', tmpDir, '--json', 'ui', '--export-html', offlineHtmlPath],
      { cwd: REPO_ROOT, env: process.env, encoding: 'utf8' }
    );
    const exportMs = Math.round(performance.now() - exportStart);
    const exportReport = JSON.parse(exportRaw);
    if (!fs.existsSync(offlineHtmlPath)) throw new Error(`Offline HTML export did not create ${offlineHtmlPath}`);
    const fileBytes = fs.statSync(offlineHtmlPath).size;
    if (fileBytes === 0 || exportReport.bytes <= 0 || exportReport.characters_embedded < 1) {
      throw new Error(`Invalid offline export report: ${exportRaw}`);
    }

    await cdp.send('Page.navigate', { url: 'about:blank' });
    await sleep(100);
    cdp.resetCollectors();

    await cdp.send('Page.navigate', { url: pathToFileURL(offlineHtmlPath).href });
    const offlineHydration = await waitForHydration(cdp, 'offline');
    const offlineInspection = await inspectCanvasAndPanels(cdp);

    const externalRequests = cdp.collectors.requests.filter(
      (u) => !u.startsWith('file://') && !u.startsWith('data:') && !u.startsWith('blob:')
    );
    if (externalRequests.length > 0) {
      throw new Error(`Offline bundle violated ADR-0006 by attempting external request(s): ${JSON.stringify(externalRequests)}`);
    }
    assertPageHealthy('offline', offlineHydration, offlineInspection, cdp.collectors);
    const offlineSummary = summarizeRun(offlineHydration, offlineInspection, cdp.collectors, {
      export_ms: exportMs,
      bytes: fileBytes,
      characters_embedded: exportReport.characters_embedded,
      external_requests: externalRequests.length,
    });

    const report = {
      ok: true,
      total_ms: Math.round(performance.now() - totalStart),
      chromium: chromeBin,
      poe2lab: poe2labBin,
      live: liveSummary,
      offline: offlineSummary,
    };

    if (jsonMode) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      const lc = liveSummary.canvas;
      const oc = offlineSummary.canvas;
      const fgPct = (c) => ((c.foregroundPixels / c.totalPixels) * 100).toFixed(1);
      console.log(`ui-smoke: PASS (${report.total_ms}ms)`);
      console.log(`  chromium: ${chromeBin}`);
      console.log(
        `  live:     boot=${liveSummary.server_boot_ms}ms hydrate=${liveSummary.hydration_ms}ms canvas=${lc.width}x${lc.height} fg=${lc.foregroundPixels}px (${fgPct(lc)}%) bright=${lc.brightPixels}px colors=${lc.distinctFgColors} errs=0`
      );
      console.log(
        `  offline:  export=${offlineSummary.export_ms}ms bytes=${offlineSummary.bytes} hydrate=${offlineSummary.hydration_ms}ms canvas=${oc.width}x${oc.height} fg=${oc.foregroundPixels}px (${fgPct(oc)}%) bright=${oc.brightPixels}px colors=${oc.distinctFgColors} ext_reqs=0 errs=0`
      );
    }
  } finally {
    if (cdp) await cdp.close();
    if (uiServer) await stopChildProcess(uiServer.child);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(`ui-smoke: FAIL\n${err instanceof Error ? err.stack || err.message : String(err)}`);
  process.exit(1);
});
