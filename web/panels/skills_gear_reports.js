import {
  escapeHtml,
  formatCompactNumber,
  formatSignedDelta,
  formatVerdictBadge,
  parseRawItemHeader,
} from '../core.js';
import { renderGemIconHtml, renderItemThumbHtml } from '../game_assets.js';
import { MILESTONE_LABELS, getMilestoneMeta } from '../milestones.js';
import { slotToSilhouetteKind } from './gear_paperdoll.js';

export function renderItemEvalResultHtml(itemEvalResult, { itemDraftText = '', itemDraftSlot = '' } = {}) {
  if (!itemEvalResult) return '';
  const verdict = itemEvalResult.verdict || (itemEvalResult.has_unparsed_lines ? 'warning' : 'sidegrade');
  const report = itemEvalResult.report || itemEvalResult;
  const badge = formatVerdictBadge(verdict);
  const sets = report.weapon_sets || [];
  const unparsed = report.unparsed_lines || [];
  const altSlots = report.alternate_slot_comparisons || [];
  const parsedDraft = parseRawItemHeader(itemDraftText);
  const itemThumb = renderItemThumbHtml({
    title: report.item_name || parsedDraft.title,
    baseName: report.base_type || parsedDraft.baseName || report.item_name,
    rarity: parsedDraft.rarity,
    slotKind: slotToSilhouetteKind(report.resolved_slot || itemDraftSlot),
    raw: itemDraftText,
    size: 'sm',
  });

  return `
    <div class="subcard eval-result-card">
      <div class="card-header-row">
        <div class="inline-join">
          ${itemThumb}
          <div>
            <strong>${escapeHtml(report.item_name || 'Evaluated Item')}</strong>
            <span class="muted">→ ${escapeHtml(report.resolved_slot || 'Unknown Slot')}</span>
            ${report.replaced_item ? `<span class="muted">(vs ${escapeHtml(report.replaced_item)})</span>` : ''}
          </div>
        </div>
        <span class="badge badge-${badge.tone}">${badge.text}</span>
      </div>
      ${sets
        .map(
          (ws) => `
        <div class="ws-delta-row mono">
          <span class="badge badge-neutral">WS ${ws.weapon_set}</span>
          <span>DPS: <strong class="${(ws.dps?.full_dps?.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(ws.dps?.full_dps?.delta, ws.dps?.full_dps?.pct)}</strong></span>
          <span>EHP: <strong class="${(ws.max_hits?.total_ehp?.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(ws.max_hits?.total_ehp?.delta, ws.max_hits?.total_ehp?.pct)}</strong></span>
          <span>Phys: <strong>${formatSignedDelta(ws.max_hits?.physical?.delta)}</strong></span>
          <span>Res F/C/L/Ch: <strong>${formatSignedDelta(ws.resists?.fire?.delta)}/${formatSignedDelta(ws.resists?.cold?.delta)}/${formatSignedDelta(ws.resists?.lightning?.delta)}/${formatSignedDelta(ws.resists?.chaos?.delta)}</strong></span>
          <span>Spirit: <strong>${formatSignedDelta(ws.spirit?.spirit_unreserved?.delta)}</strong></span>
          ${ws.attributes && !ws.attributes.requirements_met_after ? `<span class="badge badge-bad">Attr Deficit: ${escapeHtml((ws.attributes.deficits_after || []).join(', '))}</span>` : ''}
        </div>
      `
        )
        .join('')}
      ${altSlots.length ? `<div class="muted small-code">Alternate slots: ${altSlots.map((a) => `${escapeHtml(a.slot)} (DPS ${formatSignedDelta(a.dps_delta_pct, null, '%')})`).join(' · ')}</div>` : ''}
      ${(report.warnings || []).map((w) => `<div class="alert alert-warn">${escapeHtml(w)}</div>`).join('')}
      ${unparsed.length ? `<div class="alert alert-warn"><strong>Unparsed lines (${unparsed.length}):</strong><ul>${unparsed.map((u) => `<li><code>${escapeHtml(u)}</code></li>`).join('')}</ul></div>` : ''}
    </div>
  `;
}

export function renderSupportReportHtml(supportReport, currentOverview) {
  if (!supportReport) return '';
  const rows = supportReport.rankings || [];
  const ms = supportReport.milestone || currentOverview?.milestone || 'endgame';
  const meta = getMilestoneMeta(ms);
  const tierBadge = meta.allowLineage ? 'All Tiers' : `Supports ≤ T${meta.maxSupportTier}`;
  return `
    <div class="card">
      <div class="card-header-row">
        <h3 class="subhead">Support Rankings · Group #${supportReport.group_index} (${escapeHtml(supportReport.group_label || 'Active')})</h3>
        <span class="inline-join"><span class="badge badge-info">${escapeHtml(MILESTONE_LABELS[ms] || ms)} · ${tierBadge}</span><span class="muted mono">${supportReport.evaluated_count}/${supportReport.compatible_count}</span></span>
      </div>
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr><th scope="col">#</th><th scope="col">Support</th><th scope="col">Full DPS Δ</th><th scope="col">Spirit</th><th scope="col">Mana/s</th><th scope="col">Flags</th></tr>
          </thead>
          <tbody>
            ${rows
              .map((r) => {
                const cov = formatVerdictBadge(r.coverage_status || 'full');
                const d = r.full_dps || r.combined_dps || {};
                return `
                  <tr>
                    <td class="mono">${r.rank}</td>
                    <td>
                      <span class="inline-join">
                        ${renderGemIconHtml({ id: r.gem_id || r.id || '', name: r.name }, { isSupport: true, size: 'xs' })}
                        <strong>${escapeHtml(r.name)}</strong>
                        <span class="badge badge-${cov.tone}">${cov.text}</span>
                      </span>
                    </td>
                    <td class="mono ${(d.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.delta, d.pct)}</td>
                    <td class="mono">${r.spirit_cost_delta > 0 ? `-${r.spirit_cost_delta}` : '0'}</td>
                    <td class="mono">${formatSignedDelta(r.mana_per_second_cost?.delta)}</td>
                    <td>
                      ${r.conditional_padding ? `<span class="badge badge-warn" title="${escapeHtml((r.conditional_lines || []).join('; '))}">CONDITIONAL</span>` : ''}
                      ${!r.attributes_met_after ? `<span class="badge badge-bad">ATTR</span>` : ''}
                      ${!r.spirit_non_negative_after ? `<span class="badge badge-bad">SPIRIT</span>` : ''}
                    </td>
                  </tr>
                `;
              })
              .join('')}
          </tbody>
        </table>
      </div>
    </div>
  `;
}

export function renderSensitivityReportHtml(sensitivityReport, currentOverview) {
  if (!sensitivityReport) return '';
  const probes = sensitivityReport.probes || [];
  const ms = sensitivityReport.milestone || currentOverview?.milestone || 'endgame';
  return `
    <div class="subcard">
      <div class="card-header-row">
        <h3 class="subhead">Affix Sensitivity (WS ${sensitivityReport.weapon_set} · ${escapeHtml(MILESTONE_LABELS[ms] || ms)})</h3>
        <span class="muted mono">Base DPS ${formatCompactNumber(sensitivityReport.baseline_full_dps)} · EHP ${formatCompactNumber(sensitivityReport.baseline_total_ehp)}</span>
      </div>
      <div class="table-wrap">
        <table class="data-table">
          <thead>
            <tr><th scope="col">#</th><th scope="col">Probe Affix</th><th scope="col">Axis</th><th scope="col">DPS Δ%</th><th scope="col">EHP Δ%</th><th scope="col">Phys Max Δ%</th></tr>
          </thead>
          <tbody>
            ${probes
              .map(
                (p) => `
              <tr>
                <td class="mono">${p.rank}</td>
                <td><strong>${escapeHtml(p.label)}</strong><div class="muted small-code">${escapeHtml(p.mod_line)}</div></td>
                <td><span class="badge badge-neutral">${escapeHtml(p.category)}</span></td>
                <td class="mono ${(p.dps_gain_pct || 0) > 0 ? 'tone-good' : ''}">${Number(p.dps_gain_pct || 0).toFixed(2)}%</td>
                <td class="mono ${(p.ehp_gain_pct || 0) > 0 ? 'tone-good' : ''}">${Number(p.ehp_gain_pct || 0).toFixed(2)}%</td>
                <td class="mono">${Number(p.phys_max_hit_gain_pct || 0).toFixed(2)}%</td>
              </tr>
            `
              )
              .join('')}
          </tbody>
        </table>
      </div>
    </div>
  `;
}
