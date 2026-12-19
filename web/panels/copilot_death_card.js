import { escapeHtml, formatSignedDelta, formatVerdictBadge, isInfiniteValue } from '../core.js';
import { renderItemThumbHtml } from '../game_assets.js';
import { renderBaselineBadgeHtml } from '../live_state.js';
import { MILESTONE_SHORT_LABELS } from '../milestones.js';
import { slotToSilhouetteKind } from './gear_paperdoll.js';
import { renderDeathScreenshotHtml } from './copilot_quests.js';

export const QUICK_DEATH_DAMAGE_TAGS = Object.freeze([
  { value: 'physical', label: 'Phys' }, { value: 'fire', label: 'Fire' }, { value: 'cold', label: 'Cold' },
  { value: 'lightning', label: 'Light' }, { value: 'chaos', label: 'Chaos' }, { value: 'bleed', label: 'Bleed' },
  { value: 'poison', label: 'Poison' }, { value: 'ignite', label: 'Ignite' }, { value: 'freeze', label: 'Freeze' },
  { value: 'shock', label: 'Shock' }, { value: 'electrocute', label: 'Elec' }, { value: 'stun', label: 'Stun' },
]);

export function resolveDeathEntryKey(entry) {
  if (!entry || typeof entry !== 'object') return '';
  return String(entry.id || entry.timestamp_utc || '').trim();
}

function formatDeathShortTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function renderDeathCardHtml(
  d,
  {
    isOffline = false,
    hasUpdateCallback = false,
    hasLiveSpec = null,
    updatingDeathId = null,
    expandedTagDeathId = null,
    editingDeathId = null,
    highlightedDeathId = null,
    screenshotUrl = null,
  } = {}
) {
  const entryKey = resolveDeathEntryKey(d);
  const dmg = String(d.damage_type || 'unknown').toLowerCase();
  const kind = String(d.kind || 'hit').toLowerCase();
  const isUnknown = dmg === 'unknown';
  const isUpdating = Boolean(entryKey && updatingDeathId === entryKey);
  const canEdit = !isOffline && hasUpdateCallback && Boolean(entryKey);
  const showTagger = canEdit && (isUnknown || expandedTagDeathId === entryKey);
  const showEditForm = canEdit && editingDeathId === entryKey;
  const isHighlighted = Boolean(entryKey && highlightedDeathId === entryKey);
  const provBadge = renderBaselineBadgeHtml({
    baselineSource: d.baseline_source,
    baselineLevel: d.baseline_level,
    hasLiveSpec,
  });

  const taggerHtml = showTagger
    ? `
      <div class="death-quick-tagger" data-death-tagger="${escapeHtml(entryKey)}">
        <div class="death-tagger-head">
          <span>${isUpdating ? 'Re-analyzing Pass 4 floors...' : 'Tag fatal damage (optional, from PoE 2 Death Summary)'}</span>
          <div class="inline-join">
            <button type="button" class="chip-btn death-tag-chip ${kind === 'hit' ? 'active' : ''}" data-death-tag-kind="hit" data-death-id="${escapeHtml(entryKey)}" aria-pressed="${kind === 'hit'}" ${isUpdating ? 'disabled' : ''}>Hit</button>
            <button type="button" class="chip-btn death-tag-chip ${kind === 'dot' ? 'active' : ''}" data-death-tag-kind="dot" data-death-id="${escapeHtml(entryKey)}" aria-pressed="${kind === 'dot'}" ${isUpdating ? 'disabled' : ''}>DoT</button>
          </div>
        </div>
        <div class="death-tag-chips">
          ${QUICK_DEATH_DAMAGE_TAGS.map((tag) => `<button type="button" class="chip-btn death-tag-chip ${dmg === tag.value ? 'active' : ''}" data-death-tag-dmg="${tag.value}" data-death-id="${escapeHtml(entryKey)}" aria-pressed="${dmg === tag.value}" ${isUpdating ? 'disabled' : ''}>${escapeHtml(tag.label)}</button>`).join('')}
        </div>
      </div>
    `
    : '';

  const editFormHtml = showEditForm
    ? `
      <form class="death-inline-edit-form" data-death-edit-form="${escapeHtml(entryKey)}">
        <label class="field">
          <span>Source / Boss Move</span>
          <input type="text" name="source" class="input input-sm" required value="${escapeHtml(d.source || '')}" ${isUpdating ? 'disabled' : ''} />
        </label>
        <label class="field">
          <span>Area Mods (comma-separated)</span>
          <input type="text" name="area_mods" class="input input-sm" value="${escapeHtml((d.area_mods || []).join(', '))}" placeholder="e.g. -12% max res, extra chaos" ${isUpdating ? 'disabled' : ''} />
        </label>
        <label class="field">
          <span>Notes</span>
          <input type="text" name="notes" class="input input-sm" value="${escapeHtml(d.notes || '')}" placeholder="Optional positioning / flask notes" ${isUpdating ? 'disabled' : ''} />
        </label>
        <div class="form-row-end">
          <button type="button" class="btn btn-xs" data-cancel-death-edit="${escapeHtml(entryKey)}" ${isUpdating ? 'disabled' : ''}>Cancel</button>
          <button type="submit" class="btn btn-xs btn-primary" ${isUpdating ? 'disabled' : ''}>${isUpdating ? 'Saving...' : 'Save Details'}</button>
        </div>
      </form>
    `
    : '';

  return `
    <div class="death-card ${isHighlighted ? 'is-highlighted' : ''}" data-death-card="${escapeHtml(entryKey)}">
      <div class="death-head">
        <div class="death-head-left">
          <span class="badge badge-${isUnknown ? 'warn' : 'bad'}">${escapeHtml(dmg.toUpperCase())}</span>
          <span class="badge badge-neutral">${escapeHtml(kind.toUpperCase())}</span>
          ${d.milestone ? `<span class="badge badge-info">${escapeHtml(MILESTONE_SHORT_LABELS[d.milestone] || d.milestone)}</span>` : ''}
          ${d.auto_logged ? `<span class="badge badge-accent">AUTO</span>` : ''}
          ${provBadge}
          <strong>${escapeHtml(d.source || 'Unknown Source')}</strong>
        </div>
        <div class="inline-join">
          ${canEdit ? `<button type="button" class="btn btn-xs" data-toggle-death-edit="${escapeHtml(entryKey)}" aria-expanded="${showEditForm}">${showEditForm ? 'Close' : 'Edit'}</button>` : ''}
          ${canEdit && !isUnknown ? `<button type="button" class="btn btn-xs" data-toggle-death-tagger="${escapeHtml(entryKey)}" aria-expanded="${showTagger}">${showTagger ? 'Done' : 'Tag'}</button>` : ''}
          <span class="muted mono">${escapeHtml(formatDeathShortTime(d.timestamp_utc))}</span>
        </div>
      </div>
      ${(d.area_mods || []).length ? `<div class="death-mods">Area mods: ${d.area_mods.map((m) => `<span class="tag-chip">${escapeHtml(m)}</span>`).join(' ')}</div>` : ''}
      ${d.notes ? `<div class="death-notes">${escapeHtml(d.notes)}</div>` : ''}
      ${renderDeathScreenshotHtml(d, screenshotUrl)}
      ${(d.implicated_floors || []).length ? `
        <div class="death-floors">
          ${d.implicated_floors
            .map(
              (fl) => `
            <div class="floor-chip ${fl.floor_passed === false ? 'fail' : 'ok'}">
              <strong>${escapeHtml(fl.layer || fl.floor_key)}</strong>
              <span class="mono">${isInfiniteValue(fl.current_value) ? 'IMMUNE (CI)' : fl.current_value != null && Number.isFinite(Number(fl.current_value)) ? Math.round(Number(fl.current_value)).toLocaleString('en-US') : escapeHtml(fl.current_summary || '—')} (${escapeHtml(fl.floor_requirement || '')})</span>
            </div>
          `
            )
            .join('')}
        </div>
      ` : ''}
      ${d.recommendation ? `<div class="death-rec"><strong>Co-Pilot:</strong> ${escapeHtml(d.recommendation)}</div>` : ''}
      ${editFormHtml}
      ${taggerHtml}
    </div>
  `;
}

export function renderLootHistoryTableHtml(
  lootEvals,
  { allLootCount = 0, msLabel = '', hasLiveSpec = null, isOffline = false, canEquip = false, equippingLootId = null } = {}
) {
  if (!lootEvals.length) {
    return allLootCount > 0
      ? `<div class="panel-muted">No drops evaluated in ${escapeHtml(msLabel)} (${allLootCount} in other acts). Toggle "All acts" to view history.</div>`
      : `<div class="panel-muted">No evaluated drops yet. Copy an item in PoE 2 while Companion is live, or paste one in Skills &amp; Gear.</div>`;
  }
  const showEquipCol = !isOffline && canEquip;
  return `
    <div class="table-wrap loot-table-wrap" tabindex="0" role="region" aria-labelledby="loot-history-heading">
      <table class="data-table loot-table">
        <thead>
          <tr><th scope="col">Verdict</th><th scope="col">Item</th><th scope="col">Slot</th><th scope="col">DPS Δ</th><th scope="col">Phys Max Δ</th><th scope="col">EHP Δ</th>${showEquipCol ? '<th scope="col">Live</th>' : ''}</tr>
        </thead>
        <tbody>
          ${lootEvals
            .map((ev) => {
              const badge = formatVerdictBadge(ev.verdict);
              const unparsedCount = (ev.unparsed_lines || []).length;
              const warnings = ev.report?.warnings || [];
              const msPill = ev.milestone ? ` <span class="badge badge-info">${escapeHtml(MILESTONE_SHORT_LABELS[ev.milestone] || ev.milestone)}</span>` : '';
              const provPill = renderBaselineBadgeHtml({
                baselineSource: ev.baseline_source || ev.report?.baseline_source,
                baselineLevel: ev.baseline_level ?? ev.report?.baseline_level,
                hasLiveSpec,
              });
              const thumb = renderItemThumbHtml({ title: ev.item_name, baseName: ev.base_type || ev.item_name, slotKind: slotToSilhouetteKind(ev.slot), size: 'xs' });
              const canEquipRow = showEquipCol && Boolean(ev.raw_text);
              const isEquipping = Boolean(ev.id && equippingLootId === ev.id);
              return `
                <tr>
                  <td><span class="badge badge-${badge.tone}">${badge.text}</span></td>
                  <th scope="row">
                    <div class="loot-item-cell">${thumb}<div>
                      <strong>${escapeHtml(ev.item_name || ev.base_type || 'Item')}</strong>${msPill}${provPill ? ` ${provPill}` : ''}
                      ${ev.base_type && ev.item_name !== ev.base_type ? `<div class="muted small-code">${escapeHtml(ev.base_type)}</div>` : ''}
                      ${unparsedCount > 0 ? `<div class="tone-warn small-code">${unparsedCount} unparsed ${unparsedCount === 1 ? 'line' : 'lines'}</div>` : ''}
                      ${warnings.map((w) => `<div class="tone-warn small-code">${escapeHtml(w)}</div>`).join('')}
                    </div></div>
                  </th>
                  <td>${escapeHtml(ev.slot || '—')}</td>
                  <td class="mono ${(ev.dps_delta_pct || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${ev.dps_delta_pct != null ? `${ev.dps_delta_pct >= 0 ? '+' : ''}${Number(ev.dps_delta_pct).toFixed(1)}%` : '—'}</td>
                  <td class="mono">${ev.phys_max_hit_delta_pct != null ? formatSignedDelta(ev.phys_max_hit_delta_pct, null, '%') : '—'}</td>
                  <td class="mono">${ev.ehp_delta_pct != null ? formatSignedDelta(ev.ehp_delta_pct, null, '%') : '—'}</td>
                  ${showEquipCol ? `<td>${canEquipRow ? `<button type="button" class="btn btn-xs btn-gold" data-equip-loot-id="${escapeHtml(ev.id || '')}" ${isEquipping ? 'disabled' : ''}>${isEquipping ? '...' : 'Equip'}</button>` : '—'}</td>` : ''}
                </tr>
              `;
            })
            .join('')}
        </tbody>
      </table>
    </div>
  `;
}
