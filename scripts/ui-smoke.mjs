#!/usr/bin/env node
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const FIXTURE_TOML = path.join(
  REPO_ROOT,
  'tests',
  'fixtures',
  'regress',
  'shadow_infiltrator_endgame.toml'
);
const SMOKE_SLUG = 'smoke-shadow';
const MIN_CANVAS_DIM = 300;
const MIN_FOREGROUND_PIXELS = 5000;
const MIN_BRIGHT_PIXELS = 1000;
const MIN_DISTINCT_FG_COLORS = 20;

function isExecutable(filePath) {
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) return false;
    fs.accessSync(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function findOnPath(names) {
  const rawPath = process.env.PATH || '';
  const dirs = rawPath.split(path.delimiter).filter(Boolean);
  for (const name of names) {
    for (const dir of dirs) {
      const candidate = path.join(dir, name);
      if (isExecutable(candidate)) {
        return candidate;
      }
    }
  }
  return null;
}

function findPlaywrightChromium() {
  const cacheDir =
    process.env.PLAYWRIGHT_BROWSERS_PATH ||
    path.join(os.homedir(), '.cache', 'ms-playwright');
  if (!fs.existsSync(cacheDir)) return null;

  let entries;
  try {
    entries = fs.readdirSync(cacheDir, { withFileTypes: true });
  } catch {
    return null;
  }

  const candidates = [];
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const fullMatch = /^chromium-(\d+)$/.exec(entry.name);
    if (fullMatch) {
      const rev = Number(fullMatch[1]);
      for (const rel of [
        path.join('chrome-linux64', 'chrome'),
        path.join('chrome-linux', 'chrome'),
      ]) {
        const bin = path.join(cacheDir, entry.name, rel);
        if (isExecutable(bin)) {
          candidates.push({ rev, priority: 2, bin });
        }
      }
      continue;
    }
    const shellMatch = /^chromium_headless_shell-(\d+)$/.exec(entry.name);
    if (shellMatch) {
      const rev = Number(shellMatch[1]);
      for (const rel of [
        path.join('chrome-headless-shell-linux64', 'chrome-headless-shell'),
        path.join('chrome-linux', 'headless_shell'),
      ]) {
        const bin = path.join(cacheDir, entry.name, rel);
        if (isExecutable(bin)) {
          candidates.push({ rev, priority: 1, bin });
        }
      }
    }
  }

  candidates.sort((a, b) => b.rev - a.rev || b.priority - a.priority);
  return candidates.length > 0 ? candidates[0].bin : null;
}

function discoverChromium() {
  for (const envKey of ['POE2LAB_CHROME_BIN', 'CHROME_BIN']) {
    const val = process.env[envKey];
    if (val && val.trim()) {
      const resolved = path.resolve(val.trim());
      if (!isExecutable(resolved)) {
        throw new Error(`${envKey} points to a non-executable path: ${resolved}`);
      }
      return resolved;
    }
  }

  const systemChrome = findOnPath([
    'chromium',
    'chromium-browser',
    'google-chrome',
    'google-chrome-stable',
  ]);
  if (systemChrome) return systemChrome;

  const pwChrome = findPlaywrightChromium();
  if (pwChrome) return pwChrome;

  throw new Error(
    [
      'No Chromium/Chrome binary found for headless UI smoke.',
      'Checked POE2LAB_CHROME_BIN, CHROME_BIN, PATH (chromium, chromium-browser, google-chrome, google-chrome-stable), and ~/.cache/ms-playwright/.',
      'Install Chromium or set POE2LAB_CHROME_BIN=/path/to/chrome.',
    ].join(' ')
  );
}

function resolvePoe2labBin() {
  const override = process.env.POE2LAB_BIN;
  if (override && override.trim()) {
    const resolved = path.resolve(override.trim());
    if (!isExecutable(resolved)) {
      throw new Error(`POE2LAB_BIN is not executable: ${resolved}`);
    }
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
  if (!isExecutable(binPath)) {
    throw new Error(`Built poe2lab binary not found at ${binPath}`);
  }
  return binPath;
}

function createTempWorkspace() {
  const required = [
    'vendor',
    '.runtime',
    'data',
    'web',
    'profiles',
    'overlays',
    'lua',
    'tests',
    'vendor.lock',
  ];
  for (const entry of required) {
    const src = path.join(REPO_ROOT, entry);
    if (!fs.existsSync(src)) {
      throw new Error(`Workspace entry missing: ${src}`);
    }
  }
  const dbPath = path.join(REPO_ROOT, 'data', 'poe2.db');
  if (!fs.existsSync(dbPath)) {
    throw new Error(`Missing ${dbPath}; run 'make ingest' first.`);
  }
  if (!fs.existsSync(FIXTURE_TOML)) {
    throw new Error(`Missing regression fixture: ${FIXTURE_TOML}`);
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'poe2lab-ui-smoke-'));
  for (const entry of required) {
    fs.symlinkSync(path.join(REPO_ROOT, entry), path.join(tmpDir, entry));
  }
  fs.mkdirSync(path.join(tmpDir, 'builds'));
  return tmpDir;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function stopChildProcess(child, graceMs = 3000) {
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  const exited = new Promise((resolve) => {
    child.once('exit', () => resolve(true));
  });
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

async function startUiServer(poe2labBin, tmpDir, timeoutMs = 30000) {
  const child = spawn(
    poe2labBin,
    ['--root', tmpDir, '--json', 'ui', '--port', '0'],
    {
      cwd: REPO_ROOT,
      env: process.env,
      stdio: ['ignore', 'pipe', 'pipe'],
    }
  );

  let stderrBuf = '';
  child.stderr.on('data', (chunk) => {
    if (stderrBuf.length < 32768) {
      stderrBuf += chunk.toString('utf8');
    }
  });

  const listening = await new Promise((resolve, reject) => {
    let stdoutBuf = '';
    const timer = setTimeout(() => {
      reject(new Error(`poe2lab ui timed out after ${timeoutMs}ms; stderr:\n${stderrBuf}`));
    }, timeoutMs);

    const finish = (err, val) => {
      clearTimeout(timer);
      if (err) reject(err);
      else resolve(val);
    };

    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk.toString('utf8');
      const lines = stdoutBuf.split('\n');
      stdoutBuf = lines.pop() ?? '';
      for (const raw of lines) {
        const line = raw.trim();
        if (!line) continue;
        try {
          const parsed = JSON.parse(line);
          if (parsed.status === 'listening' && typeof parsed.url === 'string') {
            finish(null, parsed);
            return;
          }
        } catch {}
      }
    });

    child.once('error', (err) => finish(err));
    child.once('exit', (code, signal) => {
      finish(
        new Error(
          `poe2lab ui exited before listening (code=${code}, signal=${signal}); stderr:\n${stderrBuf}`
        )
      );
    });
  });

  return { child, listening, getStderr: () => stderrBuf };
}

function isImplicitFavicon404(url, status) {
  if (status !== 404 || typeof url !== 'string') return false;
  try {
    return new URL(url).pathname === '/favicon.ico';
  } catch {
    return false;
  }
}

function isImplicitFaviconLogError(entry) {
  if (!entry || entry.source !== 'network') return false;
  if (typeof entry.url !== 'string') return false;
  try {
    const pathname = new URL(entry.url).pathname;
    return pathname === '/favicon.ico' && String(entry.text || '').includes('404');
  } catch {
    return false;
  }
}

async function launchChromiumCdp(chromeBin, profileDir, timeoutMs = 15000) {
  const args = [];
  if (!path.basename(chromeBin).includes('headless')) {
    args.push('--headless=new');
  }
  args.push(
    '--remote-debugging-port=0',
    '--no-sandbox',
    '--disable-gpu',
    '--disable-dev-shm-usage',
    '--disable-background-networking',
    '--disable-component-update',
    '--disable-sync',
    '--no-first-run',
    '--no-default-browser-check',
    '--metrics-recording-only',
    '--window-size=1440,900',
    `--user-data-dir=${profileDir}`,
    'about:blank'
  );

  const child = spawn(chromeBin, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let stderrBuf = '';
  const debugWsUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`Chromium DevTools startup timed out after ${timeoutMs}ms; stderr:\n${stderrBuf}`));
    }, timeoutMs);

    const finish = (err, val) => {
      clearTimeout(timer);
      if (err) reject(err);
      else resolve(val);
    };

    child.stderr.on('data', (chunk) => {
      const text = chunk.toString('utf8');
      if (stderrBuf.length < 32768) {
        stderrBuf += text;
      }
      const match = /DevTools listening on (ws:\/\/[^\s]+)/.exec(stderrBuf);
      if (match) {
        finish(null, match[1]);
      }
    });

    child.once('error', (err) => finish(err));
    child.once('exit', (code, signal) => {
      finish(
        new Error(
          `Chromium exited before DevTools ready (code=${code}, signal=${signal}); stderr:\n${stderrBuf}`
        )
      );
    });
  });

  const debugOrigin = new URL(debugWsUrl).origin.replace(/^ws:/, 'http:');
  let pageTarget = null;
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const resp = await fetch(`${debugOrigin}/json/list`);
    if (resp.ok) {
      const targets = await resp.json();
      pageTarget = targets.find((t) => t.type === 'page' && t.webSocketDebuggerUrl);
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
    ws.addEventListener('open', () => {
      clearTimeout(timer);
      resolve();
    }, { once: true });
    ws.addEventListener('error', (ev) => {
      clearTimeout(timer);
      reject(new Error(`CDP WebSocket error: ${ev.message || 'connection failed'}`));
    }, { once: true });
  });

  let nextId = 1;
  const pending = new Map();
  const requestUrlsById = new Map();

  const collectors = {
    requests: [],
    responses: [],
    httpErrors: [],
    loadingFailed: [],
    consoleErrors: [],
    exceptions: [],
    logErrors: [],
  };

  function resetCollectors() {
    requestUrlsById.clear();
    collectors.requests.length = 0;
    collectors.responses.length = 0;
    collectors.httpErrors.length = 0;
    collectors.loadingFailed.length = 0;
    collectors.consoleErrors.length = 0;
    collectors.exceptions.length = 0;
    collectors.logErrors.length = 0;
  }

  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(String(event.data));
    if (msg.id !== undefined && pending.has(msg.id)) {
      const entry = pending.get(msg.id);
      pending.delete(msg.id);
      clearTimeout(entry.timer);
      if (msg.error) {
        entry.reject(new Error(`CDP ${entry.method} error: ${JSON.stringify(msg.error)}`));
      } else {
        entry.resolve(msg.result);
      }
      return;
    }

    if (msg.method === 'Network.requestWillBeSent') {
      const url = msg.params?.request?.url || '';
      if (msg.params?.requestId) {
        requestUrlsById.set(msg.params.requestId, url);
      }
      collectors.requests.push(url);
    } else if (msg.method === 'Network.responseReceived') {
      const resp = msg.params?.response || {};
      const url = resp.url || '';
      const status = Number(resp.status || 0);
      collectors.responses.push({ url, status });
      if (status >= 400 && !isImplicitFavicon404(url, status)) {
        collectors.httpErrors.push({ url, status });
      }
    } else if (msg.method === 'Network.loadingFailed') {
      const url = requestUrlsById.get(msg.params?.requestId) || '';
      const errorText = msg.params?.errorText || 'loading failed';
      const canceled = Boolean(msg.params?.canceled);
      if (!canceled && !isImplicitFavicon404(url, 404)) {
        collectors.loadingFailed.push({ url, errorText });
      }
    } else if (msg.method === 'Runtime.consoleAPICalled') {
      if (msg.params?.type === 'error') {
        const text = (msg.params.args || [])
          .map((arg) => arg.value ?? arg.description ?? '')
          .join(' ')
          .trim();
        collectors.consoleErrors.push(text || 'console.error');
      }
    } else if (msg.method === 'Runtime.exceptionThrown') {
      const details = msg.params?.exceptionDetails || {};
      const text =
        details.exception?.description ||
        details.text ||
        'uncaught exception';
      collectors.exceptions.push(text);
    } else if (msg.method === 'Log.entryAdded') {
      const entry = msg.params?.entry || {};
      if (entry.level === 'error' && !isImplicitFaviconLogError(entry)) {
        collectors.logErrors.push({
          source: entry.source || 'unknown',
          text: entry.text || '',
          url: entry.url || '',
        });
      }
    }
  });

  function send(method, params = {}, cmdTimeoutMs = 15000) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${cmdTimeoutMs}ms`));
      }, cmdTimeoutMs);
      pending.set(id, { method, resolve, reject, timer });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async function evaluate(expression, awaitPromise = false) {
    const res = await send('Runtime.evaluate', {
      expression,
      returnByValue: true,
      awaitPromise,
    });
    if (res.exceptionDetails) {
      throw new Error(
        `Runtime.evaluate threw: ${
          res.exceptionDetails.exception?.description || res.exceptionDetails.text
        }`
      );
    }
    return res.result?.value;
  }

  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  await send('Log.enable');

  async function close() {
    try {
      ws.close();
    } catch {}
    await stopChildProcess(child);
  }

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
      const statsPanel = document.getElementById('panel-stats');
      const statsText = (statsPanel?.textContent || '').trim();
      const canvas = document.querySelector('canvas.tree-canvas');
      const rect = canvas ? canvas.getBoundingClientRect() : null;
      const badToasts = Array.from(document.querySelectorAll('#toast-mount .toast-bad'))
        .map((el) => (el.textContent || '').trim())
        .filter(Boolean);
      return {
        href: window.location.href,
        rev,
        modeBadge,
        selectedChar: charSelect ? charSelect.value : '',
        emptyHidden: Boolean(emptyOverlay && emptyOverlay.classList.contains('hidden')),
        statsLen: statsText.length,
        hasPass1: statsText.includes('Pass 1'),
        hasPass4: statsText.includes('Pass 4'),
        hasPass6: statsText.includes('Pass 6'),
        hasEmptyPrompt: statsText.includes('Select or create a character'),
        hasBootstrap: Boolean(window.__POE2LAB_BOOTSTRAP__),
        canvasWidth: canvas ? canvas.width : 0,
        canvasHeight: canvas ? canvas.height : 0,
        rectWidth: rect ? Math.round(rect.width) : 0,
        rectHeight: rect ? Math.round(rect.height) : 0,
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
      lastSnapshot.hasPass1 &&
      lastSnapshot.hasPass4 &&
      lastSnapshot.hasPass6 &&
      !lastSnapshot.hasEmptyPrompt &&
      lastSnapshot.canvasWidth >= MIN_CANVAS_DIM &&
      lastSnapshot.canvasHeight >= MIN_CANVAS_DIM
    ) {
      await cdp.evaluate(
        'new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))',
        true
      );
      return {
        hydrationMs: Math.round(performance.now() - started),
        snapshot: lastSnapshot,
      };
    }

    await sleep(150);
  }

  throw new Error(
    `${mode} UI failed to hydrate within ${timeoutMs}ms; last DOM snapshot: ${JSON.stringify(lastSnapshot)}`
  );
}

async function readCanvasPixelStats(cdp) {
  return cdp.evaluate(`(() => {
    const canvas = document.querySelector('canvas.tree-canvas');
    if (!canvas) return { exists: false };
    const rect = canvas.getBoundingClientRect();
    const ctx = canvas.getContext('2d');
    const img = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    let foregroundPixels = 0;
    let brightPixels = 0;
    const distinctFg = new Set();
    for (let i = 0; i < img.length; i += 4) {
      const r = img[i];
      const g = img[i + 1];
      const b = img[i + 2];
      const a = img[i + 3];
      if (a === 0) continue;
      if (r > 36 || g > 42 || b > 54) {
        foregroundPixels += 1;
        distinctFg.add(((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3));
        if (r > 140 || g > 140 || b > 140) {
          brightPixels += 1;
        }
      }
    }
    return {
      exists: true,
      width: canvas.width,
      height: canvas.height,
      rectWidth: Math.round(rect.width),
      rectHeight: Math.round(rect.height),
      totalPixels: canvas.width * canvas.height,
      foregroundPixels,
      brightPixels,
      distinctFgColors: distinctFg.size,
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
    await cdp.evaluate(
      'new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))',
      true
    );
    canvasStats = await readCanvasPixelStats(cdp);
  }

  const skillsCheck = await cdp.evaluate(`(async () => {
    const tabBtn = document.querySelector('[data-workbench-tab="skills"]');
    if (!tabBtn) return { ok: false, reason: 'missing skills tab button' };
    tabBtn.click();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    const panel = document.getElementById('panel-skills');
    const text = (panel?.textContent || '').trim();
    const visible = Boolean(panel && !panel.classList.contains('hidden'));
    const statsBtn = document.querySelector('[data-workbench-tab="stats"]');
    if (statsBtn) statsBtn.click();
    return {
      ok: visible && text.length > 100 && text.includes('Fireball'),
      visible,
      textLen: text.length,
      hasFireball: text.includes('Fireball'),
    };
  })()`, true);

  return { canvasStats, skillsCheck };
}

function assertPageHealthy(label, hydration, inspection, collectors) {
  const failures = [];
  const { snapshot } = hydration;
  const { canvasStats, skillsCheck } = inspection;

  if (snapshot.badToasts.length > 0) {
    failures.push(`UI error toasts: ${snapshot.badToasts.join('; ')}`);
  }
  if (collectors.consoleErrors.length > 0) {
    failures.push(`console errors (${collectors.consoleErrors.length}): ${collectors.consoleErrors.join('; ')}`);
  }
  if (collectors.exceptions.length > 0) {
    failures.push(`uncaught exceptions (${collectors.exceptions.length}): ${collectors.exceptions.join('; ')}`);
  }
  if (collectors.httpErrors.length > 0) {
    failures.push(`HTTP >=400 responses: ${JSON.stringify(collectors.httpErrors)}`);
  }
  if (collectors.loadingFailed.length > 0) {
    failures.push(`network load failures: ${JSON.stringify(collectors.loadingFailed)}`);
  }
  if (collectors.logErrors.length > 0) {
    failures.push(`browser log errors: ${JSON.stringify(collectors.logErrors)}`);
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
    if (canvasStats.foregroundPixels < MIN_FOREGROUND_PIXELS) {
      failures.push(
        `canvas appears blank or unloaded: foregroundPixels=${canvasStats.foregroundPixels} (< ${MIN_FOREGROUND_PIXELS})`
      );
    }
    if (canvasStats.brightPixels < MIN_BRIGHT_PIXELS) {
      failures.push(
        `canvas missing allocated tree highlights: brightPixels=${canvasStats.brightPixels} (< ${MIN_BRIGHT_PIXELS})`
      );
    }
    if (canvasStats.distinctFgColors < MIN_DISTINCT_FG_COLORS) {
      failures.push(
        `canvas lacks color diversity: distinctFgColors=${canvasStats.distinctFgColors} (< ${MIN_DISTINCT_FG_COLORS})`
      );
    }
  }
  if (!skillsCheck.ok) {
    failures.push(`skills & gear panel check failed: ${JSON.stringify(skillsCheck)}`);
  }

  if (failures.length > 0) {
    throw new Error(`${label} smoke failed:\n  - ${failures.join('\n  - ')}`);
  }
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
      [
        '--root',
        tmpDir,
        '--json',
        'char',
        'new',
        SMOKE_SLUG,
        '--from',
        FIXTURE_TOML,
        '--activate',
      ],
      { cwd: REPO_ROOT, env: process.env, encoding: 'utf8' }
    );
    const created = JSON.parse(createRaw);
    if (created?.character?.slug !== SMOKE_SLUG) {
      throw new Error(`Unexpected char new output: ${createRaw}`);
    }

    const serverBootStart = performance.now();
    uiServer = await startUiServer(poe2labBin, tmpDir);
    const serverBootMs = Math.round(performance.now() - serverBootStart);

    const chromeProfileDir = path.join(tmpDir, 'chrome-profile');
    fs.mkdirSync(chromeProfileDir, { recursive: true });
    cdp = await launchChromiumCdp(chromeBin, chromeProfileDir);

    cdp.resetCollectors();
    await cdp.send('Page.navigate', { url: uiServer.listening.url });
    const liveHydration = await waitForHydration(cdp, 'live');
    const liveInspection = await inspectCanvasAndPanels(cdp);

    const sawGeometry = cdp.collectors.responses.some(
      (r) => r.url.includes('/api/tree/geometry') && r.status === 200
    );
    const sawOverview = cdp.collectors.responses.some(
      (r) => r.url.includes(`/api/characters/${SMOKE_SLUG}/overview`) && r.status === 200
    );
    if (!sawGeometry || !sawOverview) {
      throw new Error(
        `Live UI did not receive expected 200 API responses (geometry=${sawGeometry}, overview=${sawOverview})`
      );
    }
    assertPageHealthy('live', liveHydration, liveInspection, cdp.collectors);

    const liveSummary = {
      url: uiServer.listening.url,
      server_boot_ms: serverBootMs,
      hydration_ms: liveHydration.hydrationMs,
      canvas: liveInspection.canvasStats,
      requests: cdp.collectors.requests.length,
      console_errors: cdp.collectors.consoleErrors.length,
      exceptions: cdp.collectors.exceptions.length,
      http_errors: cdp.collectors.httpErrors.length,
    };

    const offlineHtmlPath = path.join(tmpDir, 'offline.html');
    const exportStart = performance.now();
    const exportRaw = execFileSync(
      poe2labBin,
      ['--root', tmpDir, '--json', 'ui', '--export-html', offlineHtmlPath],
      { cwd: REPO_ROOT, env: process.env, encoding: 'utf8' }
    );
    const exportMs = Math.round(performance.now() - exportStart);
    const exportReport = JSON.parse(exportRaw);
    if (!fs.existsSync(offlineHtmlPath)) {
      throw new Error(`Offline HTML export did not create ${offlineHtmlPath}`);
    }
    const fileBytes = fs.statSync(offlineHtmlPath).size;
    if (fileBytes === 0 || exportReport.bytes <= 0 || exportReport.characters_embedded < 1) {
      throw new Error(`Invalid offline export report: ${exportRaw}`);
    }

    await cdp.send('Page.navigate', { url: 'about:blank' });
    await sleep(100);
    cdp.resetCollectors();

    const offlineUrl = pathToFileURL(offlineHtmlPath).href;
    await cdp.send('Page.navigate', { url: offlineUrl });
    const offlineHydration = await waitForHydration(cdp, 'offline');
    const offlineInspection = await inspectCanvasAndPanels(cdp);

    const externalRequests = cdp.collectors.requests.filter(
      (u) => !u.startsWith('file://') && !u.startsWith('data:') && !u.startsWith('blob:')
    );
    if (externalRequests.length > 0) {
      throw new Error(
        `Offline bundle violated ADR-0006 by attempting external request(s): ${JSON.stringify(externalRequests)}`
      );
    }
    assertPageHealthy('offline', offlineHydration, offlineInspection, cdp.collectors);

    const offlineSummary = {
      export_ms: exportMs,
      bytes: fileBytes,
      characters_embedded: exportReport.characters_embedded,
      hydration_ms: offlineHydration.hydrationMs,
      canvas: offlineInspection.canvasStats,
      requests: cdp.collectors.requests.length,
      external_requests: externalRequests.length,
      console_errors: cdp.collectors.consoleErrors.length,
      exceptions: cdp.collectors.exceptions.length,
      http_errors: cdp.collectors.httpErrors.length,
    };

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
      const liveFgPct = ((lc.foregroundPixels / lc.totalPixels) * 100).toFixed(1);
      const offFgPct = ((oc.foregroundPixels / oc.totalPixels) * 100).toFixed(1);
      console.log(`ui-smoke: PASS (${report.total_ms}ms)`);
      console.log(`  chromium: ${chromeBin}`);
      console.log(
        `  live:     boot=${liveSummary.server_boot_ms}ms hydrate=${liveSummary.hydration_ms}ms canvas=${lc.width}x${lc.height} fg=${lc.foregroundPixels}px (${liveFgPct}%) bright=${lc.brightPixels}px colors=${lc.distinctFgColors} errs=0`
      );
      console.log(
        `  offline:  export=${offlineSummary.export_ms}ms bytes=${offlineSummary.bytes} hydrate=${offlineSummary.hydration_ms}ms canvas=${oc.width}x${oc.height} fg=${oc.foregroundPixels}px (${offFgPct}%) bright=${oc.brightPixels}px colors=${oc.distinctFgColors} ext_reqs=0 errs=0`
      );
    }
  } finally {
    if (cdp) {
      await cdp.close();
    }
    if (uiServer) {
      await stopChildProcess(uiServer.child);
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(`ui-smoke: FAIL\n${err instanceof Error ? err.stack || err.message : String(err)}`);
  process.exit(1);
});
