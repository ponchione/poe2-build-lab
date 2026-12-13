import { NODE_COLORS, getNodeVisualSpec, worldToScreen } from './core.js';
import {
  collectRequiredAtlasNames,
  computeMainCircleAngle,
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
  const lineWidth = alloc.allocated ? Math.max(2, r * 0.24) : Math.max(1.2, r * 0.14);

  ctx.save();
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
    for (let i = 0; i < sides; i++) {
      const a = (i * Math.PI * 2) / sides - Math.PI / sides;
      const px = sx + Math.cos(a) * r;
      const py = sy + Math.sin(a) * r;
      if (i === 0) ctx.moveTo(px, py);
      else ctx.lineTo(px, py);
    }
    ctx.closePath();
  } else if (shape === 'star') {
    for (let i = 0; i < 10; i++) {
      const a = (i * Math.PI) / 5 - Math.PI / 2;
      const rad = i % 2 === 0 ? r : r * 0.56;
      const px = sx + Math.cos(a) * rad;
      const py = sy + Math.sin(a) * rad;
      if (i === 0) ctx.moveTo(px, py);
      else ctx.lineTo(px, py);
    }
    ctx.closePath();
  } else {
    ctx.arc(sx, sy, r, 0, Math.PI * 2);
  }
  ctx.fillStyle = fill;
  ctx.fill();
  ctx.lineWidth = lineWidth;
  ctx.strokeStyle = stroke;
  ctx.stroke();

  if (node.kind === 'jewel') {
    ctx.beginPath();
    ctx.arc(sx, sy, r * 0.42, 0, Math.PI * 2);
    ctx.fillStyle = alloc.allocated ? NODE_COLORS.ws2 : '#243148';
    ctx.fill();
  } else if (node.kind === 'attribute') {
    const badgeColor =
      alloc.attributeChoice === 'str'
        ? NODE_COLORS.attrStr
        : alloc.attributeChoice === 'dex'
          ? NODE_COLORS.attrDex
          : alloc.attributeChoice === 'int'
            ? NODE_COLORS.attrInt
            : '#8a99b3';
    ctx.beginPath();
    ctx.arc(sx, sy, Math.max(2, r * 0.44), 0, Math.PI * 2);
    ctx.fillStyle = badgeColor;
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
  ctx.restore();
}

export function createTreeSpriteStore({
  isOffline = false,
  offlineAssets = null,
  baseUrl = '/tree-assets',
  onAssetReady = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
  ImageCtor = globalThis.Image,
} = {}) {
  const atlases = new Map();
  let bgPattern = null;
  let bgPatternSource = null;

  function notifyReady() {
    if (typeof onAssetReady === 'function') onAssetReady();
  }

  function loadImageUrl(entry, url) {
    if (!ImageCtor) return;
    const img = new ImageCtor();
    img.decoding = 'async';
    img.onload = () => {
      entry.image = img;
      entry.ready = true;
      notifyReady();
    };
    img.onerror = () => {
      entry.failed = true;
    };
    img.src = url;
  }

  function ensureAtlas(name) {
    if (!name || atlases.has(name)) return;
    const entry = { frames: null, image: null, ready: false, failed: false };
    atlases.set(name, entry);

    if (offlineAssets?.manifests?.[name] && offlineAssets?.images?.[name]) {
      entry.frames = offlineAssets.manifests[name].frames || {};
      loadImageUrl(entry, offlineAssets.images[name]);
      return;
    }
    if (isOffline || !fetchFn) {
      entry.failed = true;
      return;
    }

    fetchFn(`${baseUrl}/${encodeURIComponent(name)}.json`, { headers: { Accept: 'application/json' } })
      .then((res) => (res.ok ? res.json() : null))
      .then((manifest) => {
        if (!manifest?.frames) {
          entry.failed = true;
          return;
        }
        entry.frames = manifest.frames;
        loadImageUrl(entry, `${baseUrl}/${encodeURIComponent(name)}.webp`);
      })
      .catch(() => {
        entry.failed = true;
      });
  }

  function ensureForGeometry(geometry) {
    for (const name of collectRequiredAtlasNames(geometry, { isOffline, offlineAssets })) {
      ensureAtlas(name);
    }
  }

  function getSprite(atlasName, frameKey) {
    if (!atlasName || !frameKey) return null;
    const entry = atlases.get(atlasName);
    if (!entry?.ready || !entry.image || !entry.frames) return null;
    const rect = entry.frames[frameKey]?.frame;
    if (!rect) return null;
    return { image: entry.image, x: rect.x, y: rect.y, w: rect.w, h: rect.h };
  }

  function getSkillSprite(node, iconPath, isActive) {
    const primaryAtlas = isActive ? 'skills' : 'skills-disabled';
    for (const key of resolveSkillSpriteLookupKeys(node, iconPath, isActive)) {
      const sprite = getSprite(primaryAtlas, key);
      if (sprite) return sprite;
    }
    if (!isActive) {
      for (const key of resolveSkillSpriteLookupKeys(node, iconPath, true)) {
        const sprite = getSprite('skills', key);
        if (sprite) return sprite;
      }
    }
    return null;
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
    return Boolean(
      atlases.get('frame')?.ready &&
        atlases.get('skills')?.ready &&
        atlases.get('skills-disabled')?.ready
    );
  }

  function drawBackdrop(ctx, cam, geometry, startNode) {
    const { viewW, viewH, scale } = cam;
    const bg = ctx.createRadialGradient(
      viewW * 0.5,
      viewH * 0.45,
      40,
      viewW * 0.5,
      viewH * 0.5,
      Math.max(viewW, viewH) * 0.82
    );
    bg.addColorStop(0, '#0f1520');
    bg.addColorStop(1, '#070a0f');
    ctx.fillStyle = bg;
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
        const ox = ((-cam.x * scale) % tile.w + tile.w) % tile.w;
        const oy = ((-cam.y * scale) % tile.h + tile.h) % tile.h;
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
      if (portrait) {
        drawCircularClippedSprite(ctx, portrait, pos.x, pos.y, center.width * scale * 0.98);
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
      if (mainWheel) {
        drawAtlasRect(ctx, mainWheel, pos.x, pos.y, center.wheel_width * scale, center.wheel_height * scale);
      }
    }

    for (const plate of filterVisibleAscendancyPlates(backgrounds.ascendancies, geometry.ascendancy)) {
      const pos = worldToScreen(plate.x, plate.y, cam);
      const halfW = plate.width * scale;
      const halfH = plate.height * scale;
      if (pos.x + halfW < -60 || pos.x - halfW > viewW + 60 || pos.y + halfH < -60 || pos.y - halfH > viewH + 60) {
        continue;
      }
      const sprite = getSprite(plate.atlas, plate.frame_key);
      if (!sprite) continue;
      ctx.save();
      ctx.globalAlpha = geometry.ascendancy && plate.ascendancy_id === geometry.ascendancy ? 0.96 : 0.48;
      drawCircularClippedSprite(ctx, sprite, pos.x, pos.y, halfW * 0.98);
      ctx.restore();
    }
  }

  function drawDecorations(ctx, cam, geometry, allocatedGroupIds, tl, br) {
    const decorations = geometry?.decorations;
    if (!Array.isArray(decorations) || decorations.length === 0) return;
    const isOracleAsc = geometry.ascendancy === 'Druid1';
    const margin = 420;
    const halfSize = 340 * cam.scale;

    for (const dec of decorations) {
      if (dec.unlock_ascendancy === 'Druid1' && !isOracleAsc) continue;
      if (dec.x < tl.x - margin || dec.x > br.x + margin || dec.y < tl.y - margin || dec.y > br.y + margin) {
        continue;
      }
      const active = dec.group_id != null && allocatedGroupIds.has(dec.group_id);
      const sprite = getMasterySprite(dec.image, active);
      if (!sprite) continue;
      const pos = worldToScreen(dec.x, dec.y, cam);
      ctx.save();
      ctx.globalAlpha = active ? 0.85 : 0.28;
      drawAtlasRect(ctx, sprite, pos.x, pos.y, halfSize, halfSize);
      ctx.restore();
    }
  }

  function drawSpriteNode(ctx, node, sx, sy, scale, alloc, options = {}) {
    if (!hasCoreReady()) return false;
    const { isHovered = false, isSelected = false, isSearchMatch = false, canAllocate = false, activeAscendancy = '' } = options;
    const dims = resolveNodeSpriteDimensions(node);
    const frameR = Math.max(3.8, dims.frameRadius * scale);
    const iconR = dims.iconRadius > 0 ? Math.max(2.6, dims.iconRadius * scale) : 0;

    if (node.kind === 'class_start') {
      ctx.save();
      ctx.beginPath();
      ctx.arc(sx, sy, frameR * 0.82, 0, Math.PI * 2);
      ctx.fillStyle = 'rgba(226, 188, 103, 0.14)';
      ctx.fill();
      ctx.lineWidth = Math.max(1.8, frameR * 0.14);
      ctx.strokeStyle = isHovered || isSelected ? NODE_COLORS.searchPulse : NODE_COLORS.set0;
      ctx.stroke();
      ctx.restore();
      return true;
    }

    const visualState = alloc.allocated ? 'alloc' : canAllocate || isHovered ? 'path' : 'unalloc';
    const frameSprite = getSprite('frame', resolveNodeFrameKey(node, visualState));
    const iconPath = resolveNodeIconPath(node, alloc);
    const iconSprite = iconPath ? getSkillSprite(node, iconPath, alloc.allocated || isHovered) : null;
    if (!frameSprite && !iconSprite) return false;

    ctx.save();
    if (node.is_oracle && activeAscendancy !== 'Druid1' && !alloc.allocated) {
      ctx.globalAlpha = 0.42;
    }
    if (iconSprite && iconR > 0) {
      drawCircularClippedSprite(ctx, iconSprite, sx, sy, iconR);
    }
    if (node.kind === 'jewel' && alloc.allocated) {
      const jewelSprite = getSprite(
        'jewel',
        node.ascendancy_id ? 'jewel:JewelSocketActivePrismaticAlt' : 'jewel:JewelSocketActivePrismatic'
      );
      if (jewelSprite) {
        drawAtlasRect(ctx, jewelSprite, sx, sy, frameR * 0.72, frameR * 0.72);
      }
    }
    if (frameSprite) {
      drawAtlasRect(ctx, frameSprite, sx, sy, frameR, frameR);
    }
    if (alloc.allocated && (alloc.set === 1 || alloc.set === 2 || alloc.set === 3)) {
      strokeCircleRing(ctx, sx, sy, frameR * 0.94, alloc.color, Math.max(2.2, frameR * 0.16));
    }
    if (isSearchMatch || alloc.isAnointed || alloc.diffState || alloc.previewState || isHovered || isSelected) {
      ctx.globalAlpha = 1;
      if (alloc.isAnointed) strokeCircleRing(ctx, sx, sy, frameR * 1.18, NODE_COLORS.anointed, Math.max(2, frameR * 0.14));
      if (alloc.diffState || alloc.previewState) {
        strokeCircleRing(ctx, sx, sy, frameR * 1.14, alloc.color, 2.2, Boolean(alloc.previewState));
      }
      if (isHovered || isSelected) {
        strokeCircleRing(ctx, sx, sy, frameR * 1.24, isSelected ? '#eef2f8' : 'rgba(238, 242, 248, 0.72)', 2);
      }
    }
    ctx.restore();
    return true;
  }

  return {
    ensureForGeometry,
    hasCoreReady,
    getSprite,
    getSkillSprite,
    getMasterySprite,
    drawBackdrop,
    drawDecorations,
    drawSpriteNode,
    getLoadedAtlasCount() {
      let ready = 0;
      for (const entry of atlases.values()) {
        if (entry.ready) ready += 1;
      }
      return ready;
    },
  };
}
