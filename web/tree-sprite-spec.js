import { getActiveClientLogger } from './client_log.js';
import { appendAssetRevision } from './hot_reload.js';

export const CORE_SPRITE_ATLASES = [
  'background',
  'group-background',
  'frame',
  'skills',
  'skills-disabled',
  'mastery-effect-active',
  'mastery-effect-disabled',
  'jewel',
];

const SECONDARY_CORE_ATLASES = new Set([
  'group-background',
  'mastery-effect-active',
  'mastery-effect-disabled',
]);

export const ATTRIBUTE_ICON_PATHS = {
  str: 'Art/2DArt/SkillIcons/passives/plusstrength.png',
  dex: 'Art/2DArt/SkillIcons/passives/plusdexterity.png',
  int: 'Art/2DArt/SkillIcons/passives/plusintelligence.png',
};

const DIMS_SMALL = Object.freeze({ iconRadius: 37, frameRadius: 54 });
const DIMS_CLASS_START = Object.freeze({ iconRadius: 0, frameRadius: 48 });
const DIMS_ASC_START = Object.freeze({ iconRadius: 0, frameRadius: 50 });
const DIMS_KEYSTONE = Object.freeze({ iconRadius: 82, frameRadius: 120 });
const DIMS_JEWEL_ASC = Object.freeze({ iconRadius: 0, frameRadius: 80 });
const DIMS_JEWEL = Object.freeze({ iconRadius: 0, frameRadius: 76 });
const DIMS_ASC_SMALL = Object.freeze({ iconRadius: 37, frameRadius: 80 });
const DIMS_ASC_NOTABLE = Object.freeze({ iconRadius: 54, frameRadius: 100 });
const DIMS_NOTABLE = Object.freeze({ iconRadius: 54, frameRadius: 80 });

export function resolveNodeSpriteDimensions(node) {
  if (!node) return DIMS_SMALL;
  if (node.kind === 'class_start') return DIMS_CLASS_START;
  if (node.kind === 'asc_start') return DIMS_ASC_START;
  if (node.kind === 'keystone') return DIMS_KEYSTONE;
  if (node.kind === 'jewel') return node.ascendancy_id ? DIMS_JEWEL_ASC : DIMS_JEWEL;
  if (node.ascendancy_id) {
    return node.kind === 'small' || node.kind === 'attribute' ? DIMS_ASC_SMALL : DIMS_ASC_NOTABLE;
  }
  if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
    return DIMS_NOTABLE;
  }
  return DIMS_SMALL;
}

export function resolveNodeFrameKey(node, visualState = 'unalloc') {
  if (!node) return 'frame:PSSkillFrame';
  const suffix =
    visualState === 'alloc'
      ? 'Allocated'
      : visualState === 'path'
        ? 'CanAllocate'
        : 'Unallocated';

  if (node.kind === 'class_start') return null;
  if (node.kind === 'asc_start') return 'frame:AscendancyStartNode';
  if (node.kind === 'keystone') return `frame:KeystoneFrame${suffix}`;
  if (node.kind === 'jewel') {
    if (node.ascendancy_id) {
      if (visualState === 'alloc') return 'frame:JewelSocketAltActive';
      if (visualState === 'path') return 'frame:JewelSocketAltCanAllocate';
      return 'frame:JewelSocketAltNormal';
    }
    return `frame:JewelFrame${suffix}`;
  }
  if (node.ascendancy_id) {
    if (node.kind === 'choice' || node.kind === 'variant') {
      return `frame:AscendancyFrameMultichoice${suffix}`;
    }
    if (node.kind === 'notable' || node.kind === 'choice_option') {
      return `frame:AscendancyFrameNotable${suffix}`;
    }
    return `frame:AscendancyFrameNormal${suffix}`;
  }
  if (node.is_blighted) {
    return `frame:BlightedNotableFrame${suffix}`;
  }
  if (node.is_oracle) {
    if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
      return `frame:OracleFrameNotable${suffix}`;
    }
    return `frame:OracleFrame${suffix}`;
  }
  if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
    return `frame:NotableFrame${suffix}`;
  }
  if (visualState === 'alloc') return 'frame:PSSkillFrameActive';
  if (visualState === 'path') return 'frame:PSSkillFrameHighlighted';
  return 'frame:PSSkillFrame';
}

export function resolveNodeIconPath(node, allocInfo = null) {
  if (!node) return null;
  if (node.kind === 'attribute' && allocInfo?.attributeChoice) {
    const attrIcon = ATTRIBUTE_ICON_PATHS[allocInfo.attributeChoice];
    if (attrIcon) return attrIcon;
  }
  if (
    node.kind === 'variant' &&
    allocInfo?.variantEffectId != null &&
    Array.isArray(node.variant_effects)
  ) {
    const matched = node.variant_effects.find(
      (eff) => Number(eff.effect_id) === Number(allocInfo.variantEffectId) && eff.icon
    );
    if (matched) return matched.icon;
  }
  return node.icon || null;
}

export function resolveSkillSpriteLookupKeys(node, iconPath, isActive = false) {
  if (!iconPath) return [];
  const state = isActive ? 'Active' : 'Inactive';
  if (node?.kind === 'keystone') {
    return [`keystone${state}:${iconPath}`, `notable${state}:${iconPath}`, `normal${state}:${iconPath}`];
  }
  if (
    node?.kind === 'notable' ||
    node?.kind === 'variant' ||
    node?.kind === 'choice' ||
    node?.kind === 'choice_option'
  ) {
    return [`notable${state}:${iconPath}`, `normal${state}:${iconPath}`, `keystone${state}:${iconPath}`];
  }
  return [`normal${state}:${iconPath}`, `notable${state}:${iconPath}`, `keystone${state}:${iconPath}`];
}

export function computeMainCircleAngle(startNode, centerX = 0, centerY = 0) {
  if (!startNode || !Number.isFinite(startNode.x) || !Number.isFinite(startNode.y)) {
    return 0;
  }
  return Math.PI / 2 + Math.atan2(startNode.y - centerY, startNode.x - centerX);
}

export function filterVisibleAscendancyPlates(plates, activeAscendancyId = '') {
  if (!Array.isArray(plates)) return [];
  const active = activeAscendancyId || '';
  return plates.filter((plate) => {
    if (!plate) return false;
    if (plate.replaced_by && plate.replaced_by === active) return false;
    if (plate.replaces && plate.ascendancy_id !== active) return false;
    return true;
  });
}

export function splitRequiredAtlasNames(geometry, { isOffline = false, offlineAssets = null } = {}) {
  const prioritySet = new Set(CORE_SPRITE_ATLASES);
  const centerAtlas = geometry?.backgrounds?.center?.atlas;
  if (centerAtlas) prioritySet.add(centerAtlas);

  const deferredSet = new Set();
  if (isOffline && offlineAssets?.manifests) {
    for (const key of Object.keys(offlineAssets.manifests)) {
      prioritySet.add(key);
    }
  } else if (!isOffline && Array.isArray(geometry?.backgrounds?.ascendancies)) {
    for (const plate of geometry.backgrounds.ascendancies) {
      if (plate?.atlas && !prioritySet.has(plate.atlas)) {
        deferredSet.add(plate.atlas);
      }
    }
  }
  return {
    priority: Array.from(prioritySet),
    deferred: Array.from(deferredSet),
  };
}

export function createAtlasRegistry({
  isOffline = false,
  offlineAssets = null,
  baseUrl = '/tree-assets',
  onReady = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
  ImageCtor,
} = {}) {
  const hasCustomImageCtor = ImageCtor !== undefined;
  const ResolvedImageCtor = hasCustomImageCtor ? ImageCtor : globalThis.Image;
  const canUseImageBitmap = !hasCustomImageCtor && typeof globalThis.createImageBitmap === 'function';

  const atlases = new Map();
  const pendingPriority = new Set();
  const deferredQueue = new Set();
  const readyBatch = [];
  let readyFlushQueued = false;

  function flushReadyNotifications() {
    readyFlushQueued = false;
    const names = readyBatch.splice(0, readyBatch.length);
    if (names.length > 0 && typeof onReady === 'function') {
      for (const name of names) onReady(name);
    }
  }

  function flushDeferredIfReady() {
    if (pendingPriority.size > 0 || deferredQueue.size === 0) return;
    const batch = Array.from(deferredQueue);
    deferredQueue.clear();
    for (const name of batch) ensureAtlas(name, false);
  }

  function markSettled(name, isPriority, didBecomeReady) {
    if (isPriority) pendingPriority.delete(name);
    if (didBecomeReady && typeof onReady === 'function') {
      readyBatch.push(name);
      if (!readyFlushQueued) {
        readyFlushQueued = true;
        queueMicrotask(flushReadyNotifications);
      }
    }
    flushDeferredIfReady();
  }

  function finalizeEntry(name, entry, isPriority) {
    if (!entry.frames || !entry.image || entry.ready) return;
    entry.ready = true;
    markSettled(name, isPriority, true);
  }

  function loadImageViaElement(name, entry, url, isPriority) {
    if (!ResolvedImageCtor) {
      entry.failed = true;
      markSettled(name, isPriority, false);
      return;
    }
    const img = new ResolvedImageCtor();
    img.decoding = 'async';
    img.onload = () => {
      entry.image = img;
      finalizeEntry(name, entry, isPriority);
    };
    img.onerror = () => {
      entry.failed = true;
      getActiveClientLogger()?.reportSpriteError({ atlas: name, url, reason: 'image load failed' });
      markSettled(name, isPriority, false);
    };
    img.src = url;
  }

  function ensureAtlas(name, isPriority = true) {
    if (!name || atlases.has(name)) return;
    const entry = { frames: null, image: null, ready: false, failed: false, spriteCache: new Map() };
    atlases.set(name, entry);
    if (isPriority) pendingPriority.add(name);

    if (offlineAssets?.manifests?.[name] && offlineAssets?.images?.[name]) {
      entry.frames = offlineAssets.manifests[name].frames || {};
      loadImageViaElement(name, entry, offlineAssets.images[name], isPriority);
      return;
    }
    if (isOffline || !fetchFn) {
      entry.failed = true;
      markSettled(name, isPriority, false);
      return;
    }

    const encoded = encodeURIComponent(name);
    const jsonUrl = appendAssetRevision(`${baseUrl}/${encoded}.json`);
    const webpUrl = appendAssetRevision(`${baseUrl}/${encoded}.webp`);
    const manifestPromise = fetchFn(jsonUrl, { headers: { Accept: 'application/json' } })
      .then((res) => (res.ok ? res.json() : null))
      .catch(() => null);

    if (canUseImageBitmap) {
      const bitmapPromise = fetchFn(webpUrl)
        .then((res) => (res.ok ? res.blob() : null))
        .then((blob) => (blob ? globalThis.createImageBitmap(blob) : null))
        .catch(() => null);
      Promise.all([manifestPromise, bitmapPromise]).then(([manifest, bitmap]) => {
        if (!manifest?.frames) {
          entry.failed = true;
          getActiveClientLogger()?.reportSpriteError({ atlas: name, url: jsonUrl, reason: 'manifest missing' });
          markSettled(name, isPriority, false);
          return;
        }
        entry.frames = manifest.frames;
        if (bitmap) {
          entry.image = bitmap;
          finalizeEntry(name, entry, isPriority);
        } else {
          loadImageViaElement(name, entry, webpUrl, isPriority);
        }
      });
      return;
    }

    manifestPromise.then((manifest) => {
      if (!manifest?.frames) {
        entry.failed = true;
        getActiveClientLogger()?.reportSpriteError({ atlas: name, url: jsonUrl, reason: 'manifest missing' });
        markSettled(name, isPriority, false);
        return;
      }
      entry.frames = manifest.frames;
      finalizeEntry(name, entry, isPriority);
    });
    loadImageViaElement(name, entry, webpUrl, isPriority);
  }

  function requestAtlas(name) {
    if (!name || atlases.has(name)) return;
    ensureAtlas(name, false);
  }

  function clear() {
    for (const entry of atlases.values()) {
      if (typeof entry.image?.close === 'function') {
        try { entry.image.close(); } catch {}
      }
    }
    atlases.clear();
    pendingPriority.clear();
    deferredQueue.clear();
    readyBatch.length = 0;
  }

  function ensureForGeometry(geometry) {
    const { priority } = splitRequiredAtlasNames(geometry, { isOffline, offlineAssets });
    for (const name of priority) {
      if (!isOffline && SECONDARY_CORE_ATLASES.has(name)) {
        if (!atlases.has(name)) deferredQueue.add(name);
      } else {
        deferredQueue.delete(name);
        ensureAtlas(name, true);
      }
    }
    flushDeferredIfReady();
  }

  return { atlases, ensureForGeometry, requestAtlas, clear };
}
