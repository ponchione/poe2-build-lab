import { NODE_COLORS, getNodeVisualSpec } from './core.js';

export function drawAtlasRect(ctx, sprite, cx, cy, halfW, halfH) {
  ctx.drawImage(sprite.image, sprite.x, sprite.y, sprite.w, sprite.h, cx - halfW, cy - halfH, halfW * 2, halfH * 2);
}

export function drawCircularClippedSprite(ctx, sprite, cx, cy, radius) {
  ctx.save();
  ctx.beginPath();
  ctx.arc(cx, cy, radius, 0, Math.PI * 2);
  ctx.clip();
  ctx.fillStyle = '#0b1019';
  ctx.fillRect(cx - radius, cy - radius, radius * 2, radius * 2);
  ctx.drawImage(sprite.image, sprite.x, sprite.y, sprite.w, sprite.h, cx - radius, cy - radius, radius * 2, radius * 2);
  ctx.restore();
}

export function strokeCircleRing(ctx, sx, sy, radius, color, lineWidth, dashed = false) {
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

function appendPreparedEdge(ctx, pe, camX, camY, scale, halfW, halfH) {
  const arc = pe.arc;
  if (arc.type === 'arc') {
    const sx = (arc.startX - camX) * scale + halfW;
    const sy = (arc.startY - camY) * scale + halfH;
    const cx = (arc.cx - camX) * scale + halfW;
    const cy = (arc.cy - camY) * scale + halfH;
    ctx.moveTo(sx, sy);
    ctx.arc(cx, cy, arc.radius * scale, arc.startAngle, arc.endAngle, arc.anticlockwise);
  } else {
    ctx.moveTo((pe.x1 - camX) * scale + halfW, (pe.y1 - camY) * scale + halfH);
    ctx.lineTo((pe.x2 - camX) * scale + halfW, (pe.y2 - camY) * scale + halfH);
  }
}

function resolveActiveEdgeColor(aFrom, aTo) {
  if (aFrom.diffState === 'removed_live' || aTo.diffState === 'removed_live') return NODE_COLORS.diffRespec;
  if (aFrom.diffState === 'added_planned' || aTo.diffState === 'added_planned') return NODE_COLORS.diffAdd;
  if (aFrom.previewState === 'preview_add' || aTo.previewState === 'preview_add') return NODE_COLORS.previewAdd;
  if (aFrom.isAscendancy || aTo.isAscendancy) return NODE_COLORS.ascendancy;
  const ws = Math.max(aFrom.set || 0, aTo.set || 0);
  if (ws === 1) return NODE_COLORS.ws1;
  if (ws === 2) return NODE_COLORS.ws2;
  if (ws === 3) return NODE_COLORS.ws3;
  return NODE_COLORS.set0;
}

export function strokePreparedEdgeList(ctx, list, camX, camY, scale, halfW, halfH, minVisX, maxVisX, minVisY, maxVisY, color, width) {
  ctx.beginPath();
  let any = false;
  for (let i = 0; i < list.length; i += 1) {
    const pe = list[i];
    if (pe.maxX < minVisX || pe.minX > maxVisX || pe.maxY < minVisY || pe.minY > maxVisY) continue;
    appendPreparedEdge(ctx, pe, camX, camY, scale, halfW, halfH);
    any = true;
  }
  if (any) {
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.stroke();
  }
}

export function resolveFallbackEdgeColor(aFrom, aTo) {
  return resolveActiveEdgeColor(aFrom, aTo);
}

function buildWorldEdgePath(list) {
  if (!list || list.length === 0) return null;
  const p = new Path2D();
  for (let i = 0; i < list.length; i += 1) {
    const pe = list[i];
    const arc = pe.arc;
    if (arc.type === 'arc') {
      p.moveTo(arc.startX, arc.startY);
      p.arc(arc.cx, arc.cy, arc.radius, arc.startAngle, arc.endAngle, arc.anticlockwise);
    } else {
      p.moveTo(pe.x1, pe.y1);
      p.lineTo(pe.x2, pe.y2);
    }
  }
  return p;
}

export function drawCachedWorldEdges(ctx, derived, cam, spritesReady) {
  if (typeof Path2D !== 'function' || !derived?.unallocEdges || !derived?.activeEdgeBuckets) {
    return false;
  }
  let paths = derived._worldEdgePaths;
  if (!paths) {
    const active = [];
    for (const [color, list] of derived.activeEdgeBuckets) {
      const path = buildWorldEdgePath(list);
      if (path) active.push([color, path]);
    }
    paths = {
      unalloc: buildWorldEdgePath(derived.unallocEdges),
      future: buildWorldEdgePath(derived.futureEdges),
      active,
    };
    derived._worldEdgePaths = paths;
  }

  const scale = cam.scale;
  const invScale = 1 / Math.max(1e-6, scale);
  const unallocColor = spritesReady ? 'rgba(130, 122, 108, 0.48)' : NODE_COLORS.unallocatedEdge;
  const unallocW = (spritesReady ? Math.max(1.5, 18 * scale) : Math.max(1.1, 14 * scale)) * invScale;
  const activeW = Math.max(2.4, 28 * scale) * invScale;

  ctx.save();
  ctx.translate(cam.viewW / 2 - cam.x * scale, cam.viewH / 2 - cam.y * scale);
  ctx.scale(scale, scale);
  ctx.lineCap = 'round';
  if (paths.unalloc) {
    ctx.strokeStyle = unallocColor;
    ctx.lineWidth = unallocW;
    ctx.stroke(paths.unalloc);
  }
  if (paths.future) {
    ctx.strokeStyle = 'rgba(226, 188, 103, 0.3)';
    ctx.lineWidth = Math.max(1.5, 17 * scale) * invScale;
    ctx.stroke(paths.future);
  }
  ctx.lineWidth = activeW;
  for (let i = 0; i < paths.active.length; i += 1) {
    const [color, path] = paths.active[i];
    ctx.strokeStyle = color;
    ctx.stroke(path);
  }
  ctx.restore();
  return true;
}

export function drawBatchedSpritePass(ctx, batch, spriteStore) {
  if (!batch || batch.length === 0) return;
  const maskedDisabled = spriteStore.getMaskedAtlas('skills-disabled');
  const maskedActive = spriteStore.getMaskedAtlas('skills');
  let curAlpha = 1;
  const setAlpha = (a) => {
    if (curAlpha !== a) {
      ctx.globalAlpha = a;
      curAlpha = a;
    }
  };

  for (let pass = 0; pass < 2; pass += 1) {
    const targetAtlas = pass === 0 ? 'skills-disabled' : 'skills';
    const masked = pass === 0 ? maskedDisabled : maskedActive;
    for (let i = 0; i < batch.length; i += 1) {
      const item = batch[i];
      const sp = item.iconSprite;
      if (!sp || item.iconR <= 0 || sp.atlasName !== targetAtlas) continue;
      setAlpha(item.dimmed ? 0.42 : 1);
      if (masked) {
        ctx.drawImage(masked, sp.x, sp.y, sp.w, sp.h, item.sx - item.iconR, item.sy - item.iconR, item.iconR * 2, item.iconR * 2);
      } else {
        drawCircularClippedSprite(ctx, sp, item.sx, item.sy, item.iconR);
      }
    }
  }

  for (let i = 0; i < batch.length; i += 1) {
    const item = batch[i];
    if (!item.jewelSprite) continue;
    setAlpha(item.dimmed ? 0.42 : 1);
    drawAtlasRect(ctx, item.jewelSprite, item.sx, item.sy, item.frameR * 0.72, item.frameR * 0.72);
  }

  for (let i = 0; i < batch.length; i += 1) {
    const item = batch[i];
    if (!item.frameSprite) continue;
    setAlpha(item.dimmed ? 0.42 : 1);
    drawAtlasRect(ctx, item.frameSprite, item.sx, item.sy, item.frameR, item.frameR);
  }

  setAlpha(1);
  for (let i = 0; i < batch.length; i += 1) {
    const item = batch[i];
    const alloc = item.alloc;
    if (alloc.allocated && (alloc.set === 1 || alloc.set === 2 || alloc.set === 3)) {
      strokeCircleRing(ctx, item.sx, item.sy, item.frameR * 0.94, alloc.color, Math.max(2.2, item.frameR * 0.16));
    }
    if (alloc.isAnointed) {
      strokeCircleRing(ctx, item.sx, item.sy, item.frameR * 1.18, NODE_COLORS.anointed, Math.max(2, item.frameR * 0.14));
    }
    if (alloc.diffState || alloc.previewState) {
      strokeCircleRing(ctx, item.sx, item.sy, item.frameR * 1.14, alloc.color, 2.2, Boolean(alloc.previewState));
    }
  }
}
