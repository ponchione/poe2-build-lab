import { NODE_COLORS, getNodeVisualSpec, worldToScreen } from './core.js';
import {
  computeMainCircleAngle,
  createAtlasRegistry,
  filterVisibleAscendancyPlates,
  resolveNodeFrameKey,
  resolveNodeIconPath,
  resolveNodeSpriteDimensions,
  resolveSkillSpriteLookupKeys,
} from './tree-sprite-spec.js';

function drawAtlasRect(ctx, sprite, cx, cy, halfW, halfH) {
  ctx.drawImage(sprite.image, sprite.x, sprite.y, sprite.w, sprite.h, cx - halfW, cy - halfH, halfW * 2, halfH * 2);
}

function drawCircularClippedSprite(ctx, sprite, cx, cy, radius) {
  ctx.save();
  ctx.beginPath();
  ctx.arc(cx, cy, radius, 0, Math.PI * 2);
  ctx.clip();
  ctx.fillStyle = '#0b1019';
  ctx.fillRect(cx - radius, cy - radius, radius * 2, radius * 2);
  ctx.drawImage(sprite.image, sprite.x, sprite.y, sprite.w, sprite.h, cx - radius, cy - radius, radius * 2, radius * 2);
  ctx.restore();
}

function strokeCircleRing(ctx, sx, sy, radius, color, lineWidth, dashed = false) {
  ctx.beginPath();
  ctx.arc(sx, sy, radius, 0, Math.PI * 2);
  ctx.strokeStyle = color;
  ctx.lineWidth = lineWidth;
  if (dashed) ctx.setLineDash([4, 3]);
  ctx.stroke();
  if (dashed) ctx.setLineDash([]);
}

export function drawVectorFallbackNode(ctx, node, sx, sy, r, alloc, { isHovered = false, isSelected = false } = {}) {
  if (alloc.isAnointed) strokeCircleRing(ctx, sx, sy, r * 1.5, NODE_COLORS.anointed, Math.max(2, r * 0.25));
  if (alloc.diffState || alloc.previewState) {
    strokeCircleRing(ctx, sx, sy, r * 1.45, alloc.color, 2, Boolean(alloc.previewState));
  }
  if (isHovered || isSelected) {
    strokeCircleRing(ctx, sx, sy, r * 1.65, isSelected ? '#eef2f8' : 'rgba(238, 242, 248, 0.68)', 1.8);
  }

  const fill = alloc.allocated
    ? '#1c2638'
    : node.kind === 'keystone' || node.kind === 'notable'
      ? '#141c2b'
      : NODE_COLORS.unallocatedFill;
  const stroke = alloc.allocated || alloc.diffState || alloc.previewState ? alloc.color : NODE_COLORS.unallocatedStroke;

  ctx.beginPath();
  const shape = getNodeVisualSpec(node.kind).shape;
  if (shape === 'diamond' || shape === 'diamond_small' || shape === 'socket') {
    ctx.moveTo(sx, sy - r);
    ctx.lineTo(sx + r, sy);
    ctx.lineTo(sx, sy + r);
    ctx.lineTo(sx - r, sy);
    ctx.closePath();
  } else if (shape === 'octagon' || shape === 'prism' || shape === 'crest' || shape === 'asc_crest' || shape === 'hex') {
    const sides = shape === 'asc_crest' || shape === 'hex' ? 6 : 8;
    for (let i = 0; i < sides; i += 1) {
      const a = (i * Math.PI * 2) / sides - Math.PI / sides;
      if (i === 0) ctx.moveTo(sx + Math.cos(a) * r, sy + Math.sin(a) * r);
      else ctx.lineTo(sx + Math.cos(a) * r, sy + Math.sin(a) * r);
    }
    ctx.closePath();
  } else if (shape === 'star') {
    for (let i = 0; i < 10; i += 1) {
      const a = (i * Math.PI) / 5 - Math.PI / 2;
      const rad = i % 2 === 0 ? r : r * 0.56;
      if (i === 0) ctx.moveTo(sx + Math.cos(a) * rad, sy + Math.sin(a) * rad);
      else ctx.lineTo(sx + Math.cos(a) * rad, sy + Math.sin(a) * rad);
    }
    ctx.closePath();
  } else {
    ctx.arc(sx, sy, r, 0, Math.PI * 2);
  }
  ctx.fillStyle = fill;
  ctx.fill();
  ctx.lineWidth = alloc.allocated ? Math.max(2, r * 0.24) : Math.max(1.2, r * 0.14);
  ctx.strokeStyle = stroke;
  ctx.stroke();

  if (node.kind === 'jewel') {
    ctx.beginPath();
    ctx.arc(sx, sy, r * 0.42, 0, Math.PI * 2);
    ctx.fillStyle = alloc.allocated ? NODE_COLORS.ws2 : '#243148';
    ctx.fill();
  } else if (node.kind === 'attribute') {
    ctx.beginPath();
    ctx.arc(sx, sy, Math.max(2, r * 0.44), 0, Math.PI * 2);
    ctx.fillStyle =
      alloc.attributeChoice === 'str'
        ? NODE_COLORS.attrStr
        : alloc.attributeChoice === 'dex'
          ? NODE_COLORS.attrDex
          : alloc.attributeChoice === 'int'
            ? NODE_COLORS.attrInt
            : '#8a99b3';
    ctx.fill();
  } else if (node.kind === 'variant') {
    ctx.beginPath();
    ctx.moveTo(sx - r * 0.4, sy);
    ctx.lineTo(sx + r * 0.4, sy);
    ctx.strokeStyle = NODE_COLORS.ws3;
    ctx.lineWidth = Math.max(1, r * 0.16);
    ctx.stroke();
  } else if (node.kind === 'keystone' && alloc.allocated) {
    ctx.beginPath();
    ctx.arc(sx, sy, r * 0.35, 0, Math.PI * 2);
    ctx.fillStyle = stroke;
    ctx.fill();
  }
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
  let spritesVersion = 0;
  let bgPattern = null;
  let bgPatternSource = null;
  let cachedBgGrad = null;
  let cachedBgCtx = null;
  let cachedBgW = 0;
  let cachedBgH = 0;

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
    mctx.fillStyle = '#0b1019';
    mctx.fill();
    mctx.globalCompositeOperation = 'source-over';
    return canvas;
  }

  const { atlases, ensureForGeometry } = createAtlasRegistry({
    isOffline,
    offlineAssets,
    baseUrl,
    fetchFn,
    ImageCtor,
    onReady: (name) => {
      if (name === 'skills' || name === 'skills-disabled') {
        skillSpriteCache.clear();
        const masked = buildMaskedAtlas(atlases.get(name));
        if (masked) maskedAtlases.set(name, masked);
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

  function drawBackdrop(ctx, cam, geometry, startNode, precomputedAscPlates = null) {
    const { viewW, viewH, scale } = cam;
    if (cachedBgCtx !== ctx || cachedBgW !== viewW || cachedBgH !== viewH) {
      const bg = ctx.createRadialGradient(viewW * 0.5, viewH * 0.45, 40, viewW * 0.5, viewH * 0.5, Math.max(viewW, viewH) * 0.82);
      bg.addColorStop(0, '#0f1520');
      bg.addColorStop(1, '#070a0f');
      cachedBgGrad = bg;
      cachedBgCtx = ctx;
      cachedBgW = viewW;
      cachedBgH = viewH;
    }
    ctx.fillStyle = cachedBgGrad;
    ctx.fillRect(0, 0, viewW, viewH);

    const tile = getSprite('background', 'background:Background2');
    if (tile) {
      if (bgPatternSource !== tile.image) {
        bgPattern = ctx.createPattern(tile.image, 'repeat');
        bgPatternSource = tile.image;
      }
      if (bgPattern) {
        ctx.save();
        ctx.globalAlpha = 0.72;
        const ox = (((-cam.x * scale) % tile.w) + tile.w) % tile.w;
        const oy = (((-cam.y * scale) % tile.h) + tile.h) % tile.h;
        ctx.translate(ox - tile.w, oy - tile.h);
        ctx.fillStyle = bgPattern;
        ctx.fillRect(0, 0, viewW + tile.w * 2, viewH + tile.h * 2);
        ctx.restore();
      }
    }

    const backgrounds = geometry?.backgrounds;
    if (!backgrounds) return;
    const center = backgrounds.center;
    if (center) {
      const pos = worldToScreen(center.x, center.y, cam);
      const portrait = getSprite(center.atlas, center.frame_key);
      if (portrait) drawCircularClippedSprite(ctx, portrait, pos.x, pos.y, center.width * scale * 0.98);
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
      if (!sprite) continue;
      ctx.save();
      ctx.globalAlpha = geometry.ascendancy && plate.ascendancy_id === geometry.ascendancy ? 0.96 : 0.48;
      drawCircularClippedSprite(ctx, sprite, px, py, halfW * 0.98);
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

    const visualState = alloc.allocated ? 'alloc' : canAllocate || isHovered ? 'path' : 'unalloc';
    const frameSprite = getSprite('frame', resolveNodeFrameKey(node, visualState));
    const iconPath = resolveNodeIconPath(node, alloc);
    const iconSprite = iconPath ? getSkillSprite(node, iconPath, alloc.allocated || isHovered) : null;
    if (!frameSprite && !iconSprite) return false;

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
    if (node.kind === 'jewel' && alloc.allocated && alloc.socketedJewelKey) {
      const jewelSprite = getSprite('jewel', node.ascendancy_id ? 'jewel:JewelSocketActivePrismaticAlt' : 'jewel:JewelSocketActivePrismatic');
      if (jewelSprite) drawAtlasRect(ctx, jewelSprite, sx, sy, frameR * 0.72, frameR * 0.72);
    }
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
        strokeCircleRing(ctx, sx, sy, frameR * 1.24, isSelected ? '#eef2f8' : 'rgba(238, 242, 248, 0.72)', 2);
      }
    }
    return true;
  }

  return {
    ensureForGeometry,
    hasCoreReady,
    getVersion() {
      return spritesVersion;
    },
    getSprite,
    getSkillSprite,
    drawBackdrop,
    drawDecorations,
    drawSpriteNode,
  };
}
