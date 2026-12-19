import { escapeHtml } from './core.js';
import { appendAssetRevision } from './hot_reload.js';

const GA_DEFAULT_STATE = {
  loaded: false,
  available: false,
  mode: 'live',
  manifest: null,
  images: null,
  compactSkills: null,
  compactSupports: null,
  sortedBaseKeys: null,
};

let gaState = { ...GA_DEFAULT_STATE };
let gaLoadPromise = null;
let gaSharedSpriteGetter = null;

const gaListeners = new Set();
const gaPortraitCache = new Map();
const gaPortraitInflight = new Map();
const gaItemArtCache = new Map();

function gaNorm(raw) {
  return String(raw || '').trim().toLowerCase();
}

function gaCompact(raw) {
  return gaNorm(raw).replace(/[^a-z0-9]/g, '');
}

function gaAltGemId(key) {
  if (key.includes('/gems/')) return key.replace('/gems/', '/gem/');
  if (key.includes('/gem/')) return key.replace('/gem/', '/gems/');
  return '';
}

function gaPrettifyId(raw) {
  const tail = String(raw || '').split('/').pop() || '';
  return tail
    .replace(/^(SkillGem|SupportGem)/i, '')
    .replace(/(Support|Player)$/i, '')
    .replace(/([a-z])([A-Z])/g, '$1 $2')
    .trim();
}

function gaHasAnyKey(obj) {
  if (!obj || typeof obj !== 'object') return false;
  for (const _ in obj) return true;
  return false;
}

function gaEnsureCompactMap(stateField, manifestKey) {
  if (gaState[stateField]) return gaState[stateField];
  const map = new Map();
  for (const [k, v] of Object.entries(gaState.manifest?.[manifestKey] || {})) {
    const ck = gaCompact(k);
    if (ck && !map.has(ck)) map.set(ck, v);
  }
  gaState[stateField] = map;
  return map;
}

function gaEnsureSortedBaseKeys() {
  if (gaState.sortedBaseKeys) return gaState.sortedBaseKeys;
  const keys = Object.keys(gaState.manifest?.bases || {}).filter((k) => k.length >= 4);
  keys.sort((a, b) => b.length - a.length);
  gaState.sortedBaseKeys = keys;
  return keys;
}

function gaIndexManifest(manifest, images, mode) {
  gaItemArtCache.clear();
  gaState = {
    loaded: true,
    available: Boolean(manifest && (gaHasAnyKey(manifest.bases) || gaHasAnyKey(manifest.skills) || gaHasAnyKey(manifest.uniques))),
    mode,
    manifest: manifest || null,
    images: images || null,
    compactSkills: null,
    compactSupports: null,
    sortedBaseKeys: null,
  };
}

export function registerPortraitSpriteProvider(getter) {
  gaSharedSpriteGetter = typeof getter === 'function' ? getter : null;
}

export function resetGameAssetsCache() {
  gaLoadPromise = null;
  gaPortraitCache.clear();
  gaPortraitInflight.clear();
  gaItemArtCache.clear();
  gaState = { ...GA_DEFAULT_STATE };
}

function gaNotifyListeners() {
  for (const fn of gaListeners) {
    try {
      fn(gaState);
    } catch {}
  }
}

export function onGameAssetsReady(cb) {
  if (typeof cb !== 'function') return () => {};
  gaListeners.add(cb);
  return () => gaListeners.delete(cb);
}

export function setGameAssetsForTest(payload, mode = 'offline') {
  gaIndexManifest(payload?.manifest || payload || null, payload?.images || null, mode);
  gaNotifyListeners();
}

export function hasGameAssets() {
  return Boolean(gaState.available);
}

export async function loadGameAssets({ mode = 'live', bootstrap = null, fetchFn, force = false } = {}) {
  if (mode === 'offline') {
    const offline = bootstrap?.game_assets || null;
    gaIndexManifest(offline?.manifest || null, offline?.images || null, 'offline');
    gaNotifyListeners();
    return gaState;
  }
  const resolvedFetch = fetchFn || globalThis.fetch?.bind(globalThis);
  if (!resolvedFetch) {
    gaIndexManifest(null, null, 'live');
    return gaState;
  }
  if (!force && !fetchFn && gaState.loaded && gaState.mode === 'live') return gaState;
  if (!force && !fetchFn && gaLoadPromise) return gaLoadPromise;
  const task = (async () => {
    try {
      const res = await resolvedFetch(appendAssetRevision('/game-assets/manifest.json'), { headers: { Accept: 'application/json' } });
      if (!res.ok) { gaIndexManifest(null, null, 'live'); return gaState; }
      const manifest = await res.json();
      gaIndexManifest(manifest, null, 'live');
      gaNotifyListeners();
      return gaState;
    } catch {
      gaIndexManifest(null, null, 'live');
      return gaState;
    }
  })();
  if (!fetchFn) gaLoadPromise = task;
  return task;
}

export function ensureGameAssetsLoaded({ mode = 'live', bootstrap = null } = {}) {
  if (gaState.loaded) return Promise.resolve(gaState);
  if (gaLoadPromise) return gaLoadPromise;
  return loadGameAssets({ mode, bootstrap });
}

export function resolveGameAssetUrl(relPath) {
  if (!relPath) return null;
  if (gaState.mode === 'offline') {
    return gaState.images?.[relPath] || null;
  }
  return appendAssetRevision(`/game-assets/${relPath}`);
}

export function resolveItemArt({ title = '', baseName = '', rarity = '', raw = '' } = {}) {
  const m = gaState.manifest;
  if (!m) return null;
  const rar = gaNorm(rarity);
  const tKey = gaNorm(title);
  const bKey = gaNorm(baseName);
  const cacheKey = tKey || bKey ? `${rar}|${tKey}|${bKey}` : '';
  if (cacheKey && gaItemArtCache.has(cacheKey)) return gaItemArtCache.get(cacheKey);
  const remember = (res) => {
    if (cacheKey) {
      if (gaItemArtCache.size > 512) gaItemArtCache.clear();
      gaItemArtCache.set(cacheKey, res);
    }
    return res;
  };

  if ((rar === 'unique' || rar === 'relic' || tKey) && tKey && m.uniques?.[tKey]) {
    const u = m.uniques[tKey];
    const bFallback = bKey ? m.bases?.[bKey] : null;
    const url = resolveGameAssetUrl(u.icon);
    if (url) return remember({ url, w: u.w || bFallback?.w || 1, h: u.h || bFallback?.h || 1, isUnique: true });
  }

  for (const key of [bKey, tKey]) {
    if (key && m.bases?.[key]) {
      const b = m.bases[key];
      const url = resolveGameAssetUrl(b.icon);
      if (url) return remember({ url, w: b.w || 1, h: b.h || 1, isUnique: false });
    }
  }

  const haystack = bKey || tKey || gaNorm(String(raw || '').split(/\r?\n/)[2] || '');
  if (haystack) {
    const sortedBaseKeys = gaEnsureSortedBaseKeys();
    for (const candidate of sortedBaseKeys) {
      if (haystack.includes(candidate)) {
        const b = m.bases[candidate];
        const url = resolveGameAssetUrl(b.icon);
        if (url) return remember({ url, w: b.w || 1, h: b.h || 1, isUnique: false });
      }
    }
  }
  return remember(null);
}

export function resolveRuneIcon(runeName) {
  const m = gaState.manifest;
  if (!m || !runeName) return null;
  const k = gaNorm(runeName);
  const rel = m.runes?.[k] || m.bases?.[k]?.icon;
  return resolveGameAssetUrl(rel);
}

export function resolveSkillIcon(gemOrName) {
  const m = gaState.manifest;
  if (!m) return null;
  const candidates = [];
  if (typeof gemOrName === 'string') {
    candidates.push(gemOrName);
  } else if (gemOrName && typeof gemOrName === 'object') {
    for (const raw of [gemOrName.id, gemOrName.skill_id, gemOrName.gem_id, gemOrName.name_spec, gemOrName.name]) {
      if (raw) candidates.push(raw);
    }
    if (gemOrName.id) candidates.push(gaPrettifyId(gemOrName.id));
  }
  for (const raw of candidates) {
    const k = gaNorm(raw);
    if (!k) continue;
    const direct = m.skills?.[k] || m.skills?.[gaAltGemId(k)];
    if (direct) return resolveGameAssetUrl(direct);
  }
  const compactSkills = gaEnsureCompactMap('compactSkills', 'skills');
  for (const raw of candidates) {
    const ck = gaCompact(raw);
    if (ck && compactSkills.has(ck)) {
      return resolveGameAssetUrl(compactSkills.get(ck));
    }
  }
  return null;
}

export function resolveSupportArt(gemOrName) {
  const m = gaState.manifest;
  if (!m) return null;
  const candidates = [];
  if (typeof gemOrName === 'string') {
    candidates.push(gemOrName);
  } else if (gemOrName && typeof gemOrName === 'object') {
    for (const raw of [gemOrName.id, gemOrName.skill_id, gemOrName.gem_id, gemOrName.name_spec, gemOrName.name]) {
      if (raw) candidates.push(raw);
    }
    if (gemOrName.id) candidates.push(gaPrettifyId(gemOrName.id));
  }
  for (const raw of candidates) {
    const k = gaNorm(raw);
    if (!k) continue;
    const hit = m.supports?.[k] || m.supports?.[gaAltGemId(k)];
    if (hit) {
      const url = resolveGameAssetUrl(hit.icon);
      if (url) return { url, lineage: Boolean(hit.lineage) };
    }
    const strippedTier = k.replace(/\s+(i|ii|iii|iv|v)$/i, '').trim();
    if (strippedTier && strippedTier !== k) {
      const tierHit = m.supports?.[strippedTier] || m.supports?.[`${strippedTier} i`];
      if (tierHit) {
        const url = resolveGameAssetUrl(tierHit.icon);
        if (url) return { url, lineage: Boolean(tierHit.lineage) };
      }
    }
  }
  const compactSupports = gaEnsureCompactMap('compactSupports', 'supports');
  for (const raw of candidates) {
    const ck = gaCompact(raw);
    if (ck && compactSupports.has(ck)) {
      const hit = compactSupports.get(ck);
      const url = resolveGameAssetUrl(hit.icon);
      if (url) return { url, lineage: Boolean(hit.lineage) };
    }
  }
  return null;
}

export function resolveEntityIcon(entity) {
  if (!entity || !gaState.manifest) return null;
  const kind = gaNorm(entity.kind);
  if (kind === 'support') {
    const sup = resolveSupportArt(entity);
    return sup ? { url: sup.url, frame: sup.lineage ? 'support-lineage' : 'support' } : null;
  }
  if (kind === 'gem' || kind === 'skill') {
    const url = resolveSkillIcon(entity);
    if (url) return { url, frame: 'skill' };
    const sup = resolveSupportArt(entity);
    return sup ? { url: sup.url, frame: sup.lineage ? 'support-lineage' : 'support' } : null;
  }
  if (kind === 'unique') {
    const art = resolveItemArt({ title: entity.name, rarity: 'Unique' });
    return art ? { url: art.url, frame: 'unique' } : null;
  }
  if (kind === 'base') {
    const art = resolveItemArt({ baseName: entity.name });
    return art ? { url: art.url, frame: 'base' } : null;
  }
  return null;
}

const SLOT_SILHOUETTE_PATHS = {
  weapon: 'M18.5 3.5l2 2-9.2 9.2 2.2 2.2-1.4 1.4-2.2-2.2-3.4 3.4-2-2 3.4-3.4-2.2-2.2 1.4-1.4 2.2 2.2L18.5 3.5z',
  offhand: 'M12 3l7 3v5.5c0 4.5-3 8.1-7 9.5-4-1.4-7-5-7-9.5V6l7-3z',
  helmet: 'M12 4c-4.4 0-7.5 3.1-7.5 7.5V16l3 2.5h9l3-2.5v-4.5C19.5 7.1 16.4 4 12 4zm-3.5 8h7v1.8h-7V12z',
  body: 'M8 4l-4 3 2 4 2-1v10h8V10l2 1 2-4-4-3-2 2h-4L8 4z',
  gloves: 'M7 11V6.5a1.2 1.2 0 112.4 0V10h1V5.5a1.2 1.2 0 112.4 0V10h1V6.5a1.2 1.2 0 112.4 0V14c0 3.2-2.1 5.5-5.2 5.5S6 17.5 6 14.5V11h1z',
  boots: 'M8 4h5v8l4.5 2.5c.9.5 1.5 1.4 1.5 2.5v2H6.5V12L8 4z',
  amulet: 'M7 4c0 3 2.2 5.5 5 5.5S17 7 17 4h-1.8c0 2-1.4 3.7-3.2 3.7S8.8 6 8.8 4H7zm5 7a4.5 4.5 0 100 9 4.5 4.5 0 000-9z',
  ring: 'M12 5a7 7 0 100 14 7 7 0 000-14zm0 3a4 4 0 110 8 4 4 0 010-8z',
  belt: 'M3 9h18v6H3V9zm6.5 1.5v3h5v-3h-5z',
  flask: 'M9 3h6v2h-1.2v2.7L17.5 13v6.5A1.5 1.5 0 0116 21H8a1.5 1.5 0 01-1.5-1.5V13l3.7-5.3V5H9V3z',
  charm: 'M12 3l2.6 5.2 5.4.8-3.9 3.8.9 5.5L12 15.6 7 18.3l.9-5.5L4 9l5.4-.8L12 3z',
  jewel: 'M12 3l7 6-7 12-7-12 7-6z',
};

export function renderSlotSilhouetteSvg(slotKind = 'weapon') {
  const key = SLOT_SILHOUETTE_PATHS[slotKind] ? slotKind : 'weapon';
  return `<svg class="slot-silhouette" viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="${SLOT_SILHOUETTE_PATHS[key]}"/></svg>`;
}

export function renderGemIconHtml(gem, { isSupport = false, attr = 'neutral', size = 'md', lineage = false } = {}) {
  const cleanAttr = attr === 'str' || attr === 'dex' || attr === 'int' ? attr : 'neutral';
  if (isSupport) {
    const sup = resolveSupportArt(gem);
    const isLin = Boolean(lineage || sup?.lineage);
    if (sup?.url) {
      return `<span class="gem-icon-frame gem-icon-${size} gem-is-support attr-${cleanAttr}${isLin ? ' is-lineage' : ''}" aria-hidden="true"><img class="gem-icon-img" src="${escapeHtml(sup.url)}" alt="" loading="lazy" decoding="async" /></span>`;
    }
    return `<span class="gem-icon-frame gem-icon-${size} gem-is-support gem-icon-fallback attr-${cleanAttr}" aria-hidden="true"><span class="gem-attr-dot attr-${cleanAttr}"></span></span>`;
  }
  const url = resolveSkillIcon(gem);
  if (url) {
    return `<span class="gem-icon-frame gem-icon-${size} attr-${cleanAttr}" aria-hidden="true"><img class="gem-icon-img" src="${escapeHtml(url)}" alt="" loading="lazy" decoding="async" /></span>`;
  }
  return `<span class="gem-icon-frame gem-icon-${size} gem-icon-fallback attr-${cleanAttr}" aria-hidden="true"><span class="gem-attr-dot attr-${cleanAttr}"></span></span>`;
}

export function renderItemThumbHtml({ title = '', baseName = '', rarity = '', slotKind = 'weapon', raw = '', size = 'sm' } = {}) {
  const art = resolveItemArt({ title, baseName, rarity, raw });
  const rar = gaNorm(rarity) || 'normal';
  if (art?.url) {
    return `<span class="item-thumb item-thumb-${size} rarity-${escapeHtml(rar)}" aria-hidden="true"><img class="item-thumb-img" src="${escapeHtml(art.url)}" alt="" loading="lazy" decoding="async" /></span>`;
  }
  return `<span class="item-thumb item-thumb-${size} item-thumb-fallback rarity-${escapeHtml(rar)}" aria-hidden="true">${renderSlotSilhouetteSvg(slotKind)}</span>`;
}

const ASC_INDEX_BY_ID = new Map([
  ['1', 1], ['2', 2], ['3', 3],
]);

function gaPortraitFrameKey(className, ascendancyId) {
  const cls = String(className || '').trim();
  if (!cls) return null;
  const asc = String(ascendancyId || '').trim();
  const suffix = asc.match(/(\d+)$/)?.[1];
  const idx = suffix && ASC_INDEX_BY_ID.has(suffix) ? ASC_INDEX_BY_ID.get(suffix) : 0;
  return {
    atlas: `background-${cls.toLowerCase()}`,
    frameKey: `class${cls}:Class${idx}`,
    fallbackKey: `class${cls}:Class0`,
  };
}

export async function loadClassPortraitDataUrl(className, ascendancyId = '', {
  mode = 'live',
  bootstrap = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
} = {}) {
  const spec = gaPortraitFrameKey(className, ascendancyId);
  if (!spec || typeof document === 'undefined' || typeof Image === 'undefined') return null;
  const cacheKey = `${spec.atlas}|${spec.frameKey}`;
  if (gaPortraitCache.has(cacheKey)) return gaPortraitCache.get(cacheKey);
  if (gaPortraitInflight.has(cacheKey)) return gaPortraitInflight.get(cacheKey);

  const task = (async () => {
    try {
      const renderCrop = (img, rect) => {
        const size = 64;
        const canvas = document.createElement('canvas');
        canvas.width = size;
        canvas.height = size;
        const ctx = canvas.getContext('2d');
        if (!ctx) return null;
        const cropW = Math.min(rect.w, rect.h);
        const sx = rect.x + Math.round((rect.w - cropW) * 0.5);
        const sy = rect.y + Math.round((rect.h - cropW) * 0.25);
        ctx.drawImage(img, sx, sy, cropW, cropW, 0, 0, size, size);
        return canvas.toDataURL('image/webp', 0.88);
      };

      const shared = gaSharedSpriteGetter?.(spec.atlas, spec.frameKey)
        || gaSharedSpriteGetter?.(spec.atlas, spec.fallbackKey);
      if (shared?.image) {
        const dataUrl = renderCrop(shared.image, shared);
        if (dataUrl) {
          gaPortraitCache.set(cacheKey, dataUrl);
          return dataUrl;
        }
      }

      let manifest = null;
      let imgSrc = null;
      if (mode === 'offline') {
        manifest = bootstrap?.tree_assets?.manifests?.[spec.atlas] || null;
        imgSrc = bootstrap?.tree_assets?.images?.[spec.atlas] || null;
      } else if (fetchFn) {
        const res = await fetchFn(appendAssetRevision(`/tree-assets/${spec.atlas}.json`));
        if (res.ok) manifest = await res.json();
        imgSrc = appendAssetRevision(`/tree-assets/${spec.atlas}.webp`);
      }
      const frames = manifest?.frames || {};
      const rect = frames[spec.frameKey]?.frame || frames[spec.fallbackKey]?.frame;
      if (!rect || !imgSrc) return null;

      const img = await new Promise((resolve, reject) => {
        const el = new Image();
        el.onload = () => resolve(el);
        el.onerror = reject;
        el.src = imgSrc;
      });
      const dataUrl = renderCrop(img, rect);
      if (dataUrl) gaPortraitCache.set(cacheKey, dataUrl);
      return dataUrl;
    } catch {
      return null;
    } finally {
      gaPortraitInflight.delete(cacheKey);
    }
  })();

  gaPortraitInflight.set(cacheKey, task);
  return task;
}
