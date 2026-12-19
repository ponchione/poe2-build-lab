import { escapeHtml, formatSignedDelta, formatVerdictBadge, isInfiniteValue } from '../core.js';
import { onGameAssetsReady, renderItemThumbHtml } from '../game_assets.js';
import { MILESTONE_LABELS, MILESTONE_SHORT_LABELS, filterRecordsByMilestone } from '../milestones.js';
import { slotToSilhouetteKind } from './gear_paperdoll.js';

const DAMAGE_TYPES = ['physical', 'fire', 'cold', 'lightning', 'chaos', 'elemental', 'bleed', 'poison', 'ignite', 'freeze', 'shock', 'electrocute', 'stun', 'mixed', 'unknown'];

export const QUICK_DEATH_DAMAGE_TAGS = Object.freeze([
  { value: 'physical', label: 'Phys' }, { value: 'fire', label: 'Fire' }, { value: 'cold', label: 'Cold' },
  { value: 'lightning', label: 'Light' }, { value: 'chaos', label: 'Chaos' }, { value: 'bleed', label: 'Bleed' },
  { value: 'poison', label: 'Poison' }, { value: 'ignite', label: 'Ignite' }, { value: 'freeze', label: 'Freeze' },
  { value: 'shock', label: 'Shock' }, { value: 'electrocute', label: 'Elec' }, { value: 'stun', label: 'Stun' },
]);

export function getDeathEntryKey(entry) {
  if (!entry || typeof entry !== 'object') return '';
  return String(entry.id || entry.timestamp_utc || '').trim();
}

function formatShortTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function buildDeathRecapPrefill(pendingDeath) {
  if (!pendingDeath || typeof pendingDeath !== 'object') return null;
  const areaLabel = String(pendingDeath.area_name || pendingDeath.area_id || '').trim();
  const hasLevel = pendingDeath.area_level !== null && pendingDeath.area_level !== undefined && pendingDeath.area_level !== '';
  const areaLevel = hasLevel ? Number(pendingDeath.area_level) : null;
  const charName = String(pendingDeath.character_name || '').trim();
  const zonePart = areaLabel
    ? areaLevel !== null && !Number.isNaN(areaLevel)
      ? `${areaLabel} (Lv ${areaLevel})`
      : areaLabel
    : areaLevel !== null && !Number.isNaN(areaLevel)
      ? `Lv ${areaLevel}`
      : '';
  const noteParts = [];
  if (zonePart) noteParts.push(`Zone: ${zonePart}`);
  if (pendingDeath.area_name && pendingDeath.area_id) noteParts.push(`Area ID: ${pendingDeath.area_id}`);
  if (charName) noteParts.push(`Character: ${charName}`);
  if (pendingDeath.timestamp) noteParts.push(`Captured: ${pendingDeath.timestamp}`);
  const isAutoLogged = Boolean(pendingDeath.entry || pendingDeath.death_id);
  const verb = isAutoLogged ? 'Death logged' : 'Slain';
  const suffix = isAutoLogged ? 'Tag damage type below' : 'Pre-fill Death Recap';
  return {
    source: zonePart ? `Slain in ${zonePart}` : '',
    notes: noteParts.join(' · '),
    zoneLabel: zonePart || 'Unknown zone',
    isAutoLogged,
    deathId: pendingDeath.death_id || pendingDeath.entry?.id || pendingDeath.entry?.timestamp_utc || null,
    bannerText: areaLabel && areaLevel !== null && !Number.isNaN(areaLevel)
      ? `${verb} in ${areaLabel} (Lv ${areaLevel}) — ${suffix}`
      : areaLabel
        ? `${verb} in ${areaLabel} — ${suffix}`
        : `${verb}${charName ? ` (${charName})` : ''} — ${suffix}`,
  };
}

export function mountCopilotPanel(container, {
  isOffline = false,
  onLogDeath,
  onUpdateDeath,
  onDismissPendingDeath,
} = {}) {
  let currentOverview = null;
  let pendingDeath = null;
  let draftValues = null;
  let submitting = false;
  let formError = null;
  let manualDrawerOpen = false;
  let expandedTagDeathId = null;
  let highlightedDeathId = null;
  let updatingDeathId = null;
  let tagError = null;
  let showAllLoot = false;
  let showAllDeaths = false;

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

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
    manualDrawerOpen = true;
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

  function focusEntry(deathId) {
    if (!deathId) return;
    highlightedDeathId = deathId;
    expandedTagDeathId = deathId;
    render();
    const card = container?.querySelector?.(`[data-death-card="${CSS.escape ? CSS.escape(deathId) : deathId}"]`);
    card?.scrollIntoView?.({ block: 'nearest' });
    card?.querySelector?.('[data-death-tag-dmg]')?.focus?.();
  }

  function renderDeathCard(d) {
    const entryKey = getDeathEntryKey(d);
    const dmg = String(d.damage_type || 'unknown').toLowerCase();
    const kind = String(d.kind || 'hit').toLowerCase();
    const isUnknown = dmg === 'unknown';
    const isUpdating = Boolean(entryKey && updatingDeathId === entryKey);
    const canTag = !isOffline && Boolean(onUpdateDeath) && Boolean(entryKey);
    const showTagger = canTag && (isUnknown || expandedTagDeathId === entryKey);
    const isHighlighted = Boolean(entryKey && highlightedDeathId === entryKey);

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

    return `
      <div class="death-card ${isHighlighted ? 'is-highlighted' : ''}" data-death-card="${escapeHtml(entryKey)}">
        <div class="death-head">
          <div class="death-head-left">
            <span class="badge badge-${isUnknown ? 'warn' : 'bad'}">${escapeHtml(dmg.toUpperCase())}</span>
            <span class="badge badge-neutral">${escapeHtml(kind.toUpperCase())}</span>
            ${d.milestone ? `<span class="badge badge-info">${escapeHtml(MILESTONE_SHORT_LABELS[d.milestone] || d.milestone)}</span>` : ''}
            ${d.auto_logged ? `<span class="badge badge-accent">AUTO</span>` : ''}
            <strong>${escapeHtml(d.source || 'Unknown Source')}</strong>
          </div>
          <div class="inline-join">
            ${canTag && !isUnknown ? `<button type="button" class="btn btn-xs" data-toggle-death-tagger="${escapeHtml(entryKey)}" aria-expanded="${showTagger}">${showTagger ? 'Done' : 'Tag'}</button>` : ''}
            <span class="muted mono">${escapeHtml(formatShortTime(d.timestamp_utc))}</span>
          </div>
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
                <span class="mono">${isInfiniteValue(fl.current_value) ? 'IMMUNE (CI)' : fl.current_value != null && Number.isFinite(Number(fl.current_value)) ? Math.round(Number(fl.current_value)).toLocaleString('en-US') : escapeHtml(fl.current_summary || '—')} (${escapeHtml(fl.floor_requirement || '')})</span>
              </div>
            `
              )
              .join('')}
          </div>
        ` : ''}
        ${d.recommendation ? `<div class="death-rec"><strong>Co-Pilot:</strong> ${escapeHtml(d.recommendation)}</div>` : ''}
        ${taggerHtml}
      </div>
    `;
  }

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view loot evaluations and death recaps.</div>`;
      return;
    }

    const activeMs = currentOverview.milestone || currentOverview.character?.current_milestone || 'endgame';
    const msLabel = MILESTONE_LABELS[activeMs] || activeMs;
    const allLootEvals = Array.isArray(currentOverview.loot_evals) ? currentOverview.loot_evals : [];
    const lootEvals = filterRecordsByMilestone(allLootEvals, activeMs, { includeAll: showAllLoot });
    const deathsRaw = currentOverview.deaths;
    const allDeaths = Array.isArray(deathsRaw) ? deathsRaw : Array.isArray(deathsRaw?.entries) ? deathsRaw.entries : [];
    const deaths = filterRecordsByMilestone(allDeaths, activeMs, { includeAll: showAllDeaths });

    const lootHtml = lootEvals.length
      ? `
        <div class="table-wrap loot-table-wrap" tabindex="0" role="region" aria-labelledby="loot-history-heading">
          <table class="data-table loot-table">
            <thead>
              <tr><th scope="col">Verdict</th><th scope="col">Item</th><th scope="col">Slot</th><th scope="col">DPS Δ</th><th scope="col">Phys Max Δ</th><th scope="col">EHP Δ</th></tr>
            </thead>
            <tbody>
              ${lootEvals
                .map((ev) => {
                  const badge = formatVerdictBadge(ev.verdict);
                  const unparsedCount = (ev.unparsed_lines || []).length;
                  const warnings = ev.report?.warnings || [];
                  const msPill = ev.milestone ? ` <span class="badge badge-info">${escapeHtml(MILESTONE_SHORT_LABELS[ev.milestone] || ev.milestone)}</span>` : '';
                  const thumb = renderItemThumbHtml({ title: ev.item_name, baseName: ev.base_type || ev.item_name, slotKind: slotToSilhouetteKind(ev.slot), size: 'xs' });
                  return `
                    <tr>
                      <td><span class="badge badge-${badge.tone}">${badge.text}</span></td>
                      <th scope="row">
                        <div class="loot-item-cell">${thumb}<div>
                          <strong>${escapeHtml(ev.item_name || ev.base_type || 'Item')}</strong>${msPill}
                          ${ev.base_type && ev.item_name !== ev.base_type ? `<div class="muted small-code">${escapeHtml(ev.base_type)}</div>` : ''}
                          ${unparsedCount > 0 ? `<div class="tone-warn small-code">${unparsedCount} unparsed ${unparsedCount === 1 ? 'line' : 'lines'}</div>` : ''}
                          ${warnings.map((w) => `<div class="tone-warn small-code">${escapeHtml(w)}</div>`).join('')}
                        </div></div>
                      </th>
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
      : allLootEvals.length > 0
        ? `<div class="panel-muted">No drops evaluated in ${escapeHtml(msLabel)} (${allLootEvals.length} in other acts). Toggle "All acts" to view history.</div>`
        : `<div class="panel-muted">No evaluated drops yet. Copy an item in PoE 2 while Companion is live, or paste one in Skills &amp; Gear.</div>`;

    const deathsHtml = deaths.length
      ? deaths.map(renderDeathCard).join('')
      : allDeaths.length > 0
        ? `<div class="panel-muted">No deaths logged in ${escapeHtml(msLabel)} (${allDeaths.length} in other acts). Toggle "All acts" to view all recaps.</div>`
        : `<div class="panel-muted">No deaths logged yet. Deaths detected in <code>Client.txt</code> are logged automatically.</div>`;

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const prefillInfo = !isOffline ? buildDeathRecapPrefill(pendingDeath) : null;
    const pendingBannerHtml = prefillInfo
      ? `
        <div class="pending-death-banner" data-pending-death-banner role="status">
          <button type="button" class="pending-death-trigger" data-prefill-death>
            <span class="badge badge-${prefillInfo.isAutoLogged ? 'warn' : 'bad'}">${prefillInfo.isAutoLogged ? 'Auto-Logged' : 'Slain'}</span>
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
    const drawerIsOpen = manualDrawerOpen || Boolean(formError) || submitting;

    const lootCountLabel = showAllLoot || lootEvals.length === allLootEvals.length ? `${lootEvals.length}` : `${lootEvals.length} in ${msLabel} · ${allLootEvals.length}`;
    const deathCountLabel = showAllDeaths || deaths.length === allDeaths.length ? `${deaths.length}` : `${deaths.length} in ${msLabel} · ${allDeaths.length}`;

    container.innerHTML = `
      <div class="panel-stack">
        <div class="card">
          <div class="card-header-row">
            <h2 id="loot-history-heading" class="card-title">Loot Evaluation History (${escapeHtml(lootCountLabel)})</h2>
            <div class="inline-join">
              ${allLootEvals.length > 0 ? `<label class="roadmap-hide-toggle"><input type="checkbox" class="roadmap-check" data-copilot-all-loot ${showAllLoot ? 'checked' : ''} /><span>All acts</span></label>` : ''}
              <span class="muted small-code">${escapeHtml(msLabel)}</span>
            </div>
          </div>
          ${lootHtml}
        </div>

        <div class="card">
          <div class="card-header-row">
            <h2 class="card-title">Death Recap Log (${escapeHtml(deathCountLabel)})</h2>
            <div class="inline-join">
              ${allDeaths.length > 0 ? `<label class="roadmap-hide-toggle"><input type="checkbox" class="roadmap-check" data-copilot-all-deaths ${showAllDeaths ? 'checked' : ''} /><span>All acts</span></label>` : ''}
              <span class="muted small-code">${escapeHtml(msLabel)}</span>
            </div>
          </div>
          ${pendingBannerHtml}
          ${tagError ? `<div class="alert alert-bad" role="alert">${escapeHtml(tagError)}</div>` : ''}
          <div class="deaths-list">${deathsHtml}</div>
        </div>

        <details class="card drawer-card" data-death-manual-drawer${drawerIsOpen ? ' open' : ''}>
          <summary class="drawer-summary">
            <span class="card-title">Log Death Manually</span>
            <span class="muted small-code">${escapeHtml(msLabel)} · Boss move / area mods</span>
          </summary>
          <div class="drawer-body">
            ${formError ? `<div class="alert alert-bad" role="alert">${escapeHtml(formError)}</div>` : ''}
            <form class="death-form" data-death-form>
              <div class="form-grid">
                <label class="field"><span>Damage Type</span><select name="damage_type" class="select select-sm" ${isOffline ? 'disabled' : ''}>${DAMAGE_TYPES.map((t) => `<option value="${t}" ${t === selDamage ? 'selected' : ''}>${escapeHtml(t[0].toUpperCase() + t.slice(1))}</option>`).join('')}</select></label>
                <label class="field"><span>Kind</span><select name="kind" class="select select-sm" ${isOffline ? 'disabled' : ''}><option value="hit" ${selKind === 'hit' ? 'selected' : ''}>Hit</option><option value="dot" ${selKind === 'dot' ? 'selected' : ''}>Damage Over Time (DoT)</option></select></label>
                <label class="field field-wide"><span>Fatal Source / Boss Move</span><input type="text" name="source" class="input input-sm" required value="${escapeHtml(valSource)}" placeholder="e.g. Zarokh slam / Ground degen" ${isOffline ? 'disabled' : ''} /></label>
                <label class="field field-wide"><span>Area Mods (comma-separated)</span><input type="text" name="area_mods" class="input input-sm" value="${escapeHtml(valMods)}" placeholder="e.g. -12% max res, monsters deal extra chaos" ${isOffline ? 'disabled' : ''} /></label>
                <label class="field field-wide"><span>Notes</span><input type="text" name="notes" class="input input-sm" value="${escapeHtml(valNotes)}" placeholder="Optional positioning / flask / charm notes" ${isOffline ? 'disabled' : ''} /></label>
              </div>
              <div class="form-row-end"><button type="submit" class="btn btn-sm btn-primary" ${disabledAttr} ${submitting ? 'disabled' : ''}>${submitting ? 'Logging...' : `Log Death (${escapeHtml(msLabel)}) & Analyze Floors`}</button></div>
            </form>
          </div>
        </details>
      </div>
    `;

    container.querySelector('[data-copilot-all-loot]')?.addEventListener('change', (e) => { showAllLoot = Boolean(e.target.checked); render(); });
    container.querySelector('[data-copilot-all-deaths]')?.addEventListener('change', (e) => { showAllDeaths = Boolean(e.target.checked); render(); });

    const drawerEl = container.querySelector('[data-death-manual-drawer]');
    drawerEl?.addEventListener('toggle', () => { manualDrawerOpen = drawerEl.open; });

    container.querySelector('[data-prefill-death]')?.addEventListener('click', () => {
      if (prefillInfo?.isAutoLogged && prefillInfo.deathId) focusEntry(prefillInfo.deathId);
      else applyPrefillDraft(pendingDeath, { focus: true });
    });
    container.querySelector('[data-dismiss-death]')?.addEventListener('click', async () => {
      pendingDeath = null;
      render();
      await onDismissPendingDeath?.();
    });

    container.querySelectorAll('[data-toggle-death-tagger]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = btn.dataset.toggleDeathTagger;
        expandedTagDeathId = expandedTagDeathId === id ? null : id;
        render();
      });
    });

    const handleQuickTag = async (deathId, patch) => {
      if (isOffline || !onUpdateDeath || !deathId || updatingDeathId) return;
      updatingDeathId = deathId;
      tagError = null;
      render();
      try {
        await onUpdateDeath(deathId, patch);
        if (patch.damage_type && expandedTagDeathId === deathId) expandedTagDeathId = null;
        if (pendingDeath && (pendingDeath.death_id === deathId || pendingDeath.entry?.id === deathId)) {
          pendingDeath = null;
        }
      } catch (err) {
        tagError = err.message || 'Failed to update death tag';
      } finally {
        updatingDeathId = null;
        render();
      }
    };

    container.querySelectorAll('[data-death-tag-dmg]').forEach((btn) => {
      btn.addEventListener('click', () => handleQuickTag(btn.dataset.deathId, { damage_type: btn.dataset.deathTagDmg }));
    });
    container.querySelectorAll('[data-death-tag-kind]').forEach((btn) => {
      btn.addEventListener('click', () => handleQuickTag(btn.dataset.deathId, { kind: btn.dataset.deathTagKind }));
    });

    const form = container.querySelector('[data-death-form]');
    form?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onLogDeath) return;
      const fd = new FormData(form);
      const areaModsStr = String(fd.get('area_mods') || '').trim();
      const area_mods = areaModsStr ? areaModsStr.split(',').map((s) => s.trim()).filter(Boolean) : [];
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
        manualDrawerOpen = false;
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
      tagError = null;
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
    focusDeathEntry(deathId) {
      focusEntry(deathId);
    },
  };
}
