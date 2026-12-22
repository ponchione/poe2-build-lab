import {
  cleanStatText,
  escapeHtml,
  formatAnointRecipe,
  formatSignedDelta,
  formatUnlockConstraints,
  formatVerdictBadge,
  getNodeVisualSpec,
  parseRawItemHeader,
} from './core.js';
import { bindPopoverFallbacks, bindRovingFocus } from './live_state.js';
import { MILESTONE_LABELS } from './milestones.js';

export function buildTreeCanvasShellHtml() {
  return `
    <div class="tree-stage">
      <canvas id="tree-canvas-el" class="tree-canvas" aria-label="Interactive PoE 2 Passive Skill Tree"></canvas>
      <div class="tree-hud-top">
        <div class="tree-toolbar" role="toolbar" focusgroup="toolbar wrap" aria-label="Skill tree controls" aria-controls="tree-canvas-el">
          <button type="button" id="tree-view-trigger" class="btn btn-sm" aria-haspopup="menu" aria-expanded="false" commandfor="tree-view-menu" command="toggle-popover" title="Move the view to a part of the tree">View <span aria-hidden="true">▾</span></button>
          <div id="tree-view-menu" popover="auto" class="tree-view-menu">
            <div focusgroup="menu nomemory" aria-labelledby="tree-view-trigger">
              <button type="button" data-tree-view="allocated">Allocated passives <kbd aria-hidden="true">F</kbd></button>
              <button type="button" data-tree-view="start">Class start</button>
              <button type="button" data-tree-view="ascendancy">Ascendancy</button>
              <button type="button" data-tree-view="all">Whole tree</button>
            </div>
          </div>
          <button type="button" class="btn btn-sm" data-action="toggle-diff" aria-pressed="false" title="Live vs Planned Diff — highlight differences between live and planned trees">Diff</button>
          <button type="button" class="btn btn-sm" data-action="toggle-preview" aria-pressed="false" title="What-If Preview — click nodes to measure live PoB2 deltas">What-If</button>
        </div>
        <search class="tree-search" aria-label="Filter passive skill tree">
          <div class="search-input-wrap">
            <input type="search" class="input input-sm" data-tree-search placeholder="Search passives or stats..." aria-label="Search skill tree nodes" />
            <span class="search-count" data-search-count></span>
          </div>
          <div class="search-results hidden" data-search-results role="listbox"></div>
        </search>
      </div>
      <div class="tree-preview-controls hidden" data-preview-controls>
        <span class="badge badge-accent">PREVIEW MODE</span>
        <label class="inline-field">
          <span>Set</span>
          <select data-preview-ws aria-label="Target Weapon Set for added nodes">
            <option value="0">Set 0 (Main / Gold)</option>
            <option value="1">WS 1 (Crimson)</option>
            <option value="2">WS 2 (Cyan)</option>
            <option value="3">WS 3 (Violet)</option>
          </select>
        </label>
        <label class="inline-field">
          <span>Attr</span>
          <select data-preview-attr aria-label="Attribute choice for generic attribute nodes">
            <option value="int">Int</option>
            <option value="dex">Dex</option>
            <option value="str">Str</option>
          </select>
        </label>
        <label class="inline-field hidden" data-preview-variant-wrap>
          <span>Variant</span>
          <select data-preview-variant aria-label="Variant effect choice"></select>
        </label>
        <span class="hint-text">Click nodes to stage add/remove</span>
      </div>
      <div class="tree-hud-bottom">
        <details class="tree-legend" data-tree-legend>
          <summary class="legend-summary">
            <span class="legend-dots" aria-hidden="true">
              <i class="dot dot-set0"></i>
              <i class="dot dot-ws1"></i>
              <i class="dot dot-ws2"></i>
              <i class="dot dot-ws3"></i>
            </span>
            <span>Legend</span>
          </summary>
          <div class="legend-items">
            <span><i class="dot dot-set0"></i>Set 0</span>
            <span><i class="dot dot-ws1"></i>WS 1</span>
            <span><i class="dot dot-ws2"></i>WS 2</span>
            <span><i class="dot dot-ws3"></i>WS 3</span>
            <span><i class="dot dot-anointed"></i>Anointed</span>
            <span><i class="dot dot-future"></i>Future Act</span>
            <span><i class="dot dot-diff-add"></i>Next</span>
            <span><i class="dot dot-diff-respec"></i>Respec</span>
          </div>
        </details>
        <div class="tree-split-pill hidden" data-tree-split-pill></div>
      </div>
      <div class="preview-hud hidden" data-preview-hud role="status" aria-live="polite"></div>
      <div class="node-tooltip hidden" data-node-tooltip role="tooltip"></div>
    </div>
  `;
}

export function bindTreeViewMenu(container, views) {
  const trigger = container.querySelector('#tree-view-trigger');
  const popover = container.querySelector('#tree-view-menu');
  const menu = popover.querySelector('[focusgroup]');
  const items = Array.from(menu.querySelectorAll('button'));
  const hide = bindPopoverFallbacks(popover, trigger);
  let enterOnOpen = false;

  if (!('focusGroup' in HTMLElement.prototype)) {
    menu.setAttribute('role', 'menu');
    items.forEach((item) => item.setAttribute('role', 'menuitem'));
  }
  bindRovingFocus(menu, () => items, { vertical: true });

  trigger.addEventListener('click', (e) => { enterOnOpen = e.detail === 0; });
  trigger.addEventListener('keydown', (e) => {
    if (e.key !== 'ArrowDown') return;
    e.preventDefault();
    if (trigger.getAttribute('aria-expanded') === 'true') items[0].focus();
    else trigger.click();
  });
  popover.addEventListener('toggle', (e) => {
    const isOpen = e.newState === 'open';
    trigger.setAttribute('aria-expanded', String(isOpen));
    if (isOpen && enterOnOpen) items[0].focus();
  });
  popover.addEventListener('focusout', (e) => {
    if (e.relatedTarget && e.relatedTarget !== trigger && !popover.contains(e.relatedTarget)) hide();
  });
  popover.addEventListener('click', (e) => {
    const view = e.target.closest('[data-tree-view]')?.dataset.treeView;
    if (!view) return;
    trigger.focus({ focusVisible: e.detail === 0 });
    hide();
    views[view]();
  });
}

export function buildNodeTooltipHtml(node, alloc, { nodeById, overview, previewMode, activeMilestone = null }) {
  const cov = formatVerdictBadge(node.coverage || 'full');
  const spec = getNodeVisualSpec(node.kind);
  const statsHtml = (node.stats || []).length
    ? `<ul class="tt-stats">${node.stats.map((s) => `<li>${escapeHtml(cleanStatText(s))}</li>`).join('')}</ul>`
    : '<div class="tt-muted">No passive stat modifiers</div>';

  const constraints = formatUnlockConstraints(node.unlock_constraints, nodeById);
  const constraintsHtml = constraints.length
    ? `<div class="tt-section tt-warn"><strong>Unlock Gate:</strong> ${constraints.map(escapeHtml).join(' · ')}</div>`
    : '';

  const anoints = formatAnointRecipe(node.anoint_recipe);
  const anointHtml = anoints.length
    ? `<div class="tt-section tt-amber"><strong>Anoint Recipe:</strong> ${anoints.map(escapeHtml).join(' + ')}</div>`
    : '';

  const variants = Array.isArray(node.variant_effects) ? node.variant_effects : [];
  const activeVariant =
    alloc.variantEffectId != null
      ? variants.find((v) => Number(v.effect_id) === Number(alloc.variantEffectId)) || null
      : null;
  const activeVariantCov = activeVariant?.coverage ? formatVerdictBadge(activeVariant.coverage) : null;
  const variantHtml = variants.length
    ? `<div class="tt-section">${
        activeVariant
          ? `<div><strong>Selected Variant:</strong> ${escapeHtml(activeVariant.name || `#${activeVariant.effect_id}`)}${activeVariantCov ? ` <span class="badge badge-${activeVariantCov.tone}">PoB2: ${activeVariantCov.text}</span>` : ''}</div>${(activeVariant.stats || []).length ? `<ul class="tt-stats">${activeVariant.stats.map((s) => `<li>${escapeHtml(cleanStatText(s))}</li>`).join('')}</ul>` : ''}`
          : ''
      }<div class="tt-muted"><strong>Variants:</strong> ${variants.map((v) => `${Number(v.effect_id) === Number(alloc.variantEffectId) ? '★ ' : ''}${escapeHtml(v.name || `#${v.effect_id}`)}`).join(', ')}</div></div>`
    : '';

  let jewelHtml = '';
  if (node.kind === 'jewel' && alloc.socketedJewelKey) {
    const jewelItem = (overview?.spec?.items || []).find((it) => it.key === alloc.socketedJewelKey);
    if (jewelItem) {
      const parsedJewel = parseRawItemHeader(jewelItem.raw || '');
      const jewelName = parsedJewel.title ? `${parsedJewel.title} (${parsedJewel.baseName})` : parsedJewel.baseName;
      jewelHtml = `<div class="tt-section tt-amber"><strong>Socketed Jewel:</strong> ${escapeHtml(jewelName)}</div>`;
    }
  }

  let statusBadge = '';
  if (alloc.isAnointed) statusBadge += `<span class="badge badge-warn">Anointed</span>`;
  if (alloc.isAscendancy) statusBadge += `<span class="badge badge-gold">Ascendancy</span>`;
  else if (alloc.set === 0) statusBadge += `<span class="badge badge-gold">Set 0</span>`;
  else if (alloc.set === 1) statusBadge += `<span class="badge badge-crimson">WS 1</span>`;
  else if (alloc.set === 2) statusBadge += `<span class="badge badge-cyan">WS 2</span>`;
  else if (alloc.set === 3) statusBadge += `<span class="badge badge-violet">WS 3</span>`;
  if (alloc.attributeChoice) statusBadge += `<span class="badge badge-neutral">${escapeHtml(alloc.attributeChoice.toUpperCase())}</span>`;
  if (alloc.diffState === 'added_planned') statusBadge += `<span class="badge badge-good">Next (Planned)</span>`;
  else if (alloc.diffState === 'removed_live') statusBadge += `<span class="badge badge-bad">To Respec (Live)</span>`;
  if (alloc.previewState === 'preview_add') statusBadge += `<span class="badge badge-good">+Preview</span>`;
  else if (alloc.previewState === 'preview_remove') statusBadge += `<span class="badge badge-bad">-Preview</span>`;
  const progStep = alloc.progStep || null;
  if (progStep) {
    const ptPart = progStep.point_number != null ? `Pt #${progStep.point_number} · ` : '';
    const tone = alloc.isProgTarget ? 'good' : progStep.source_kind === 'quest' ? 'warn' : 'info';
    statusBadge += `<span class="badge badge-${tone}">${escapeHtml(`${ptPart}${progStep.source_label}`)}</span>`;
  }
  const msKey = activeMilestone || overview?.milestone || '';
  if (alloc.isNewInAct && msKey) {
    statusBadge += `<span class="badge badge-info">New in ${escapeHtml(MILESTONE_LABELS[msKey] || msKey)}</span>`;
  } else if (alloc.allocated && alloc.firstMilestone) {
    statusBadge += `<span class="badge badge-neutral">Since ${escapeHtml(MILESTONE_LABELS[alloc.firstMilestone] || alloc.firstMilestone)}</span>`;
  } else if (alloc.isFuturePlanned && alloc.firstMilestone) {
    statusBadge += `<span class="badge badge-warn">Planned: ${escapeHtml(MILESTONE_LABELS[alloc.firstMilestone] || alloc.firstMilestone)}</span>`;
  }

  const progHtml = progStep
    ? `<div class="tt-section"><strong>Progression:</strong> ${escapeHtml(progStep.cluster_name || 'Passive Path')} (${escapeHtml(MILESTONE_LABELS[progStep.milestone] || progStep.milestone)} · ~Lv ${progStep.estimated_level})${progStep.paired_with ? `<div class="tt-muted">Paired: ${escapeHtml(progStep.paired_with)}</div>` : ''}${progStep.why ? `<div class="tt-muted"><strong>Why:</strong> ${escapeHtml(progStep.why)}</div>` : ''}</div>`
    : '';

  const previewHint = previewMode
    ? `<div class="tt-hint">${alloc.allocated ? 'Click to stage removal' : 'Click to stage allocation'}</div>`
    : '';
  const metaFooter = `<div class="tt-meta-footer mono">#${node.id}${node.string_id ? ` · ${escapeHtml(node.string_id)}` : ''}</div>`;

  return `
    <div class="tt-header">
      <div class="tt-heading">
        <div class="tt-title">${escapeHtml(node.name || `Node #${node.id}`)}</div>
        <div class="tt-sub">${escapeHtml(spec.label)}</div>
      </div>
      <span class="badge badge-${cov.tone} tt-cov-badge" title="PoB2 model coverage">PoB2: ${cov.text}</span>
    </div>
    ${statusBadge ? `<div class="tt-badges">${statusBadge}</div>` : ''}
    ${statsHtml}
    ${constraintsHtml}
    ${anointHtml}
    ${variantHtml}
    ${jewelHtml}
    ${progHtml}
    ${previewHint}
    ${metaFooter}
  `;
}

export function buildPreviewHudHtml({
  pendingAddCount,
  pendingRemoveCount,
  previewEval,
  previewLoading,
  previewError,
}) {
  const ev = previewEval;
  const d = ev?.deltas || {};
  const legalTone = ev ? (ev.legal ? 'good' : 'bad') : 'neutral';
  const legalText = previewLoading ? 'EVALUATING...' : ev ? (ev.legal ? 'LEGAL' : 'ILLEGAL') : 'PENDING';
  const saveLabel = 'Save to Live';
  const saveTitle = 'Save updated live passive tree to live.toml (never modifies spec.toml)';
  const violationsHtml =
    ev?.violations?.length
      ? `<ul class="preview-violations">${ev.violations.map((v) => `<li><code>${escapeHtml(v.code)}</code>: ${escapeHtml(v.message)}</li>`).join('')}</ul>`
      : previewError
        ? `<div class="preview-err">${escapeHtml(previewError)}</div>`
        : '';

  return `
    <div class="preview-hud-header">
      <div class="preview-hud-title">
        <span class="badge badge-${legalTone}">${legalText}</span>
        <span>+${pendingAddCount} / -${pendingRemoveCount} nodes</span>
        <span class="mono">(${ev?.points_delta >= 0 ? '+' : ''}${ev?.points_delta ?? pendingAddCount - pendingRemoveCount} pts)</span>
      </div>
      <div class="preview-hud-actions">
        <button type="button" class="btn btn-xs btn-primary" data-action="apply-preview" ${previewLoading || (ev && !ev.legal) ? 'disabled' : ''} title="${escapeHtml(saveTitle)}">${escapeHtml(saveLabel)}</button>
        <button type="button" class="btn btn-xs" data-action="clear-preview">Clear Preview</button>
      </div>
    </div>
    ${ev ? `
      <div class="preview-deltas mono">
        <div class="delta-chip"><span>DPS</span><strong class="${(d.full_dps || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.full_dps, d.full_dps_pct)}</strong></div>
        <div class="delta-chip"><span>EHP</span><strong class="${(d.total_ehp || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.total_ehp, d.total_ehp_pct)}</strong></div>
        <div class="delta-chip"><span>Phys Max</span><strong>${formatSignedDelta(d.phys_max_hit)}</strong></div>
        <div class="delta-chip"><span>Life / ES</span><strong>${formatSignedDelta(d.life)} / ${formatSignedDelta(d.energy_shield)}</strong></div>
        <div class="delta-chip"><span>Spirit / Mana</span><strong>${formatSignedDelta(d.spirit_unreserved)} / ${formatSignedDelta(d.mana_unreserved)}</strong></div>
      </div>
    ` : ''}
    ${violationsHtml}
  `;
}

const badgeTextWidthCache = new Map();

export function drawProgressionStepBadges(ctx, badgeQueue) {
  if (!badgeQueue || badgeQueue.length === 0) return;
  badgeQueue.sort((a, b) => b.priority - a.priority);
  ctx.save();
  ctx.font = '700 10px ui-monospace, SFMono-Regular, Menlo, monospace';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const placed = [];
  const boxH = 14;

  for (let i = 0; i < badgeQueue.length; i += 1) {
    const item = badgeQueue[i];
    if (item.isTarget) {
      ctx.beginPath();
      ctx.arc(item.cx, item.cy, item.ringR, 0, Math.PI * 2);
      ctx.strokeStyle = '#34d399';
      ctx.lineWidth = 2.5;
      ctx.stroke();
    }
    const text = item.text;
    if (!text) continue;
    let measured = badgeTextWidthCache.get(text);
    if (measured === undefined) {
      measured = ctx.measureText(text).width;
      if (badgeTextWidthCache.size > 256) badgeTextWidthCache.clear();
      badgeTextWidthCache.set(text, measured);
    }
    const boxW = Math.max(20, measured + 8);
    const x1 = item.bx;
    const y1 = item.by - boxH / 2;
    const x2 = x1 + boxW;
    const y2 = y1 + boxH;
    if (!item.isTarget && placed.some((b) => x1 - 2 < b.x2 && x2 + 2 > b.x1 && y1 - 2 < b.y2 && y2 + 2 > b.y1)) {
      continue;
    }
    placed.push({ x1, y1, x2, y2 });
    ctx.beginPath();
    if (ctx.roundRect) ctx.roundRect(x1, y1, boxW, boxH, 3);
    else ctx.rect(x1, y1, boxW, boxH);
    ctx.fillStyle = item.isTarget
      ? 'rgba(5, 150, 105, 0.94)'
      : item.allocated
        ? 'rgba(14, 16, 17, 0.92)'
        : 'rgba(19, 21, 22, 0.78)';
    ctx.fill();
    ctx.strokeStyle = item.isTarget
      ? '#34d399'
      : item.isQuest
        ? 'rgba(245, 185, 66, 0.85)'
        : item.allocated
          ? 'rgba(226, 188, 103, 0.72)'
          : 'rgba(150, 153, 154, 0.45)';
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.fillStyle = item.isTarget ? '#ecfdf5' : item.allocated ? '#f8fafc' : '#bcc2c5';
    ctx.fillText(text, x1 + boxW / 2, y1 + boxH / 2 + 0.5);
  }
  ctx.restore();
}
