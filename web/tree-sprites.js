import { NODE_COLORS, worldToScreen } from './core.js';
import {
  drawAtlasRect,
  drawCircularClippedSprite,
  strokeCircleRing,
} from './tree-render-passes.js';
import {
  computeMainCircleAngle,
  createAtlasRegistry,
  filterVisibleAscendancyPlates,
  resolveNodeFrameKey,
  resolveNodeIconPath,
  resolveNodeSpriteDimensions,
  resolveSkillSpriteLookupKeys,
} from './tree-sprite-spec.js';

const BACKDROP_BASE = '#0c0d0e';

function yieldSpriteWork() {
  if (typeof globalThis.scheduler?.yield === 'function') return globalThis.scheduler.yield();
  return new Promise((resolve) => setTimeout(resolve, 0));
}

export function createTreeSpriteStore({
  isOffline = false,
  offlineAssets = null,
  baseUrl = '/tree-assets',
  onAssetReady = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
  ImageCtor,
} = {}) {
  const skillSpriteCache = new Map();
  const maskedAtlases = new Map();
  const plateTileCache = new Map();
  const maskQueue = [];
  let maskDraining = false;
  let spritesVersion = 0;
  let bgPattern = null;
  let bgPatternSource = null;
  let bgPatternDpr = 0;
  let bgTileW = 0;
  let bgTileH = 0;

  function buildMaskedAtlas(entry) {
    if (typeof document === 'undefined' || !entry?.image || !entry?.frames) return null;
    const w = entry.image.width || entry.image.naturalWidth || 0;
    const h = entry.image.height || entry.image.naturalHeight || 0;
    if (w <= 0 || h <= 0) return null;
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const mctx = canvas.getContext('2d');
    if (!mctx) return null;
    mctx.drawImage(entry.image, 0, 0);
    mctx.beginPath();
    for (const key of Object.keys(entry.frames)) {
      const f = entry.frames[key]?.frame;
      if (!f || f.w <= 0 || f.h <= 0) continue;
      const cx = f.x + f.w * 0.5;
      const cy = f.y + f.h * 0.5;
      const r = Math.min(f.w, f.h) * 0.5;
      mctx.moveTo(cx + r, cy);
      mctx.arc(cx, cy, r, 0, Math.PI * 2);
    }
    mctx.globalCompositeOperation = 'destination-in';
    mctx.fill();
    mctx.globalCompositeOperation = 'destination-over';
    mctx.fillStyle = '#121415';
    mctx.fill();
    mctx.globalCompositeOperation = 'source-over';
    return canvas;
  }

  async function drainMaskQueue() {
    if (maskDraining) return;
    maskDraining = true;
    try {
      while (maskQueue.length > 0) {
        await yieldSpriteWork();
        const name = maskQueue.shift();
        const entry = atlases.get(name);
        if (!entry?.ready || maskedAtlases.has(name)) continue;
        const masked = buildMaskedAtlas(entry);
        if (masked) {
          maskedAtlases.set(name, masked);
          spritesVersion += 1;
          if (typeof onAssetReady === 'function') onAssetReady();
        }
      }
    } finally {
      maskDraining = false;
    }
  }

  function getClippedPlateTile(sprite, tileSize) {
    if (typeof document === 'undefined' || !sprite?.image) return null;
    const key = `${sprite.cacheKey}:${tileSize}`;
    if (plateTileCache.has(key)) return plateTileCache.get(key);
    const tile = document.createElement('canvas');
    tile.width = tileSize;
    tile.height = tileSize;
    const tctx = tile.getContext('2d');
    if (!tctx) return null;
    const r = tileSize * 0.5;
    tctx.beginPath();
    tctx.arc(r, r, r, 0, Math.PI * 2);
    tctx.clip();
    tctx.fillStyle = '#121415';
    tctx.fillRect(0, 0, tileSize, tileSize);
    tctx.drawImage(sprite.image, sprite.x, sprite.y, sprite.w, sprite.h, 0, 0, tileSize, tileSize);
    if (plateTileCache.size > 48) plateTileCache.clear();
    plateTileCache.set(key, tile);
    return tile;
  }

  const { atlases, ensureForGeometry, requestAtlas, clear: clearRegistry } = createAtlasRegistry({
    isOffline,
    offlineAssets,
    baseUrl,
    fetchFn,
    ImageCtor,
    onReady: (name) => {
      if (name === 'skills' || name === 'skills-disabled') {
        skillSpriteCache.clear();
        if (typeof document !== 'undefined') {
          if (!maskQueue.includes(name)) maskQueue.push(name);
          drainMaskQueue();
        }
      }
      spritesVersion += 1;
      if (typeof onAssetReady === 'function') onAssetReady();
    },
  });

  function getSprite(atlasName, frameKey) {
    if (!atlasName || !frameKey) return null;
    const entry = atlases.get(atlasName);
    if (!entry?.ready || !entry.image || !entry.frames) return null;
    const cached = entry.spriteCache.get(frameKey);
    if (cached !== undefined) return cached;
    const rect = entry.frames[frameKey]?.frame;
    if (!rect) {
      entry.spriteCache.set(frameKey, null);
      return null;
    }
    const sprite = {
      image: entry.image,
      atlasName,
      x: rect.x,
      y: rect.y,
      w: rect.w,
      h: rect.h,
      cacheKey: `${atlasName}\0${frameKey}`,
    };
    entry.spriteCache.set(frameKey, sprite);
    return sprite;
  }

  function getSkillSprite(node, iconPath, isActive) {
    if (!iconPath) return null;
    const kind = node?.kind;
    const group =
      kind === 'keystone'
        ? 'k'
        : kind === 'notable' || kind === 'variant' || kind === 'choice' || kind === 'choice_option'
          ? 'n'
          : 's';
    const cacheKey = `${group}:${isActive ? 1 : 0}:${iconPath}`;
    const cached = skillSpriteCache.get(cacheKey);
    if (cached !== undefined) return cached;

    const primaryAtlas = isActive ? 'skills' : 'skills-disabled';
    let found = null;
    for (const key of resolveSkillSpriteLookupKeys(node, iconPath, isActive)) {
      const sprite = getSprite(primaryAtlas, key);
      if (sprite) {
        found = sprite;
        break;
      }
    }
    if (!found && !isActive) {
      for (const key of resolveSkillSpriteLookupKeys(node, iconPath, true)) {
        const sprite = getSprite('skills', key);
        if (sprite) {
          found = sprite;
          break;
        }
      }
    }
    if (atlases.get('skills')?.ready && atlases.get('skills-disabled')?.ready) {
      skillSpriteCache.set(cacheKey, found);
    }
    return found;
  }

  function getMasterySprite(imagePath, isActive) {
    if (!imagePath) return null;
    const atlas = isActive ? 'mastery-effect-active' : 'mastery-effect-disabled';
    const prefix = isActive ? 'masteryEffectActive' : 'masteryEffectDisabled';
    return (
      getSprite(atlas, `${prefix}:${imagePath}`) ||
      getSprite('skills', `notableActive:${imagePath}`) ||
      getSprite('skills', `normalActive:${imagePath}`)
    );
  }

  function hasCoreReady() {
    return Boolean(atlases.get('frame')?.ready && atlases.get('skills')?.ready && atlases.get('skills-disabled')?.ready);
  }

  function getBackdropPattern(ctx, tile, dpr) {
    if (bgPattern && bgPatternSource === tile.image && bgPatternDpr === dpr) return bgPattern;
    if (typeof document === 'undefined') return null;
    const tileCanvas = document.createElement('canvas');
    tileCanvas.width = Math.max(1, Math.round(tile.w * dpr));
    tileCanvas.height = Math.max(1, Math.round(tile.h * dpr));
    const tctx = tileCanvas.getContext('2d', { alpha: false });
    if (!tctx) return null;
    tctx.fillStyle = BACKDROP_BASE;
    tctx.fillRect(0, 0, tileCanvas.width, tileCanvas.height);
    tctx.globalAlpha = 0.72;
    tctx.drawImage(tile.image, tile.x, tile.y, tile.w, tile.h, 0, 0, tileCanvas.width, tileCanvas.height);
    tctx.globalCompositeOperation = 'saturation';
    tctx.fillRect(0, 0, tileCanvas.width, tileCanvas.height);
    bgPattern = ctx.createPattern(tileCanvas, 'repeat');
    bgPatternSource = tile.image;
    bgPatternDpr = dpr;
    bgTileW = tileCanvas.width;
    bgTileH = tileCanvas.height;
    return bgPattern;
  }

  function drawBackdrop(ctx, cam, dpr, geometry, startNode, precomputedAscPlates = null) {
    const { viewW, viewH, scale } = cam;
    const tile = getSprite('background', 'background:Background2');
    const pattern = tile ? getBackdropPattern(ctx, tile, dpr) : null;
    if (pattern) {
      const ox = Math.round((((-cam.x * scale * dpr) % bgTileW) + bgTileW) % bgTileW);
      const oy = Math.round((((-cam.y * scale * dpr) % bgTileH) + bgTileH) % bgTileH);
      ctx.save();
      ctx.setTransform(1, 0, 0, 1, ox - bgTileW, oy - bgTileH);
      ctx.fillStyle = pattern;
      ctx.fillRect(0, 0, viewW * dpr + bgTileW * 2, viewH * dpr + bgTileH * 2);
      ctx.restore();
    } else {
      ctx.fillStyle = BACKDROP_BASE;
      ctx.fillRect(0, 0, viewW, viewH);
    }

    const backgrounds = geometry?.backgrounds;
    if (!backgrounds) return;
    const center = backgrounds.center;
    const pos = center ? worldToScreen(center.x, center.y, cam) : null;
    const reach = center ? Math.max(center.width * 0.98, Math.hypot(center.wheel_width, center.wheel_height)) * scale : 0;
    if (center && pos.x + reach > 0 && pos.x - reach < viewW && pos.y + reach > 0 && pos.y - reach < viewH) {
      const portrait = getSprite(center.atlas, center.frame_key);
      if (portrait) {
        const r = center.width * scale * 0.98;
        const tile = getClippedPlateTile(portrait, 768);
        if (tile) ctx.drawImage(tile, pos.x - r, pos.y - r, r * 2, r * 2);
        else drawCircularClippedSprite(ctx, portrait, pos.x, pos.y, r);
      }
      const activeWheel = getSprite('group-background', 'startNode:MainCircleActive');
      if (activeWheel && startNode) {
        ctx.save();
        ctx.translate(pos.x, pos.y);
        ctx.rotate(computeMainCircleAngle(startNode, center.x, center.y));
        drawAtlasRect(ctx, activeWheel, 0, 0, center.wheel_width * scale, center.wheel_height * scale);
        ctx.restore();
      }
      const mainWheel = getSprite('group-background', 'startNode:MainCircle');
      if (mainWheel) drawAtlasRect(ctx, mainWheel, pos.x, pos.y, center.wheel_width * scale, center.wheel_height * scale);
    }

    const plates = precomputedAscPlates || filterVisibleAscendancyPlates(backgrounds.ascendancies, geometry.ascendancy);
    for (let i = 0; i < plates.length; i += 1) {
      const plate = plates[i];
      const px = (plate.x - cam.x) * scale + viewW / 2;
      const py = (plate.y - cam.y) * scale + viewH / 2;
      const halfW = plate.width * scale;
      const halfH = plate.height * scale;
      if (px + halfW < -60 || px - halfW > viewW + 60 || py + halfH < -60 || py - halfH > viewH + 60) continue;
      const sprite = getSprite(plate.atlas, plate.frame_key);
      if (!sprite) {
        if (!isOffline) requestAtlas(plate.atlas);
        continue;
      }
      const r = halfW * 0.98;
      const tile = getClippedPlateTile(sprite, 512);
      ctx.save();
      ctx.globalAlpha = geometry.ascendancy && plate.ascendancy_id === geometry.ascendancy ? 0.96 : 0.48;
      if (tile) ctx.drawImage(tile, px - r, py - r, r * 2, r * 2);
      else drawCircularClippedSprite(ctx, sprite, px, py, r);
      ctx.restore();
    }
  }

  function drawDecorations(ctx, cam, geometry, allocatedGroupIds, tl, br, precomputedDecorations = null) {
    const decorations = precomputedDecorations || geometry?.decorations;
    if (!Array.isArray(decorations) || decorations.length === 0) return;
    const isOracleAsc = geometry.ascendancy === 'Druid1';
    const margin = 420;
    const halfSize = 340 * cam.scale;
    const halfW = cam.viewW / 2;
    const halfH = cam.viewH / 2;

    for (let i = 0; i < decorations.length; i += 1) {
      const dec = decorations[i];
      if (!precomputedDecorations && dec.unlock_ascendancy === 'Druid1' && !isOracleAsc) continue;
      if (dec.x < tl.x - margin || dec.x > br.x + margin || dec.y < tl.y - margin || dec.y > br.y + margin) continue;
      const active = dec.group_id != null && allocatedGroupIds.has(dec.group_id);
      const sprite = getMasterySprite(dec.image, active);
      if (!sprite) continue;
      ctx.globalAlpha = active ? 0.85 : 0.28;
      drawAtlasRect(ctx, sprite, (dec.x - cam.x) * cam.scale + halfW, (dec.y - cam.y) * cam.scale + halfH, halfSize, halfSize);
    }
    ctx.globalAlpha = 1;
  }

  function drawSpriteNode(ctx, node, sx, sy, scale, alloc, options = {}) {
    if (!hasCoreReady()) return false;
    const { isHovered = false, isSelected = false, isSearchMatch = false, canAllocate = false, activeAscendancy = '', dims: providedDims = null } = options;
    const dims = providedDims || resolveNodeSpriteDimensions(node);
    const frameR = Math.max(3.8, dims.frameRadius * scale);
    const iconR = dims.iconRadius > 0 ? Math.max(2.6, dims.iconRadius * scale) : 0;

    if (node.kind === 'class_start') {
      ctx.beginPath();
      ctx.arc(sx, sy, frameR * 0.82, 0, Math.PI * 2);
      ctx.fillStyle = 'rgba(226, 188, 103, 0.14)';
      ctx.fill();
      ctx.lineWidth = Math.max(1.8, frameR * 0.14);
      ctx.strokeStyle = isHovered || isSelected ? NODE_COLORS.searchPulse : NODE_COLORS.set0;
      ctx.stroke();
      return true;
    }

    const resolved = resolveNodeSprites(node, alloc, { isHovered, canAllocate });
    if (!resolved) return false;
    const { frameSprite, iconSprite, jewelSprite } = resolved;

    const dimmedOracle = node.is_oracle && activeAscendancy !== 'Druid1' && !alloc.allocated;
    if (dimmedOracle) ctx.globalAlpha = 0.42;
    if (iconSprite && iconR > 0) {
      const masked = maskedAtlases.get(iconSprite.atlasName);
      if (masked) {
        ctx.drawImage(masked, iconSprite.x, iconSprite.y, iconSprite.w, iconSprite.h, sx - iconR, sy - iconR, iconR * 2, iconR * 2);
      } else {
        drawCircularClippedSprite(ctx, iconSprite, sx, sy, iconR);
      }
    }
    if (jewelSprite) drawAtlasRect(ctx, jewelSprite, sx, sy, frameR * 0.72, frameR * 0.72);
    if (frameSprite) drawAtlasRect(ctx, frameSprite, sx, sy, frameR, frameR);
    if (alloc.allocated && (alloc.set === 1 || alloc.set === 2 || alloc.set === 3)) {
      strokeCircleRing(ctx, sx, sy, frameR * 0.94, alloc.color, Math.max(2.2, frameR * 0.16));
    }
    if (dimmedOracle) ctx.globalAlpha = 1;
    if (alloc.isAnointed || alloc.diffState || alloc.previewState || isHovered || isSelected) {
      if (alloc.isAnointed) strokeCircleRing(ctx, sx, sy, frameR * 1.18, NODE_COLORS.anointed, Math.max(2, frameR * 0.14));
      if (alloc.diffState || alloc.previewState) {
        strokeCircleRing(ctx, sx, sy, frameR * 1.14, alloc.color, 2.2, Boolean(alloc.previewState));
      }
      if (isHovered || isSelected) {
        strokeCircleRing(ctx, sx, sy, frameR * 1.24, isSelected ? '#eef0f1' : 'rgba(239, 242, 243, 0.72)', 2);
      }
    }
    return true;
  }

  function resolveNodeSprites(node, alloc, { isHovered = false, canAllocate = false } = {}) {
    if (!hasCoreReady()) return null;
    const visualState = alloc.allocated ? 'alloc' : canAllocate || isHovered ? 'path' : 'unalloc';
    const frameSprite = getSprite('frame', resolveNodeFrameKey(node, visualState));
    const iconPath = resolveNodeIconPath(node, alloc);
    const iconSprite = iconPath ? getSkillSprite(node, iconPath, alloc.allocated || isHovered) : null;
    if (!frameSprite && !iconSprite) return null;
    const jewelSprite =
      node.kind === 'jewel' && alloc.allocated && alloc.socketedJewelKey
        ? getSprite('jewel', node.ascendancy_id ? 'jewel:JewelSocketActivePrismaticAlt' : 'jewel:JewelSocketActivePrismatic')
        : null;
    return { frameSprite, iconSprite, jewelSprite };
  }

  function clear() {
    clearRegistry();
    skillSpriteCache.clear();
    maskedAtlases.clear();
    plateTileCache.clear();
    maskQueue.length = 0;
    bgPattern = null;
    bgPatternSource = null;
    spritesVersion += 1;
  }

  return {
    ensureForGeometry,
    hasCoreReady,
    getVersion() {
      return spritesVersion;
    },
    getMaskedAtlas(atlasName) {
      return maskedAtlases.get(atlasName) || null;
    },
    resolveNodeSprites,
    clear,
    getSprite,
    getSkillSprite,
    drawBackdrop,
    drawDecorations,
    drawSpriteNode,
  };
}
