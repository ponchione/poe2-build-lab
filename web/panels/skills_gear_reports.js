import {
  escapeHtml,
  formatCompactNumber,
  formatSignedDelta,
  formatVerdictBadge,
  parseRawItemHeader,
} from '../core.js';
import { renderGemIconHtml, renderItemThumbHtml } from '../game_assets.js';
import { renderBaselineBadgeHtml } from '../live_state.js';
import { MILESTONE_LABELS, getMilestoneMeta } from '../milestones.js';
import { renderClipboardInsightCardHtml } from './copilot_insights.js';
import { slotToSilhouetteKind } from './gear_paperdoll.js';

export function renderItemEvalResultHtml(
  itemEvalResult,
  { itemDraftText = '', itemDraftSlot = '', isOffline = false, equipping = false } = {}
) {
  if (!itemEvalResult) return '';
  if (itemEvalResult.result_kind === 'insight' && itemEvalResult.insight) {
    return renderClipboardInsightCardHtml(itemEvalResult.insight, { idPrefix: 'tester' });
  }
  const verdict = itemEvalResult.verdict || (itemEvalResult.has_unparsed_lines ? 'warning' : 'sidegrade');
  const report = itemEvalResult.report || itemEvalResult;
  const badge = formatVerdictBadge(verdict);
  const provBadge = renderBaselineBadgeHtml({
    baselineSource: report.baseline_source,
    baselineLevel: report.baseline_level,
  });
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
  const canEquip = !isOffline && Boolean(String(itemDraftText || '').trim());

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
        <span class="inline-join">
          ${provBadge}
          <span class="badge badge-${badge.tone}">${badge.text}</span>
          ${canEquip ? `<button type="button" class="btn btn-xs btn-gold" data-action="equip-eval-item" ${equipping ? 'disabled' : ''}>${equipping ? 'Equipping...' : 'Equip to Live'}</button>` : ''}
        </span>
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

const ITEM_TESTER_BASE_SLOTS = [
  'Weapon 1', 'Weapon 2', 'Weapon 1 Swap', 'Weapon 2 Swap', 'Weapon 1 Set 3', 'Weapon 2 Set 3',
  'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Amulet', 'Ring 1', 'Ring 2', 'Ring 3', 'Belt',
  'Flask 1', 'Flask 2', 'Charm 1', 'Charm 2', 'Charm 3', "Prospero's Coin 1", "Prospero's Coin 2",
];

export function renderItemTesterDrawerHtml({
  drawerOpen,
  isOffline,
  disabledAttr,
  loadingAction,
  itemDraftText,
  itemDraftSlot,
  itemEvalResult,
  jewelNodeIds = [],
}) {
  const slotOptions = [
    ...ITEM_TESTER_BASE_SLOTS,
    ...jewelNodeIds.map((nid) => `Jewel ${nid}`),
  ];
  return `
    <details class="card drawer-card" data-item-tester-drawer${drawerOpen ? ' open' : ''}>
      <summary class="drawer-summary">
        <span class="card-title">Raw PoE 2 Item Tester (Ctrl+C)</span>
        <span class="muted small-code">${itemEvalResult ? 'Result ready' : 'Test vs Live'}</span>
      </summary>
      <div class="drawer-body">
        <form class="item-eval-form" data-item-eval-form>
          <textarea class="textarea mono" rows="6" name="raw_text" placeholder="Paste raw PoE 2 Ctrl+C / Ctrl+Alt+C text (Gear, Waystone, Tablet, Gem, Uncut Gem, or Rune/Soul Core)" ${isOffline ? 'disabled' : ''}>${escapeHtml(itemDraftText)}</textarea>
          <div class="form-row-between">
            <label class="inline-field">
              <span>Override Slot</span>
              <select class="select select-sm" name="slot" ${isOffline ? 'disabled' : ''}>
                <option value="">Auto-detect from Item Class</option>
                ${slotOptions.map((s) => `<option value="${escapeHtml(s)}" ${itemDraftSlot === s ? 'selected' : ''}>${escapeHtml(s)}</option>`).join('')}
              </select>
            </label>
            <button type="submit" class="btn btn-sm btn-gold" ${disabledAttr} ${loadingAction === 'item' ? 'disabled' : ''}>
              ${loadingAction === 'item' ? 'Evaluating...' : 'Evaluate vs Live'}
            </button>
          </div>
        </form>
        ${renderItemEvalResultHtml(itemEvalResult, {
          itemDraftText,
          itemDraftSlot,
          isOffline,
          equipping: loadingAction === 'equip',
        })}
      </div>
    </details>
  `;
}

export function renderSupportRankToolbarHtml({
  groupOptions = [],
  selectedGroupIndex = 1,
  statSets = [],
  effectiveStatSet = 1,
  groupSupports = [],
  selectedReplaceGemIndex = null,
  disabledAttr = '',
  loadingAction = null,
} = {}) {
  if (!groupOptions.length) return '';
  return `
    <select class="select select-sm" data-support-group-select aria-label="Socket group for support ranking">
      ${groupOptions.map((opt) => `<option value="${opt.group_index}" ${opt.group_index === selectedGroupIndex ? 'selected' : ''}>#${opt.group_index} ${escapeHtml(opt.label)}</option>`).join('')}
    </select>
    ${statSets.length > 1 ? `
      <select class="select select-sm" data-support-stat-set-select aria-label="Skill stat set for support ranking">
        ${statSets.map((ss) => `<option value="${ss.index}" ${ss.index === effectiveStatSet ? 'selected' : ''}>${escapeHtml(ss.label)}</option>`).join('')}
      </select>
    ` : ''}
    ${groupSupports.length ? `
      <select class="select select-sm" data-support-slot-select aria-label="Support ranking slot mode">
        <option value="" ${!selectedReplaceGemIndex ? 'selected' : ''}>+ Add support</option>
        ${groupSupports.map((s) => `<option value="${s.gem_index}" ${Number(selectedReplaceGemIndex) === Number(s.gem_index) ? 'selected' : ''}>Replace: ${escapeHtml(s.name)}</option>`).join('')}
      </select>
    ` : ''}
    <button type="button" class="btn btn-sm btn-primary" data-action="rank-supports" ${disabledAttr} ${loadingAction === 'supports' ? 'disabled' : ''}>
      ${loadingAction === 'supports' ? 'Ranking...' : 'Rank Supports'}
    </button>
  `;
}

export function renderSupportReportHtml(
  supportReport,
  currentOverview,
  { instanceId = 1, supportTarget = null, isOffline = false, loadingAction = null } = {}
) {
  if (!supportReport) return '';
  const rows = supportReport.rankings || [];
  const ms = supportReport.milestone || currentOverview?.milestone || 'endgame';
  const meta = getMilestoneMeta(ms);
  const tierBadge = meta.allowLineage ? 'All Tiers' : `Supports ≤ T${meta.maxSupportTier}`;
  const headingId = `support-rankings-head-${instanceId}`;
  const isOptional = Boolean(supportTarget?.optional);
  const activeGroups = currentOverview?.skill_roadmap?.active_groups || [];
  const grp = isOptional
    ? null
    : activeGroups.find((g) => g.group_index === supportReport.group_index);
  const replacedSup =
    supportReport.replace_gem_index && grp
      ? (grp.supports || []).find(
          (s) => Number(s.gem_index) === Number(supportReport.replace_gem_index)
        )
      : null;
  const statSetLabel = supportReport.active_stat_set_label || '';
  const activeSetIdx = Number(supportReport.active_stat_set_index || 1);
  const availableSets = Array.isArray(supportReport.available_stat_sets)
    ? supportReport.available_stat_sets
    : [];
  const otherSets = availableSets.filter((s) => Number(s.index) !== activeSetIdx);
  const modeLabel = isOptional
    ? 'Optional skill preview (not added to spec.toml)'
    : replacedSup
      ? `Replacing ${replacedSup.name}`
      : supportReport.replace_gem_index
        ? `Replacing #${supportReport.replace_gem_index}`
        : 'Add Support';
  const titleParts = [
    supportTarget?.name || supportReport.group_label || grp?.active_name || 'Active',
  ];
  if (statSetLabel && availableSets.length > 1) titleParts.push(statSetLabel);
  const scopePrefix = isOptional ? 'Optional' : `Group #${supportReport.group_index}`;
  const dpsColLabel = supportReport.metric === 'full_dps' ? 'Full DPS Δ' : 'Comb DPS Δ';
  const statSetSwitcherHtml =
    availableSets.length > 1
      ? `<div class="segmented support-statset-bar" role="group" aria-label="Skill stat set">${availableSets
          .map(
            (s) =>
              `<button type="button" class="seg-btn ${Number(s.index) === activeSetIdx ? 'active' : ''}" data-report-stat-set="${Number(s.index)}" aria-pressed="${Number(s.index) === activeSetIdx}" ${isOffline || loadingAction === 'supports' ? 'disabled' : ''}>${escapeHtml(s.label)}</button>`
          )
          .join('')}</div>`
      : '';
  const optionalCaveatHtml =
    isOptional && Number(supportTarget.unparsed_count || 0) > 0
      ? `<div class="alert alert-warn">PoB2 caveat: ${escapeHtml(titleParts[0])} has ${Number(supportTarget.unparsed_count)} unparsed line(s) — rankings reflect parsed PoB2 damage and cost only.</div>`
      : '';

  return `
    <div class="card">
      <div class="card-header-row">
        <div>
          <h3 id="${headingId}" class="subhead">Support Rankings · ${scopePrefix} (${escapeHtml(titleParts.join(' · '))})</h3>
          <div class="muted small-code">
            ${escapeHtml(modeLabel)}${otherSets.length ? ` · Other stat sets: ${escapeHtml(otherSets.map((s) => s.label).join(', '))}` : ''}
          </div>
        </div>
        <span class="inline-join">
          ${statSetSwitcherHtml}
          <span class="badge badge-info">${escapeHtml(MILESTONE_LABELS[ms] || ms)} · ${tierBadge}</span>
          <span class="muted mono">${supportReport.evaluated_count}/${supportReport.compatible_count}</span>
        </span>
      </div>
      ${optionalCaveatHtml}
      <div class="table-wrap" tabindex="0" role="region" aria-labelledby="${headingId}">
        <table class="data-table">
          <thead>
            <tr><th scope="col">#</th><th scope="col">Support</th><th scope="col">${dpsColLabel}</th><th scope="col">Spirit</th><th scope="col">Mana/s</th><th scope="col">Flags</th></tr>
          </thead>
          <tbody>
            ${rows
              .map((r) => {
                const cov = formatVerdictBadge(r.coverage_status || 'full');
                const d =
                  (supportReport.metric === 'full_dps' ? r.full_dps : r.combined_dps) ||
                  r.full_dps ||
                  r.combined_dps ||
                  {};
                const isEquipped = Boolean(
                  replacedSup &&
                    (r.gem_id === replacedSup.id ||
                      String(r.name || '').toLowerCase() === String(replacedSup.name || '').toLowerCase())
                );
                return `
                  <tr>
                    <td class="mono">${r.rank}</td>
                    <td>
                      <span class="inline-join">
                        ${renderGemIconHtml({ id: r.gem_id || r.id || '', name: r.name }, { isSupport: true, size: 'xs' })}
                        <strong>${escapeHtml(r.name)}</strong>
                        <span class="badge badge-${cov.tone}">${cov.text}</span>
                        ${isEquipped ? `<span class="badge badge-gold">EQUIPPED</span>` : ''}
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

const STAT_PRIORITY_SLOT_LABELS = {
  'Weapon 1': 'Main Hand', 'Weapon 2': 'Off Hand', 'Weapon 1 Swap': 'Main Hand', 'Weapon 2 Swap': 'Off Hand',
  'Weapon 1 Set 3': 'Main Hand', 'Weapon 2 Set 3': 'Off Hand',
};

const STAT_PRIORITY_ACTION_LABELS = { add: 'Add', upgrade: 'Upgrade', swap: 'Swap' };

function formatAffixGain(affix) {
  const parts = [];
  if (affix.dps_gain_pct > 0) parts.push(`DPS +${Number(affix.dps_gain_pct).toFixed(1)}%`);
  if (affix.ehp_gain_pct > 0) parts.push(`EHP +${Number(affix.ehp_gain_pct).toFixed(1)}%`);
  return parts.join(' · ');
}

function formatSlotSource(slot) {
  if (slot.note === 'empty') return 'Empty';
  if (slot.note === 'unique') return 'Unique';
  if (slot.note === 'corrupted') return 'Corrupted';
  if (slot.note) return slot.note;
  if (!slot.equipped) return 'Empty · affixes any base rolls';
  const p = slot.open_prefixes;
  const s = slot.open_suffixes;
  if (p == null || s == null) return slot.base || '';
  if (p === 0 && s === 0) return `${slot.base} · full`;
  return `${slot.base} · ${p} ${p === 1 ? 'prefix' : 'prefixes'}, ${s} ${s === 1 ? 'suffix' : 'suffixes'} open`;
}

function formatReplaces(replaces) {
  if (!replaces?.length) return '';
  return `replaces ${replaces.map((r) => (r.lines || []).join(' / ')).join(' or ')}`;
}

function renderAffixMetaHtml(affix) {
  const action = STAT_PRIORITY_ACTION_LABELS[affix.action] || 'Add';
  const replaces = formatReplaces(affix.replaces);
  return `<div class="stat-priority-meta"><span class="badge badge-neutral">${escapeHtml(action)}</span>${replaces ? `<span class="muted">${escapeHtml(replaces)}</span>` : ''}</div>`;
}

function renderSlotPriorityHtml(slot) {
  const label = STAT_PRIORITY_SLOT_LABELS[slot.slot] || slot.slot;
  const source = formatSlotSource(slot);
  const locked = slot.note === 'unique' || slot.note === 'corrupted';
  const affixes = (slot.affixes || []).slice(0, 5);
  const rows = affixes.length
    ? affixes.map((a) => `<li><span class="stat-priority-line">${escapeHtml((a.lines || []).join(' / '))}</span>${renderAffixMetaHtml(a)}<span class="mono tone-good">${escapeHtml(formatAffixGain(a))}</span></li>`).join('')
    : `<li class="muted">${locked ? "Can't be modified. Compare a replacement with Test Item." : slot.note ? 'Equip an item to rank this slot' : 'No affix moves DPS or EHP here'}</li>`;
  return `<section class="stat-priority-slot" aria-label="${escapeHtml(label)} stat priority"><div class="stat-priority-head"><strong>${escapeHtml(label)}</strong><span class="muted">${escapeHtml(source || '')}</span></div><ol class="stat-priority-list">${rows}</ol></section>`;
}

export function renderStatPriorityHtml(report, currentOverview, { loading = false } = {}) {
  if (!report) {
    return loading ? `<div class="subcard muted" role="status">Ranking affixes for each slot with PoB2...</div>` : '';
  }
  const probes = report.probes || [];
  const slots = report.slots || [];
  const nextUpgrades = report.next_upgrades || [];
  const emptySlots = slots.filter((s) => s.equipped === false && !s.note).map((s) => STAT_PRIORITY_SLOT_LABELS[s.slot] || s.slot);
  const nextRows = nextUpgrades.length
    ? nextUpgrades.map((u) => {
        const label = STAT_PRIORITY_SLOT_LABELS[u.slot] || u.slot;
        return `<li><span class="stat-priority-line"><strong>${escapeHtml(label)}</strong> ${escapeHtml((u.lines || []).join(' / '))}</span>${renderAffixMetaHtml(u)}<span class="mono tone-good">${escapeHtml(formatAffixGain(u))}</span></li>`;
      }).join('')
    : '<li class="muted">No single affix change gains 0.05% or more.</li>';
  const nextSection = `<div class="stat-priority-next"><h4 class="subhead">Next upgrades</h4><ol class="stat-priority-list">${nextRows}</ol>${emptySlots.length ? `<p class="muted">Empty: ${escapeHtml(emptySlots.join(', '))}</p>` : ''}</div>`;
  const ms = report.milestone || currentOverview?.milestone || 'endgame';
  const level = currentOverview?.spec?.character?.level;
  return `
    <div class="subcard">
      <div class="card-header-row">
        <h3 class="subhead">Stat Priority (WS ${report.weapon_set} · ${escapeHtml(MILESTONE_LABELS[ms] || ms)})${loading ? ' <span class="badge badge-neutral">Updating</span>' : ''}</h3>
        <span class="muted">Best roll each slot can get${level ? ` at Lv ${level}` : ''}, measured by PoB2 against the item you wear. Movement speed, mana and rarity score 0, so check what a swap replaces.</span>
      </div>
      ${(currentOverview?.spec?.skills || []).some((g) => g.enabled !== false) ? '' : '<p class="muted">No skill on the live sheet yet, so slots are ranked by EHP only. Scan your gear or paste a PoB2 code to rank damage too.</p>'}
      ${nextSection}
      <div class="stat-priority-grid">${slots.map(renderSlotPriorityHtml).join('')}</div>
      <details class="stat-priority-overall">
        <summary>Overall stat weights · Base DPS ${formatCompactNumber(report.baseline_full_dps)} · EHP ${formatCompactNumber(report.baseline_total_ehp)}</summary>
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
      </details>
    </div>
  `;
}
