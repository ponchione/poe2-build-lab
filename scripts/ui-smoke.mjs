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
const MAX_DESKTOP_HEADER_HEIGHT = 76;
const OVERLAP_TOLERANCE_PX = 0.5;
const CLIP_TOLERANCE_PX = 1;
const DESKTOP_VIEWPORTS = [
  { width: 1440, height: 900 },
  { width: 1280, height: 800 },
];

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

function isApiUrl(url) {
  if (typeof url !== 'string') return false;
  try {
    return new URL(url).pathname.startsWith('/api/');
  } catch {
    return false;
  }
}

function isResizeObserverLoopError(text) {
  return /ResizeObserver loop/i.test(String(text || ''));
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
    apiFailures: [],
    loadingFailed: [],
    consoleErrors: [],
    exceptions: [],
    logErrors: [],
    resizeObserverErrors: [],
  };

  function resetCollectors() {
    requestUrlsById.clear();
    collectors.requests.length = 0;
    collectors.responses.length = 0;
    collectors.httpErrors.length = 0;
    collectors.apiFailures.length = 0;
    collectors.loadingFailed.length = 0;
    collectors.consoleErrors.length = 0;
    collectors.exceptions.length = 0;
    collectors.logErrors.length = 0;
    collectors.resizeObserverErrors.length = 0;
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
      if (isApiUrl(url) && (status === 0 || status >= 400)) {
        collectors.apiFailures.push({ url, status, canceled: false, errorText: `HTTP ${status}` });
      }
      if (status >= 400 && !isImplicitFavicon404(url, status)) {
        collectors.httpErrors.push({ url, status });
      }
    } else if (msg.method === 'Network.loadingFailed') {
      const url = requestUrlsById.get(msg.params?.requestId) || '';
      const errorText = msg.params?.errorText || 'loading failed';
      const canceled = Boolean(msg.params?.canceled);
      if (isApiUrl(url)) {
        collectors.apiFailures.push({ url, status: 0, canceled, errorText });
      }
      if (!canceled && !isImplicitFavicon404(url, 404)) {
        collectors.loadingFailed.push({ url, errorText });
      }
    } else if (msg.method === 'Runtime.consoleAPICalled') {
      const type = msg.params?.type || '';
      const text = (msg.params?.args || [])
        .map((arg) => arg.value ?? arg.description ?? '')
        .join(' ')
        .trim();
      if (type === 'error') {
        collectors.consoleErrors.push(text || 'console.error');
      }
      if (isResizeObserverLoopError(text)) {
        collectors.resizeObserverErrors.push(text);
      }
    } else if (msg.method === 'Runtime.exceptionThrown') {
      const details = msg.params?.exceptionDetails || {};
      const text =
        details.exception?.description ||
        details.text ||
        'uncaught exception';
      collectors.exceptions.push(text);
      if (isResizeObserverLoopError(text)) {
        collectors.resizeObserverErrors.push(text);
      }
    } else if (msg.method === 'Log.entryAdded') {
      const entry = msg.params?.entry || {};
      const text = entry.text || '';
      if (isResizeObserverLoopError(text)) {
        collectors.resizeObserverErrors.push(text);
      }
      if (entry.level === 'error' && !isImplicitFaviconLogError(entry)) {
        collectors.logErrors.push({
          source: entry.source || 'unknown',
          text,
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
  await send('Page.addScriptToEvaluateOnNewDocument', {
    source: `(() => {
      const errors = [];
      window.__POE2LAB_SMOKE_PAGE_ERRORS__ = errors;
      window.addEventListener('error', (ev) => {
        const msg = ev?.error?.stack || ev?.message || '';
        if (msg) errors.push(String(msg));
      });
      window.addEventListener('unhandledrejection', (ev) => {
        const reason = ev?.reason;
        const msg = reason?.stack || reason?.message || String(reason || 'unhandledrejection');
        errors.push(msg);
      });
    })();`,
  });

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

async function setViewport(cdp, width, height) {
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await cdp.evaluate(
    'new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))',
    true
  );
  await sleep(50);
}

async function measureLayoutAtViewport(cdp, width, height) {
  await setViewport(cdp, width, height);
  return cdp.evaluate(`(() => {
    const overlapTolerance = ${OVERLAP_TOLERANCE_PX};
    const clipTolerance = ${CLIP_TOLERANCE_PX};
    const roundRect = (rect) => ({
      left: Math.round(rect.left * 10) / 10,
      top: Math.round(rect.top * 10) / 10,
      right: Math.round(rect.right * 10) / 10,
      bottom: Math.round(rect.bottom * 10) / 10,
      width: Math.round(rect.width * 10) / 10,
      height: Math.round(rect.height * 10) / 10,
    });
    const isVisible = (el) => {
      if (!el) return false;
      const style = window.getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) {
        return false;
      }
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    };
    const overlapMetrics = (a, b) => {
      const x = Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const y = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      return {
        overlaps: x > overlapTolerance && y > overlapTolerance,
        overlapX: Math.round(Math.max(0, x) * 10) / 10,
        overlapY: Math.round(Math.max(0, y) * 10) / 10,
      };
    };
    const clipsOutside = (inner, outer) =>
      inner.left < outer.left - clipTolerance ||
      inner.right > outer.right + clipTolerance ||
      inner.top < outer.top - clipTolerance ||
      inner.bottom > outer.bottom + clipTolerance;

    const header = document.querySelector('header.workbench-header, header');
    const pane =
      document.querySelector('.tree-pane') ||
      document.querySelector('.tree-stage') ||
      document.querySelector('canvas.tree-canvas');
    const toolbar = document.querySelector('.tree-toolbar');
    const searchInput = document.querySelector('[data-tree-search]');
    const searchContainer =
      document.querySelector('.tree-search, .tree-search-box') ||
      searchInput?.closest('.tree-search, .tree-search-box, .search-input-wrap') ||
      searchInput;
    const legend = document.querySelector('.tree-legend, [data-tree-legend]');
    const milestoneBar = document.querySelector(
      '.milestone-bar, .milestone-scrubber, [data-milestone-scrubber]'
    );

    const headerRect = isVisible(header) ? header.getBoundingClientRect() : null;
    const paneRect = isVisible(pane) ? pane.getBoundingClientRect() : null;
    const toolbarRect = isVisible(toolbar) ? toolbar.getBoundingClientRect() : null;
    const searchRect = isVisible(searchContainer) ? searchContainer.getBoundingClientRect() : null;
    const legendRect = isVisible(legend) ? legend.getBoundingClientRect() : null;
    const milestoneRect = isVisible(milestoneBar) ? milestoneBar.getBoundingClientRect() : null;

    const toolbarStyle = toolbar ? window.getComputedStyle(toolbar) : null;
    const toolbarClipsChildren = Boolean(
      toolbarStyle &&
        (['hidden', 'clip', 'scroll', 'auto'].includes(toolbarStyle.overflowX) ||
          ['hidden', 'clip', 'scroll', 'auto'].includes(toolbarStyle.overflowY))
    );

    const toolbarButtons = toolbar
      ? Array.from(toolbar.querySelectorAll('button'))
          .filter((btn) => isVisible(btn))
          .map((btn) => {
            const rect = btn.getBoundingClientRect();
            const clippedPane = paneRect ? clipsOutside(rect, paneRect) : true;
            const clippedToolbar =
              toolbarClipsChildren && toolbarRect ? clipsOutside(rect, toolbarRect) : false;
            return {
              label: (
                btn.textContent ||
                btn.getAttribute('aria-label') ||
                btn.dataset.action ||
                ''
              ).trim(),
              rect: roundRect(rect),
              clippedPane,
              clippedToolbar,
            };
          })
      : [];

    return {
      viewport: { width: window.innerWidth, height: window.innerHeight },
      header: {
        found: Boolean(header),
        visible: Boolean(headerRect),
        rect: headerRect ? roundRect(headerRect) : null,
      },
      pane: {
        found: Boolean(pane),
        visible: Boolean(paneRect),
        rect: paneRect ? roundRect(paneRect) : null,
      },
      toolbar: {
        found: Boolean(toolbar),
        visible: Boolean(toolbarRect),
        rect: toolbarRect ? roundRect(toolbarRect) : null,
        clippedPane: Boolean(toolbarRect && paneRect && clipsOutside(toolbarRect, paneRect)),
        buttonCount: toolbarButtons.length,
        clippedButtons: toolbarButtons.filter((b) => b.clippedPane || b.clippedToolbar),
      },
      search: {
        found: Boolean(searchContainer),
        visible: Boolean(searchRect),
        rect: searchRect ? roundRect(searchRect) : null,
      },
      toolbarSearchOverlap:
        toolbarRect && searchRect ? overlapMetrics(toolbarRect, searchRect) : null,
      legend: {
        found: Boolean(legend),
        visible: Boolean(legendRect),
        rect: legendRect ? roundRect(legendRect) : null,
      },
      milestoneBar: {
        found: Boolean(milestoneBar),
        visible: Boolean(milestoneRect),
        rect: milestoneRect ? roundRect(milestoneRect) : null,
      },
      legendMilestoneOverlap:
        legendRect && milestoneRect ? overlapMetrics(legendRect, milestoneRect) : null,
    };
  })()`);
}

async function inspectDesktopLayouts(cdp) {
  const layouts = [];
  for (const vp of DESKTOP_VIEWPORTS) {
    layouts.push(await measureLayoutAtViewport(cdp, vp.width, vp.height));
  }
  await setViewport(cdp, DESKTOP_VIEWPORTS[0].width, DESKTOP_VIEWPORTS[0].height);
  const pageErrors = await cdp.evaluate(
    'Array.isArray(window.__POE2LAB_SMOKE_PAGE_ERRORS__) ? window.__POE2LAB_SMOKE_PAGE_ERRORS__.slice() : []'
  );
  return { layouts, pageErrors };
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

  const { layouts, pageErrors } = await inspectDesktopLayouts(cdp);

  return { canvasStats, skillsCheck, layouts, pageErrors };
}

function assertPageHealthy(label, hydration, inspection, collectors) {
  const failures = [];
  const { snapshot } = hydration;
  const { canvasStats, skillsCheck, layouts = [], pageErrors = [] } = inspection;

  const resizeObserverErrors = [
    ...collectors.resizeObserverErrors,
    ...pageErrors.filter(isResizeObserverLoopError),
  ];
  const otherPageErrors = pageErrors.filter((msg) => !isResizeObserverLoopError(msg));

  if (snapshot.badToasts.length > 0) {
    failures.push(`UI error toasts: ${snapshot.badToasts.join('; ')}`);
  }
  if (resizeObserverErrors.length > 0) {
    failures.push(
      `ResizeObserver loop error(s) (${resizeObserverErrors.length}): ${[...new Set(resizeObserverErrors)].join('; ')}`
    );
  }
  if (collectors.consoleErrors.length > 0) {
    failures.push(`console errors (${collectors.consoleErrors.length}): ${collectors.consoleErrors.join('; ')}`);
  }
  if (collectors.exceptions.length > 0) {
    failures.push(`uncaught exceptions (${collectors.exceptions.length}): ${collectors.exceptions.join('; ')}`);
  }
  if (otherPageErrors.length > 0) {
    failures.push(`uncaught page errors (${otherPageErrors.length}): ${otherPageErrors.join('; ')}`);
  }
  if (collectors.apiFailures.length > 0) {
    failures.push(
      `failed or aborted /api/* requests (${collectors.apiFailures.length}): ${JSON.stringify(collectors.apiFailures)}`
    );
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
  for (const layout of layouts) {
    const tag = `layout@${layout.viewport.width}x${layout.viewport.height}`;
    if (!layout.header.found || !layout.header.visible) {
      failures.push(`${tag}: workbench header missing or hidden`);
    } else if (layout.header.rect.height > MAX_DESKTOP_HEADER_HEIGHT) {
      failures.push(
        `${tag}: header height ${layout.header.rect.height}px exceeds single-row limit ${MAX_DESKTOP_HEADER_HEIGHT}px`
      );
    }
    if (!layout.pane.found || !layout.pane.visible) {
      failures.push(`${tag}: canvas pane missing or hidden`);
    }
    if (!layout.toolbar.found || !layout.toolbar.visible) {
      failures.push(`${tag}: .tree-toolbar missing or hidden`);
    } else {
      if (layout.toolbar.buttonCount === 0) {
        failures.push(`${tag}: .tree-toolbar has no visible buttons`);
      }
      if (layout.toolbar.clippedPane) {
        failures.push(
          `${tag}: .tree-toolbar clips outside canvas pane (toolbar=${JSON.stringify(layout.toolbar.rect)}, pane=${JSON.stringify(layout.pane.rect)})`
        );
      }
      if (layout.toolbar.clippedButtons.length > 0) {
        failures.push(
          `${tag}: clipped toolbar button(s): ${JSON.stringify(layout.toolbar.clippedButtons)} (pane=${JSON.stringify(layout.pane.rect)})`
        );
      }
    }
    if (!layout.search.found || !layout.search.visible) {
      failures.push(`${tag}: node search container (.tree-search / [data-tree-search]) missing or hidden`);
    }
    if (layout.toolbarSearchOverlap?.overlaps) {
      failures.push(
        `${tag}: .tree-toolbar overlaps node search by ${layout.toolbarSearchOverlap.overlapX}x${layout.toolbarSearchOverlap.overlapY}px (toolbar=${JSON.stringify(layout.toolbar.rect)}, search=${JSON.stringify(layout.search.rect)})`
      );
    }
    if (!layout.legend.found) {
      failures.push(`${tag}: .tree-legend missing`);
    }
    if (!layout.milestoneBar.found || !layout.milestoneBar.visible) {
      failures.push(`${tag}: milestone bar (.milestone-bar / .milestone-scrubber) missing or hidden`);
    }
    if (layout.legendMilestoneOverlap?.overlaps) {
      failures.push(
        `${tag}: .tree-legend overlaps milestone bar by ${layout.legendMilestoneOverlap.overlapX}x${layout.legendMilestoneOverlap.overlapY}px (legend=${JSON.stringify(layout.legend.rect)}, milestone=${JSON.stringify(layout.milestoneBar.rect)})`
      );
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
    await setViewport(cdp, DESKTOP_VIEWPORTS[0].width, DESKTOP_VIEWPORTS[0].height);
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
      layouts: liveInspection.layouts.map((l) => ({
        viewport: l.viewport,
        header_height: l.header.rect?.height ?? null,
        toolbar_buttons: l.toolbar.buttonCount,
      })),
      requests: cdp.collectors.requests.length,
      console_errors: cdp.collectors.consoleErrors.length,
      exceptions: cdp.collectors.exceptions.length,
      page_errors: liveInspection.pageErrors.length,
      resize_observer_errors:
        cdp.collectors.resizeObserverErrors.length +
        liveInspection.pageErrors.filter(isResizeObserverLoopError).length,
      api_failures: cdp.collectors.apiFailures.length,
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
      layouts: offlineInspection.layouts.map((l) => ({
        viewport: l.viewport,
        header_height: l.header.rect?.height ?? null,
        toolbar_buttons: l.toolbar.buttonCount,
      })),
      requests: cdp.collectors.requests.length,
      external_requests: externalRequests.length,
      console_errors: cdp.collectors.consoleErrors.length,
      exceptions: cdp.collectors.exceptions.length,
      page_errors: offlineInspection.pageErrors.length,
      resize_observer_errors:
        cdp.collectors.resizeObserverErrors.length +
        offlineInspection.pageErrors.filter(isResizeObserverLoopError).length,
      api_failures: cdp.collectors.apiFailures.length,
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
