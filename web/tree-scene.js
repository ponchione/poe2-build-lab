import { NODE_COLORS, screenToWorld } from './core.js';
import { drawProgressionStepBadges } from './tree-hud.js';
import {
  drawBatchedSpritePass,
  drawVectorFallbackNode,
  strokePreparedEdgeList,
} from './tree-render-passes.js';
import { querySpatialVisibleNodes } from './tree-spatial.js';

const LOD_SCALE_THRESHOLD = 0.045;
const MAX_SEARCH_OVERLAY_LABELS = 60;
const SCENE_OVERSCAN = 256;
const SCENE_MAX_STRETCH = 1.6;

/**
 * Places a static scene rendered at `sceneCam` so it lines up with `cam`, letting pans and zooms reuse it.
 */
export function computeSceneBlit(sceneCam, cam) {
  const k = cam.scale / sceneCam.scale;
  const w = sceneCam.viewW * k;
  const h = sceneCam.viewH * k;
  const x = cam.viewW / 2 + (sceneCam.x - cam.x) * cam.scale - w / 2;
  const y = cam.viewH / 2 + (sceneCam.y - cam.y) * cam.scale - h / 2;
  return { x, y, w, h, k, covers: x <= 0 && y <= 0 && x + w >= cam.viewW && y + h >= cam.viewH };
}

export function drawBatchedTreeEdges(ctx, derived, cam, tl, br, spritesReady) {
  const { x: camX, y: camY, scale } = cam;
  const halfW = cam.viewW / 2;
  const halfH = cam.viewH / 2;
  const minVisX = tl.x - 400;
  const maxVisX = br.x + 400;
  const minVisY = tl.y - 400;
  const maxVisY = br.y + 400;
  const unallocColor = spritesReady ? 'rgba(130, 122, 108, 0.48)' : NODE_COLORS.unallocatedEdge;
  const unallocW = spritesReady ? Math.max(1.5, 18 * scale) : Math.max(1.1, 14 * scale);
  const activeW = Math.max(2.4, 28 * scale);

  ctx.lineCap = 'round';
  strokePreparedEdgeList(ctx, derived.unallocEdges, camX, camY, scale, halfW, halfH, minVisX, maxVisX, minVisY, maxVisY, unallocColor, unallocW);
  if (derived.futureEdges.length) {
    strokePreparedEdgeList(ctx, derived.futureEdges, camX, camY, scale, halfW, halfH, minVisX, maxVisX, minVisY, maxVisY, 'rgba(226, 188, 103, 0.3)', Math.max(1.5, 17 * scale));
  }
  for (const [color, list] of derived.activeEdgeBuckets) {
    strokePreparedEdgeList(ctx, list, camX, camY, scale, halfW, halfH, minVisX, maxVisX, minVisY, maxVisY, color, activeW);
  }
}

export function resolveSceneLabelCandidate(
  meta,
  alloc,
  sx,
  sy,
  labelOffset,
  { isHovered, isSelected, isSearchMatch },
  scale,
  drewSprite
) {
  if (!meta.cleanName) return null;
  if (meta.kind === 'attribute' && !isHovered && !isSearchMatch) return null;
  if (drewSprite && meta.kind === 'class_start' && !isHovered && !isSearchMatch) return null;

  let threshold = meta.spec.showLabelZoom;
  if (alloc.allocated) {
    if (meta.kind === 'keystone') threshold = 0.03;
    else if (meta.isMajor || meta.kind === 'asc_start') threshold = 0.05;
  } else if (meta.isMajor) threshold = Math.max(meta.spec.showLabelZoom, 0.2);
  else if (meta.kind === 'jewel') threshold = Math.max(meta.spec.showLabelZoom, 0.22);
  else if (meta.kind === 'keystone') threshold = 0.055;
  else if (meta.kind === 'small') threshold = 0.28;

  if (!isHovered && !isSearchMatch && !isSelected && scale < threshold) return null;

  let priority = 10;
  if (isHovered) priority = 100;
  else if (isSearchMatch) priority = 90;
  else if (isSelected) priority = 85;
  else if (alloc.allocated && meta.kind === 'keystone') priority = 80;
  else if (alloc.allocated && (meta.isMajor || meta.kind === 'asc_start')) priority = 70;
  else if (meta.kind === 'keystone') priority = 60;
  else if (alloc.allocated) priority = 50;
  else if (meta.kind === 'notable') priority = 30;

  return {
    meta,
    name: meta.cleanName,
    x: sx,
    y: sy + labelOffset,
    priority,
    force: isHovered,
    isHovered,
    isSearchMatch,
    highlighted: alloc.allocated || isHovered || isSearchMatch || meta.kind === 'keystone',
  };
}

export function drawPassiveLabelList(ctx, labelQueue) {
  if (!labelQueue || labelQueue.length === 0) return;
  labelQueue.sort((a, b) => b.priority - a.priority);
  ctx.font = '600 11px system-ui, -apple-system, sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const placed = [];
  const visible = [];
  const boxH = 17;

  for (let i = 0; i < labelQueue.length; i += 1) {
    const lbl = labelQueue[i];
    let textW = lbl.meta?.labelWidth;
    if (textW == null) {
      textW = ctx.measureText(lbl.name).width;
      if (lbl.meta) lbl.meta.labelWidth = textW;
    }
    const boxW = textW + 12;
    const x1 = lbl.x - boxW / 2;
    const y1 = lbl.y;
    const x2 = x1 + boxW;
    const y2 = y1 + boxH;
    if (!lbl.force && placed.some((b) => x1 - 3 < b.x2 && x2 + 3 > b.x1 && y1 - 2 < b.y2 && y2 + 2 > b.y1)) {
      continue;
    }
    placed.push({ x1, y1, x2, y2 });
    visible.push({ lbl, x1, y1, boxW });
  }

  for (let i = visible.length - 1; i >= 0; i -= 1) {
    const { lbl, x1, y1, boxW } = visible[i];
    ctx.beginPath();
    if (ctx.roundRect) ctx.roundRect(x1, y1, boxW, boxH, 4);
    else ctx.rect(x1, y1, boxW, boxH);
    ctx.fillStyle = lbl.highlighted ? 'rgba(8, 10, 11, 0.88)' : 'rgba(8, 10, 11, 0.78)';
    ctx.fill();
    ctx.strokeStyle = lbl.isSearchMatch
      ? 'rgba(253, 224, 71, 0.75)'
      : lbl.isHovered
        ? 'rgba(224, 184, 97, 0.9)'
        : lbl.highlighted
          ? 'rgba(224, 184, 97, 0.34)'
          : 'rgba(159, 162, 163, 0.22)';
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.fillStyle = lbl.isSearchMatch ? '#fef08a' : lbl.isHovered ? '#fff6db' : lbl.highlighted ? '#f3e7c9' : '#b1b4b5';
    ctx.fillText(lbl.name, lbl.x, y1 + boxH / 2 + 0.5);
  }
}

export function createTreeSceneRenderer(spriteStore) {
  const sceneCanvas = typeof document !== 'undefined' ? document.createElement('canvas') : null;
  const sceneCtx = sceneCanvas ? sceneCanvas.getContext('2d', { alpha: false }) : null;
  let dpr = 1;
  let sceneCam = null;
  let sceneKey = '';

  function resize(nextDpr) {
    dpr = nextDpr;
    sceneKey = '';
  }

  function invalidate() {
    sceneKey = '';
  }

  function renderScene(prepared, derived, cam, spritesReady) {
    sceneCam = { x: cam.x, y: cam.y, scale: cam.scale, viewW: cam.viewW + SCENE_OVERSCAN * 2, viewH: cam.viewH + SCENE_OVERSCAN * 2 };
    const backingW = Math.round(sceneCam.viewW * dpr);
    const backingH = Math.round(sceneCam.viewH * dpr);
    if (sceneCanvas.width !== backingW || sceneCanvas.height !== backingH) {
      sceneCanvas.width = backingW;
      sceneCanvas.height = backingH;
    }
    sceneCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const tl = screenToWorld(-140, -140, sceneCam);
    const br = screenToWorld(sceneCam.viewW + 140, sceneCam.viewH + 140, sceneCam);
    drawStaticLayer(sceneCtx, prepared, derived, sceneCam, spritesReady, tl, br);
  }

  const visibleNodesBuf = [];
  const spriteBatchBuf = [];

  function drawStaticLayer(targetCtx, prepared, derived, cam, spritesReady, tl, br) {
    const scale = cam.scale;
    const camX = cam.x;
    const camY = cam.y;
    const halfW = cam.viewW / 2;
    const halfH = cam.viewH / 2;
    const lowDetail = scale < LOD_SCALE_THRESHOLD;
    const geometry = prepared.geometry;
    const activeAscendancy = geometry.ascendancy || '';
    const spritesVer = spriteStore.getVersion();

    spriteStore.drawBackdrop(targetCtx, cam, dpr, geometry, prepared.startNode, prepared.visibleAscPlates);

    if (spritesReady && !lowDetail) {
      spriteStore.drawDecorations(targetCtx, cam, geometry, derived.allocatedGroupIds, tl, br, prepared.visibleDecorations);
    }

    drawBatchedTreeEdges(targetCtx, derived, cam, tl, br, spritesReady);

    const staticLabels = [], lodSmallCoords = [], futureCoords = [], progBadges = [];
    spriteBatchBuf.length = 0;
    const wantBadges = Boolean(derived.showStepBadges && scale >= 0.055);
    const allocById = derived.allocById;
    const canAllocateIds = derived.canAllocateIds;
    const viewArea = (br.x - tl.x) * (br.y - tl.y);
    const totalArea = Math.max(1, (prepared.bounds.max_x - prepared.bounds.min_x) * (prepared.bounds.max_y - prepared.bounds.min_y));
    const nodesToDraw =
      prepared.spatialIndex && viewArea < totalArea * 0.45
        ? querySpatialVisibleNodes(prepared.spatialIndex, tl.x, tl.y, br.x, br.y, prepared.metaById, visibleNodesBuf)
        : prepared.preparedNodes;

    for (let i = 0; i < nodesToDraw.length; i += 1) {
      const meta = nodesToDraw[i];
      if (nodesToDraw === prepared.preparedNodes && (meta.x < tl.x || meta.x > br.x || meta.y < tl.y || meta.y > br.y)) continue;
      const sx = (meta.x - camX) * scale + halfW;
      const sy = (meta.y - camY) * scale + halfH;
      const alloc = allocById.get(meta.id);

      if (lowDetail && !alloc.allocated && !alloc.diffState && !alloc.previewState && !alloc.isFuturePlanned && (meta.kind === 'small' || meta.kind === 'attribute')) {
        lodSmallCoords.push(sx, sy, Math.max(2.2, meta.dims.frameRadius * scale * 0.65));
        continue;
      }

      const r = Math.max(3.2, meta.spec.radius * scale);
      const spriteFrameR = Math.max(3.8, meta.dims.frameRadius * scale);
      let drewSprite = false;
      if (spritesReady) {
        if (meta.kind === 'class_start') {
          targetCtx.beginPath();
          targetCtx.arc(sx, sy, spriteFrameR * 0.82, 0, Math.PI * 2);
          targetCtx.fillStyle = 'rgba(226, 188, 103, 0.14)';
          targetCtx.fill();
          targetCtx.lineWidth = Math.max(1.8, spriteFrameR * 0.14);
          targetCtx.strokeStyle = NODE_COLORS.set0;
          targetCtx.stroke();
          drewSprite = true;
        } else {
          let resolved = alloc._spVer === spritesVer ? alloc._sp : undefined;
          if (resolved === undefined) {
            resolved = spriteStore.resolveNodeSprites(meta.node, alloc, { canAllocate: canAllocateIds.has(meta.id) });
            alloc._sp = resolved;
            alloc._spVer = spritesVer;
          }
          if (resolved) {
            const iconR = meta.dims.iconRadius > 0 ? Math.max(2.6, meta.dims.iconRadius * scale) : 0;
            spriteBatchBuf.push({
              sx,
              sy,
              frameR: spriteFrameR,
              iconR,
              alloc,
              frameSprite: resolved.frameSprite,
              iconSprite: resolved.iconSprite,
              jewelSprite: resolved.jewelSprite,
              dimmed: meta.node.is_oracle && activeAscendancy !== 'Druid1' && !alloc.allocated,
            });
            drewSprite = true;
          }
        }
      }
      if (!drewSprite) drawVectorFallbackNode(targetCtx, meta.node, sx, sy, r, alloc, {});
      if (alloc.isFuturePlanned) futureCoords.push(sx, sy, (drewSprite ? spriteFrameR : r) + 3);
      if (alloc.progStep && (wantBadges || alloc.isProgTarget)) {
        const nr = drewSprite ? spriteFrameR : r;
        progBadges.push({ cx: sx, cy: sy, ringR: nr + 5, bx: sx + nr + 3, by: sy - nr * 0.55, text: wantBadges ? alloc.progStep.short_badge : '', allocated: alloc.allocated, isTarget: alloc.isProgTarget, isQuest: alloc.progStep.source_kind === 'quest', priority: alloc.isProgTarget ? 100 : alloc.allocated ? (meta.isMajor ? 75 : 55) : 30 });
      }

      const cand = resolveSceneLabelCandidate(
        meta, alloc, sx, sy, drewSprite ? spriteFrameR + 6 : r + 11,
        { isHovered: false, isSelected: false, isSearchMatch: false }, scale, drewSprite
      );
      if (cand) staticLabels.push(cand);
    }

    if (spriteBatchBuf.length > 0) drawBatchedSpritePass(targetCtx, spriteBatchBuf, spriteStore);

    if (lodSmallCoords.length > 0) {
      targetCtx.beginPath();
      for (let i = 0; i < lodSmallCoords.length; i += 3) {
        const lx = lodSmallCoords[i];
        const ly = lodSmallCoords[i + 1];
        const lr = lodSmallCoords[i + 2];
        targetCtx.moveTo(lx + lr, ly);
        targetCtx.arc(lx, ly, lr, 0, Math.PI * 2);
      }
      targetCtx.fillStyle = '#17191a';
      targetCtx.fill();
      targetCtx.lineWidth = 1;
      targetCtx.strokeStyle = spritesReady ? 'rgba(130, 122, 108, 0.72)' : NODE_COLORS.unallocatedStroke;
      targetCtx.stroke();
    }

    if (futureCoords.length > 0) {
      targetCtx.save();
      targetCtx.beginPath();
      for (let i = 0; i < futureCoords.length; i += 3) {
        const fx = futureCoords[i], fy = futureCoords[i + 1], fr = futureCoords[i + 2];
        targetCtx.moveTo(fx + fr, fy);
        targetCtx.arc(fx, fy, fr, 0, Math.PI * 2);
      }
      targetCtx.setLineDash([4, 3]);
      targetCtx.lineWidth = 1.5;
      targetCtx.strokeStyle = 'rgba(226, 188, 103, 0.55)';
      targetCtx.stroke();
      targetCtx.restore();
    }

    if (staticLabels.length > 0) drawPassiveLabelList(targetCtx, staticLabels);
    if (progBadges.length > 0) drawProgressionStepBadges(targetCtx, progBadges);
  }

  function drawOverlay(ctx, prepared, derived, overlayState, cam, spritesReady, tl, br) {
    const scale = cam.scale;
    const camX = cam.x;
    const camY = cam.y;
    const halfW = cam.viewW / 2;
    const halfH = cam.viewH / 2;
    const activeAscendancy = prepared.geometry.ascendancy || '';
    const { searchMatchedMeta, searchMatchedIds, hoveredNodeId, selectedNodeId, pulsePhase } = overlayState;
    const overlayLabels = [];

    if (searchMatchedMeta.length > 0) {
      const pulse = 1 + 0.28 * Math.sin(pulsePhase);
      ctx.beginPath();
      let anyPulse = false;
      for (let i = 0; i < searchMatchedMeta.length; i += 1) {
        const meta = searchMatchedMeta[i];
        if (meta.x < tl.x || meta.x > br.x || meta.y < tl.y || meta.y > br.y) continue;
        const sx = (meta.x - camX) * scale + halfW;
        const sy = (meta.y - camY) * scale + halfH;
        const r = Math.max(3.2, meta.spec.radius * scale);
        const spriteFrameR = Math.max(3.8, meta.dims.frameRadius * scale);
        const pulseR = (spritesReady ? spriteFrameR * 1.3 : r * 1.85) * pulse;
        ctx.moveTo(sx + pulseR, sy);
        ctx.arc(sx, sy, pulseR, 0, Math.PI * 2);
        anyPulse = true;

        const alloc = derived.allocById.get(meta.id);
        if (alloc && overlayLabels.length < MAX_SEARCH_OVERLAY_LABELS) {
          const cand = resolveSceneLabelCandidate(
            meta,
            alloc,
            sx,
            sy,
            spritesReady ? spriteFrameR + 6 : r + 11,
            { isHovered: hoveredNodeId === meta.id, isSelected: selectedNodeId === meta.id, isSearchMatch: true },
            scale,
            spritesReady
          );
          if (cand) overlayLabels.push(cand);
        }
      }
      if (anyPulse) {
        ctx.strokeStyle = 'rgba(253, 224, 71, 0.85)';
        ctx.lineWidth = 2.4;
        ctx.stroke();
      }
    }

    const highlightIds = [];
    if (selectedNodeId != null) highlightIds.push(selectedNodeId);
    if (hoveredNodeId != null && hoveredNodeId !== selectedNodeId) highlightIds.push(hoveredNodeId);

    for (let i = 0; i < highlightIds.length; i += 1) {
      const nid = highlightIds[i];
      const meta = prepared.metaById.get(nid);
      if (!meta || meta.x < tl.x || meta.x > br.x || meta.y < tl.y || meta.y > br.y) continue;
      const sx = (meta.x - camX) * scale + halfW;
      const sy = (meta.y - camY) * scale + halfH;
      const alloc = derived.allocById.get(nid);
      if (!alloc) continue;
      const isHovered = nid === hoveredNodeId;
      const isSelected = nid === selectedNodeId;
      const isSearchMatch = searchMatchedIds.has(nid);
      const r = Math.max(3.2, meta.spec.radius * scale);
      const spriteFrameR = Math.max(3.8, meta.dims.frameRadius * scale);

      const drewSprite =
        spritesReady &&
        spriteStore.drawSpriteNode(ctx, meta.node, sx, sy, scale, alloc, {
          isHovered,
          isSelected,
          isSearchMatch,
          canAllocate: derived.canAllocateIds.has(nid),
          activeAscendancy,
          dims: meta.dims,
        });
      if (!drewSprite) {
        drawVectorFallbackNode(ctx, meta.node, sx, sy, r, alloc, { isHovered, isSelected });
      }
      if (!isSearchMatch) {
        const cand = resolveSceneLabelCandidate(meta, alloc, sx, sy, drewSprite ? spriteFrameR + 6 : r + 11, { isHovered, isSelected, isSearchMatch: false }, scale, drewSprite);
        if (cand) overlayLabels.push(cand);
      }
    }

    if (overlayLabels.length > 0) drawPassiveLabelList(ctx, overlayLabels);
  }

  function render(ctx, prepared, derived, cam, overlayState) {
    const { viewW, viewH } = cam;
    if (!prepared || !prepared.preparedNodes.length) {
      spriteStore.drawBackdrop(ctx, cam, dpr, prepared?.geometry || null, null);
      ctx.fillStyle = '#92999d';
      ctx.font = '500 14px system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText('No passive tree geometry loaded', viewW / 2, viewH / 2);
      return;
    }

    const spritesReady = spriteStore.hasCoreReady();
    const tl = screenToWorld(-140, -140, cam);
    const br = screenToWorld(viewW + 140, viewH + 140, cam);

    if (sceneCanvas && sceneCtx) {
      const contentKey = `${overlayState.allocVersion}|${spriteStore.getVersion()}|${viewW}|${viewH}`;
      let blit = sceneCam && contentKey === sceneKey ? computeSceneBlit(sceneCam, cam) : null;
      if (!blit || !blit.covers || (blit.k !== 1 && (!overlayState.isInteracting || blit.k > SCENE_MAX_STRETCH))) {
        renderScene(prepared, derived, cam, spritesReady);
        sceneKey = contentKey;
        blit = computeSceneBlit(sceneCam, cam);
      }
      ctx.save();
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.drawImage(sceneCanvas, Math.round(blit.x * dpr), Math.round(blit.y * dpr), sceneCanvas.width * blit.k, sceneCanvas.height * blit.k);
      ctx.restore();
    } else {
      drawStaticLayer(ctx, prepared, derived, cam, spritesReady, tl, br);
    }

    if (
      overlayState.searchMatchedMeta.length > 0 ||
      overlayState.hoveredNodeId != null ||
      overlayState.selectedNodeId != null
    ) {
      drawOverlay(ctx, prepared, derived, overlayState, cam, spritesReady, tl, br);
    }
  }

  return { resize, invalidate, render };
}
