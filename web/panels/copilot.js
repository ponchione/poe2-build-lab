/**
 * Live Gameplay Co-Pilot Panel: `poe2lab watch` loot drop history + 1.0 Death Recap log & form.
 */

import {
  escapeHtml,
  formatSignedDelta,
  formatVerdictBadge,
} from '../core.js';

const DAMAGE_TYPES = [
  'physical',
  'fire',
  'cold',
  'lightning',
  'chaos',
  'elemental',
  'bleed',
  'poison',
  'ignite',
  'freeze',
  'stun',
  'mixed',
  'unknown',
];

function formatShortTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  return d.toISOString().replace('T', ' ').slice(0, 16);
}

export function buildDeathRecapPrefill(pendingDeath) {
  if (!pendingDeath || typeof pendingDeath !== 'object') return null;
  const areaId = String(pendingDeath.area_id || '').trim();
  const hasLevel = pendingDeath.area_level !== null && pendingDeath.area_level !== undefined && pendingDeath.area_level !== '';
  const areaLevel = hasLevel ? Number(pendingDeath.area_level) : null;
  const charName = String(pendingDeath.character_name || '').trim();
  const zonePart = areaId
    ? areaLevel !== null && !Number.isNaN(areaLevel)
      ? `${areaId} (Lv ${areaLevel})`
      : areaId
    : areaLevel !== null && !Number.isNaN(areaLevel)
      ? `Lv ${areaLevel}`
      : '';
  const noteParts = [];
  if (zonePart) noteParts.push(`Zone: ${zonePart}`);
  if (charName) noteParts.push(`Character: ${charName}`);
  if (pendingDeath.timestamp) noteParts.push(`Captured: ${pendingDeath.timestamp}`);
  return {
    source: zonePart ? `Slain in ${zonePart}` : '',
    notes: noteParts.join(' · '),
    zoneLabel: zonePart || 'Unknown zone',
    bannerText: areaId && areaLevel !== null && !Number.isNaN(areaLevel)
      ? `Slain in ${areaId} (Lv ${areaLevel}) — Pre-fill Death Recap`
      : areaId
        ? `Slain in ${areaId} — Pre-fill Death Recap`
        : `Slain${charName ? ` (${charName})` : ''} — Pre-fill Death Recap`,
  };
}

export function mountCopilotPanel(container, {
  isOffline = false,
  onLogDeath,
  onDismissPendingDeath,
} = {}) {
  let currentOverview = null;
  let pendingDeath = null;
  let draftValues = null;
  let submitting = false;
  let formError = null;

  function captureFormDraft() {
    const form = container?.querySelector?.('[data-death-form]');
    if (!form) return;
    const fd = new FormData(form);
    const source = String(fd.get('source') || '');
    const area_mods = String(fd.get('area_mods') || '');
    const notes = String(fd.get('notes') || '');
    const damage_type = String(fd.get('damage_type') || 'physical');
    const kind = String(fd.get('kind') || 'hit');
    if (source || area_mods || notes || damage_type !== 'physical' || kind !== 'hit') {
      draftValues = { damage_type, kind, source, area_mods, notes };
    }
  }

  function applyPrefillDraft(pending, { focus = false } = {}) {
    const prefill = buildDeathRecapPrefill(pending);
    if (!prefill) return;
    draftValues = {
      damage_type: draftValues?.damage_type || 'physical',
      kind: draftValues?.kind || 'hit',
      source: prefill.source,
      area_mods: draftValues?.area_mods || '',
      notes: prefill.notes,
    };
    render();
    if (focus) {
      const sourceInput = container?.querySelector?.('[data-death-form] input[name="source"]');
      sourceInput?.focus?.();
      sourceInput?.select?.();
    }
  }

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view loot evaluations and death recaps.</div>`;
      return;
    }

    const lootEvals = Array.isArray(currentOverview.loot_evals) ? currentOverview.loot_evals : [];
    const deathsRaw = currentOverview.deaths;
    const deaths = Array.isArray(deathsRaw)
      ? deathsRaw
      : Array.isArray(deathsRaw?.entries)
        ? deathsRaw.entries
        : [];

    const lootHtml = lootEvals.length
      ? `
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr><th scope="col">Verdict</th><th scope="col">Item</th><th scope="col">Slot</th><th scope="col">DPS Δ</th><th scope="col">Phys Max Δ</th><th scope="col">EHP Δ</th></tr>
            </thead>
            <tbody>
              ${lootEvals
                .map((ev) => {
                  const badge = formatVerdictBadge(ev.verdict);
                  const unparsedCount = (ev.unparsed_lines || []).length;
                  return `
                    <tr>
                      <td><span class="badge badge-${badge.tone}">${badge.text}</span></td>
                      <td>
                        <strong>${escapeHtml(ev.item_name || ev.base_type || 'Item')}</strong>
                        ${ev.base_type && ev.item_name !== ev.base_type ? `<div class="muted small-code">${escapeHtml(ev.base_type)}</div>` : ''}
                        ${unparsedCount > 0 ? `<div class="tone-warn small-code">${unparsedCount} unparsed ${unparsedCount === 1 ? 'line' : 'lines'}</div>` : ''}
                      </td>
                      <td>${escapeHtml(ev.slot || '—')}</td>
                      <td class="mono ${(ev.dps_delta_pct || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${ev.dps_delta_pct != null ? `${ev.dps_delta_pct >= 0 ? '+' : ''}${Number(ev.dps_delta_pct).toFixed(1)}%` : '—'}</td>
                      <td class="mono">${ev.phys_max_hit_delta_pct != null ? formatSignedDelta(ev.phys_max_hit_delta_pct, null, '%') : '—'}</td>
                      <td class="mono">${ev.ehp_delta_pct != null ? formatSignedDelta(ev.ehp_delta_pct, null, '%') : '—'}</td>
                    </tr>
                  `;
                })
                .join('')}
            </tbody>
          </table>
        </div>
      `
      : `<div class="panel-muted">No evaluated drops yet. Run <code class="cmd-pill">poe2lab watch</code> while playing or test an item in Skills &amp; Gear.</div>`;

    const deathsHtml = deaths.length
      ? deaths
          .map(
            (d) => `
          <div class="death-card">
            <div class="death-head">
              <div>
                <span class="badge badge-bad">${escapeHtml(String(d.damage_type || 'unknown').toUpperCase())}</span>
                <span class="badge badge-neutral">${escapeHtml(String(d.kind || 'hit').toUpperCase())}</span>
                <strong>${escapeHtml(d.source || 'Unknown Source')}</strong>
              </div>
              <span class="muted mono">${escapeHtml(formatShortTime(d.timestamp_utc))}</span>
            </div>
            ${(d.area_mods || []).length ? `<div class="death-mods">Area mods: ${d.area_mods.map((m) => `<span class="tag-chip">${escapeHtml(m)}</span>`).join(' ')}</div>` : ''}
            ${d.notes ? `<div class="death-notes">${escapeHtml(d.notes)}</div>` : ''}
            ${(d.implicated_floors || []).length ? `
              <div class="death-floors">
                ${d.implicated_floors
                  .map(
                    (fl) => `
                  <div class="floor-chip ${fl.floor_passed === false ? 'fail' : 'ok'}">
                    <strong>${escapeHtml(fl.layer || fl.floor_key)}</strong>
                    <span class="mono">${fl.current_value != null ? Math.round(fl.current_value).toLocaleString('en-US') : escapeHtml(fl.current_summary || '—')} (${escapeHtml(fl.floor_requirement || '')})</span>
                  </div>
                `
                  )
                  .join('')}
              </div>
            ` : ''}
            ${d.recommendation ? `<div class="death-rec"><strong>Co-Pilot:</strong> ${escapeHtml(d.recommendation)}</div>` : ''}
          </div>
        `
          )
          .join('')
      : `<div class="panel-muted">No deaths logged yet. Stay safe out there, Exile.</div>`;

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const prefillInfo = !isOffline ? buildDeathRecapPrefill(pendingDeath) : null;
    const pendingBannerHtml = prefillInfo
      ? `
        <div class="pending-death-banner" data-pending-death-banner role="status">
          <button type="button" class="pending-death-trigger" data-prefill-death>
            <span class="badge badge-bad">Slain</span>
            <span>${escapeHtml(prefillInfo.bannerText)}</span>
          </button>
          <button type="button" class="btn btn-xs" data-dismiss-death aria-label="Dismiss death alert">Dismiss</button>
        </div>
      `
      : '';
    const selDamage = draftValues?.damage_type || 'physical';
    const selKind = draftValues?.kind || 'hit';
    const valSource = draftValues?.source || '';
    const valMods = draftValues?.area_mods || '';
    const valNotes = draftValues?.notes || '';

    container.innerHTML = `
      <div class="panel-stack">
        <div class="card">
          <div class="card-header-row">
            <h2 class="card-title">Loot Evaluation History (${lootEvals.length})</h2>
            <span class="muted small-code">Clipboard &amp; Item Tester</span>
          </div>
          ${lootHtml}
        </div>

        <div class="card">
          <h2 class="card-title">Log Death Recap</h2>
          ${pendingBannerHtml}
          ${formError ? `<div class="alert alert-bad" role="alert">${escapeHtml(formError)}</div>` : ''}
          <form class="death-form" data-death-form>
            <div class="form-grid">
              <label class="field">
                <span>Damage Type</span>
                <select name="damage_type" class="select select-sm" ${isOffline ? 'disabled' : ''}>
                  ${DAMAGE_TYPES.map((t) => `<option value="${t}" ${t === selDamage ? 'selected' : ''}>${escapeHtml(t[0].toUpperCase() + t.slice(1))}</option>`).join('')}
                </select>
              </label>
              <label class="field">
                <span>Kind</span>
                <select name="kind" class="select select-sm" ${isOffline ? 'disabled' : ''}>
                  <option value="hit" ${selKind === 'hit' ? 'selected' : ''}>Hit</option>
                  <option value="dot" ${selKind === 'dot' ? 'selected' : ''}>Damage Over Time (DoT)</option>
                </select>
              </label>
              <label class="field field-wide">
                <span>Fatal Source / Boss Move</span>
                <input type="text" name="source" class="input input-sm" required value="${escapeHtml(valSource)}" placeholder="e.g. Zarokh slam / Ground degen" ${isOffline ? 'disabled' : ''} />
              </label>
              <label class="field field-wide">
                <span>Area Mods (comma-separated)</span>
                <input type="text" name="area_mods" class="input input-sm" value="${escapeHtml(valMods)}" placeholder="e.g. -12% max res, monsters deal extra chaos" ${isOffline ? 'disabled' : ''} />
              </label>
              <label class="field field-wide">
                <span>Notes</span>
                <input type="text" name="notes" class="input input-sm" value="${escapeHtml(valNotes)}" placeholder="Optional positioning / flask / charm notes" ${isOffline ? 'disabled' : ''} />
              </label>
            </div>
            <div class="form-row-end">
              <button type="submit" class="btn btn-sm btn-primary" ${disabledAttr} ${submitting ? 'disabled' : ''}>
                ${submitting ? 'Logging...' : 'Log Death & Analyze Floors'}
              </button>
            </div>
          </form>
        </div>

        <div class="card">
          <div class="card-header-row">
            <h2 class="card-title">Death Recap Log (${deaths.length})</h2>
          </div>
          <div class="deaths-list">${deathsHtml}</div>
        </div>
      </div>
    `;

    container.querySelector('[data-prefill-death]')?.addEventListener('click', () => {
      applyPrefillDraft(pendingDeath, { focus: true });
    });
    container.querySelector('[data-dismiss-death]')?.addEventListener('click', async () => {
      pendingDeath = null;
      render();
      await onDismissPendingDeath?.();
    });

    const form = container.querySelector('[data-death-form]');
    form?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onLogDeath) return;
      const fd = new FormData(form);
      const areaModsStr = String(fd.get('area_mods') || '').trim();
      const area_mods = areaModsStr
        ? areaModsStr.split(',').map((s) => s.trim()).filter(Boolean)
        : [];
      const payload = {
        damage_type: String(fd.get('damage_type') || 'physical'),
        kind: String(fd.get('kind') || 'hit'),
        source: String(fd.get('source') || '').trim(),
        area_mods: area_mods.length ? area_mods : undefined,
        notes: String(fd.get('notes') || '').trim() || undefined,
      };
      draftValues = {
        damage_type: payload.damage_type,
        kind: payload.kind,
        source: payload.source,
        area_mods: areaModsStr,
        notes: payload.notes || '',
      };
      submitting = true;
      formError = null;
      render();
      try {
        await onLogDeath(payload);
        draftValues = null;
        if (pendingDeath) {
          pendingDeath = null;
          await onDismissPendingDeath?.();
        }
      } catch (err) {
        formError = err.message || 'Failed to log death';
      } finally {
        submitting = false;
        render();
      }
    });
  }

  return {
    update(overview) {
      captureFormDraft();
      currentOverview = overview;
      formError = null;
      render();
    },
    setPendingDeath(pending) {
      captureFormDraft();
      pendingDeath = pending || null;
      render();
    },
    prefillFromPendingDeath(pending) {
      if (pending) pendingDeath = pending;
      applyPrefillDraft(pendingDeath, { focus: true });
    },
  };
}
