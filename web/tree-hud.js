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
import { MILESTONE_LABELS } from './milestones.js';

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
  const msKey = activeMilestone || overview?.milestone || '';
  if (alloc.isNewInAct && msKey) {
    statusBadge += `<span class="badge badge-info">New in ${escapeHtml(MILESTONE_LABELS[msKey] || msKey)}</span>`;
  } else if (alloc.allocated && alloc.firstMilestone) {
    statusBadge += `<span class="badge badge-neutral">Since ${escapeHtml(MILESTONE_LABELS[alloc.firstMilestone] || alloc.firstMilestone)}</span>`;
  } else if (alloc.isFuturePlanned && alloc.firstMilestone) {
    statusBadge += `<span class="badge badge-warn">Planned: ${escapeHtml(MILESTONE_LABELS[alloc.firstMilestone] || alloc.firstMilestone)}</span>`;
  }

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
  isLiveView,
  activeMilestone = null,
  isTargetMilestone = true,
}) {
  const ev = previewEval;
  const d = ev?.deltas || {};
  const legalTone = ev ? (ev.legal ? 'good' : 'bad') : 'neutral';
  const legalText = previewLoading ? 'EVALUATING...' : ev ? (ev.legal ? 'LEGAL' : 'ILLEGAL') : 'PENDING';
  const msLabel = activeMilestone ? MILESTONE_LABELS[activeMilestone] || activeMilestone : '';
  const saveLabel = !isTargetMilestone && msLabel ? `Save ${msLabel} Split` : 'Apply & Save';
  const saveTitle = isLiveView
    ? 'Switch to Planned spec to save tree edits'
    : !isTargetMilestone && activeMilestone
      ? `Save edits to spec.${activeMilestone}.toml without overwriting spec.toml`
      : 'Save updated passive tree to spec.toml';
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
        <button type="button" class="btn btn-xs btn-primary" data-action="apply-preview" ${previewLoading || isLiveView || (ev && !ev.legal) ? 'disabled' : ''} title="${escapeHtml(saveTitle)}">${escapeHtml(saveLabel)}</button>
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
