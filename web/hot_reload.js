const HR_VIEW_STORAGE_KEY = 'poe2lab.hotReloadView';
const HR_VIEW_MAX_AGE_MS = 15_000;
const HR_MUTATION_SUPPRESS_MS = 1_200;

let hrAssetRev = '';

export function getAssetRevision() {
  return hrAssetRev;
}

export function setAssetRevision(rev) {
  if (rev === undefined || rev === null || rev === '') return hrAssetRev;
  hrAssetRev = String(rev);
  return hrAssetRev;
}

export function appendAssetRevision(url) {
  if (!url || !hrAssetRev || url.startsWith('data:') || url.startsWith('blob:')) return url;
  const sep = url.includes('?') ? '&' : '?';
  return `${url}${sep}v=${encodeURIComponent(hrAssetRev)}`;
}

export function saveHotReloadViewState(viewState, storage = globalThis.window?.sessionStorage) {
  if (!viewState || !storage?.setItem) return false;
  try {
    storage.setItem(
      HR_VIEW_STORAGE_KEY,
      JSON.stringify({
        activeTab: viewState.activeTab || 'stats',
        activeSlug: viewState.activeSlug || null,
        specSource: viewState.specSource || 'planned',
        milestone: viewState.milestone || null,
        camera: viewState.camera || null,
        selectedNodeId: viewState.selectedNodeId ?? null,
        ts: Date.now(),
      })
    );
    return true;
  } catch {
    return false;
  }
}

export function consumeHotReloadViewState(
  storage = globalThis.window?.sessionStorage,
  nowMs = Date.now()
) {
  if (!storage?.getItem) return null;
  try {
    const raw = storage.getItem(HR_VIEW_STORAGE_KEY);
    if (!raw) return null;
    storage.removeItem?.(HR_VIEW_STORAGE_KEY);
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return null;
    if (parsed.ts && nowMs - Number(parsed.ts) > HR_VIEW_MAX_AGE_MS) return null;
    return parsed;
  } catch {
    return null;
  }
}

export function swapStylesheetHref(rev, doc = globalThis.document) {
  if (!doc?.querySelectorAll || !doc?.createElement) return false;
  const links = Array.from(doc.querySelectorAll('link[rel="stylesheet"]'));
  const target = links.find((el) => {
    const href = String(el.getAttribute?.('href') || '');
    return href === 'styles.css' || href.startsWith('styles.css?') || href.includes('/styles.css');
  });
  if (!target || !target.parentNode) return false;
  const baseHref = String(target.getAttribute('href') || 'styles.css').split('?')[0];
  const nextHref = `${baseHref}?v=${encodeURIComponent(String(rev || Date.now()))}`;
  const fresh = doc.createElement('link');
  fresh.rel = 'stylesheet';
  fresh.href = nextHref;
  let removed = false;
  let fallbackTimer = null;
  const finish = () => {
    if (removed) return;
    removed = true;
    clearTimeout(fallbackTimer);
    target.remove?.();
  };
  fresh.addEventListener?.('load', finish, { once: true });
  fresh.addEventListener?.('error', () => {
    if (!removed) {
      removed = true;
      clearTimeout(fallbackTimer);
      fresh.remove?.();
    }
  }, { once: true });
  if (typeof target.after === 'function') target.after(fresh);
  else target.parentNode.insertBefore(fresh, target.nextSibling || null);
  fallbackTimer = setTimeout(finish, 1500);
  return true;
}

export async function triggerHotPageReload({
  windowObj = globalThis.window,
  saveState = null,
} = {}) {
  try {
    if (typeof saveState === 'function') saveState();
  } catch {}
  try {
    const cacheApi = windowObj?.caches;
    if (cacheApi && typeof cacheApi.keys === 'function') {
      const keys = await cacheApi.keys();
      await Promise.all(keys.map((k) => cacheApi.delete(k)));
    }
  } catch {}
  try {
    windowObj?.location?.reload?.();
  } catch {}
}

export function createHotReloadController({
  mode = 'live',
  getViewState = null,
  onDataReload = null,
  onAssetsReload = null,
  onToast = null,
  windowObj = globalThis.window,
  documentObj = globalThis.document,
  storage = globalThis.window?.sessionStorage,
} = {}) {
  if (mode !== 'live') {
    return {
      noteBootId() {},
      handleHotReload() {},
      markLocalMutation() {},
      consumeSavedState: () => null,
      getBootId: () => '',
    };
  }

  let initialBootId = '';
  let lastHandledRev = 0;
  let lastLocalMutationAt = 0;
  let reloadingPage = false;
  let dataReloadTimer = null;
  let pendingDataPayload = null;

  function schedulePageReload(reason) {
    if (reloadingPage) return;
    reloadingPage = true;
    if (reason) onToast?.(reason, 'info');
    setTimeout(() => {
      triggerHotPageReload({
        windowObj,
        saveState: () => {
          const snap = typeof getViewState === 'function' ? getViewState() : null;
          if (snap) saveHotReloadViewState(snap, storage);
        },
      });
    }, 60);
  }

  function noteBootId(bootId, assetRev) {
    if (assetRev !== undefined && assetRev !== null && assetRev !== '') {
      setAssetRevision(assetRev);
    }
    const clean = String(bootId || '').trim();
    if (!clean) return;
    if (!initialBootId) {
      initialBootId = clean;
      return;
    }
    if (clean !== initialBootId) {
      schedulePageReload('Server updated — reloading workbench...');
    }
  }

  function markLocalMutation() {
    lastLocalMutationAt = Date.now();
  }

  function handleHotReload(payload) {
    if (!payload || typeof payload !== 'object') return;
    const revNum = Number(payload.rev || 0);
    if (revNum > 0 && revNum <= lastHandledRev) return;
    if (revNum > 0) {
      lastHandledRev = revNum;
      setAssetRevision(revNum);
    }
    if (payload.boot_id && initialBootId && payload.boot_id !== initialBootId) {
      schedulePageReload('Server updated — reloading workbench...');
      return;
    }
    const kind = String(payload.kind || '').toLowerCase();
    if (kind === 'css') {
      if (swapStylesheetHref(payload.rev || Date.now(), documentObj)) {
        onToast?.('Styles updated (hot reload)', 'info');
      } else {
        schedulePageReload('Styles updated — reloading...');
      }
      return;
    }
    if (kind === 'web') {
      schedulePageReload('App updated — reloading...');
      return;
    }
    if (kind === 'assets') {
      onAssetsReload?.(payload);
      return;
    }
    if (kind === 'data') {
      if (Date.now() - lastLocalMutationAt < HR_MUTATION_SUPPRESS_MS) return;
      pendingDataPayload = payload;
      if (dataReloadTimer !== null) clearTimeout(dataReloadTimer);
      dataReloadTimer = setTimeout(() => {
        const nextPayload = pendingDataPayload;
        pendingDataPayload = null;
        dataReloadTimer = null;
        onDataReload?.(nextPayload);
      }, 180);
    }
  }

  return {
    noteBootId,
    handleHotReload,
    markLocalMutation,
    consumeSavedState: () => consumeHotReloadViewState(storage),
    getBootId: () => initialBootId,
  };
}
