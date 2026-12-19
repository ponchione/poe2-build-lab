import { escapeHtml } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import { MILESTONE_LABELS, filterRecordsByMilestone } from '../milestones.js';
import {
  QUICK_DEATH_DAMAGE_TAGS,
  renderDeathCardHtml,
  renderLootHistoryTableHtml,
  resolveDeathEntryKey,
} from './copilot_death_card.js';
import { createClipboardInsightsController } from './copilot_insights.js';
import {
  mountDeathScreenshotLightbox,
  renderQuestChecklistHtml,
} from './copilot_quests.js';

const DAMAGE_TYPES = ['physical', 'fire', 'cold', 'lightning', 'chaos', 'elemental', 'bleed', 'poison', 'ignite', 'freeze', 'shock', 'electrocute', 'stun', 'mixed', 'unknown'];
export const getDeathEntryKey = (entry) => resolveDeathEntryKey(entry);
export const getCopilotDeathTags = () => QUICK_DEATH_DAMAGE_TAGS;

export function buildDeathRecapPrefill(pendingDeath) {
  if (!pendingDeath || typeof pendingDeath !== 'object') return null;
  const areaLabel = String(pendingDeath.area_name || pendingDeath.area_id || '').trim();
  const hasLevel = pendingDeath.area_level !== null && pendingDeath.area_level !== undefined && pendingDeath.area_level !== '';
  const areaLevel = hasLevel ? Number(pendingDeath.area_level) : null;
  const charName = String(pendingDeath.character_name || '').trim();
  const hasNumLevel = areaLevel !== null && !Number.isNaN(areaLevel);
  const zonePart = areaLabel ? (hasNumLevel ? `${areaLabel} (Lv ${areaLevel})` : areaLabel) : hasNumLevel ? `Lv ${areaLevel}` : '';
  const noteParts = [];
  if (zonePart) noteParts.push(`Zone: ${zonePart}`);
  if (pendingDeath.area_name && pendingDeath.area_id) noteParts.push(`Area ID: ${pendingDeath.area_id}`);
  if (charName) noteParts.push(`Character: ${charName}`);
  if (pendingDeath.timestamp) noteParts.push(`Captured: ${pendingDeath.timestamp}`);
  const isAutoLogged = Boolean(pendingDeath.entry || pendingDeath.death_id);
  const verb = isAutoLogged ? 'Death logged' : 'Slain';
  const suffix = isAutoLogged ? 'Tag damage type below' : 'Pre-fill Death Recap';
  return {
    source: zonePart ? `Slain in ${zonePart}` : '', notes: noteParts.join(' · '), zoneLabel: zonePart || 'Unknown zone',
    isAutoLogged, deathId: pendingDeath.death_id || pendingDeath.entry?.id || pendingDeath.entry?.timestamp_utc || null,
    bannerText: areaLabel && hasNumLevel ? `${verb} in ${areaLabel} (Lv ${areaLevel}) — ${suffix}`
      : areaLabel ? `${verb} in ${areaLabel} — ${suffix}` : `${verb}${charName ? ` (${charName})` : ''} — ${suffix}`,
  };
}

export function mountCopilotPanel(container, {
  isOffline = false, onLogDeath, onUpdateDeath, onDismissPendingDeath,
  onEquipLootRecord, getDeathScreenshotUrl, onUpdateQuest, onInspectClipboard,
} = {}) {
  let currentOverview = null, pendingDeath = null, draftValues = null, submitting = false, formError = null;
  let manualDrawerOpen = false, expandedTagDeathId = null, editingDeathId = null, highlightedDeathId = null;
  let updatingDeathId = null, equippingLootId = null, tagError = null, showAllLoot = false, showAllDeaths = false;
  let currentZone = null, activeQuestZone = null, updatingQuestId = null, questError = null, showAllQuestActs = false, questDrawerOpen = false;
  let lightbox = null;
  const insightsCtrl = createClipboardInsightsController({ isOffline, onInspectClipboard, onRender: () => render() });

  function ensureLightbox() {
    if (!lightbox && typeof document !== 'undefined' && document.body) {
      let host = document.querySelector('[data-death-lightbox-host]');
      if (!host) { host = document.createElement('div'); host.dataset.deathLightboxHost = '1'; document.body.appendChild(host); }
      lightbox = mountDeathScreenshotLightbox(host);
    }
    return lightbox;
  }

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

  function getAllDeaths(overview) {
    const deathsRaw = overview?.deaths;
    return Array.isArray(deathsRaw) ? deathsRaw : Array.isArray(deathsRaw?.entries) ? deathsRaw.entries : [];
  }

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
    if (currentOverview && !showAllDeaths) {
      const activeMs = currentOverview.milestone || currentOverview.character?.current_milestone || 'endgame';
      const allDeaths = getAllDeaths(currentOverview);
      const visible = filterRecordsByMilestone(allDeaths, activeMs, { includeAll: false });
      const existsInAll = allDeaths.some((d) => getDeathEntryKey(d) === deathId);
      const existsInVisible = visible.some((d) => getDeathEntryKey(d) === deathId);
      if (existsInAll && !existsInVisible) {
        showAllDeaths = true;
      }
    }
    highlightedDeathId = deathId;
    expandedTagDeathId = deathId;
    render();
    const escapedId = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(deathId) : deathId;
    const card = container?.querySelector?.(`[data-death-card="${escapedId}"]`);
    card?.scrollIntoView?.({ block: 'nearest' });
    card?.querySelector?.('[data-death-tag-dmg]')?.focus?.();
  }

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view loot evaluations and death recaps.</div>`;
      return;
    }

    const activeSlug = currentOverview.character?.slug || null;
    const activeMs = currentOverview.milestone || currentOverview.character?.current_milestone || 'endgame';
    const msLabel = MILESTONE_LABELS[activeMs] || activeMs;
    const hasLiveSpec = Boolean(
      currentOverview.skill_roadmap?.has_live_spec ||
        currentOverview.tree_progression?.has_live_spec ||
        currentOverview.live_tree_diff ||
        currentOverview.spec_source === 'live'
    );
    const allLootEvals = Array.isArray(currentOverview.loot_evals) ? currentOverview.loot_evals : [];
    const lootEvals = filterRecordsByMilestone(allLootEvals, activeMs, { includeAll: showAllLoot });
    const allDeaths = getAllDeaths(currentOverview);
    const deaths = filterRecordsByMilestone(allDeaths, activeMs, { includeAll: showAllDeaths });

    const lootHtml = renderLootHistoryTableHtml(lootEvals, {
      allLootCount: allLootEvals.length,
      msLabel,
      hasLiveSpec,
      isOffline,
      canEquip: Boolean(onEquipLootRecord),
      equippingLootId,
    });

    const deathsHtml = deaths.length
      ? deaths
          .map((d) =>
            renderDeathCardHtml(d, {
              isOffline, hasUpdateCallback: Boolean(onUpdateDeath), hasLiveSpec,
              updatingDeathId, expandedTagDeathId, editingDeathId, highlightedDeathId,
              screenshotUrl: d.screenshot_file ? getDeathScreenshotUrl?.(getDeathEntryKey(d)) : null,
            })
          )
          .join('')
      : allDeaths.length > 0
        ? `<div class="panel-muted">No deaths logged in ${escapeHtml(msLabel)} (${allDeaths.length} in other acts). Toggle "All acts" to view all recaps.</div>`
        : `<div class="panel-muted">No deaths logged yet. Deaths detected in <code>Client.txt</code> are logged automatically.</div>`;
    const questChecklistHtml = renderQuestChecklistHtml(currentOverview.quest_tracker, {
      currentZone, activeQuestZone, isOffline, updatingQuestId,
      showAllActs: showAllQuestActs, currentMilestone: activeMs, open: questDrawerOpen, questError,
    });

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const matchingPending =
      pendingDeath && (!pendingDeath.slug || !activeSlug || pendingDeath.slug === activeSlug)
        ? pendingDeath
        : null;
    const prefillInfo = !isOffline ? buildDeathRecapPrefill(matchingPending) : null;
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
        ${insightsCtrl.renderSectionHtml({ activeSlug, msLabel })}
        ${questChecklistHtml}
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

    insightsCtrl.bindEvents(container);
    container.querySelector('[data-copilot-all-loot]')?.addEventListener('change', (e) => { showAllLoot = Boolean(e.target.checked); render(); });
    container.querySelector('[data-copilot-all-deaths]')?.addEventListener('change', (e) => { showAllDeaths = Boolean(e.target.checked); render(); });

    container.querySelectorAll('[data-equip-loot-id]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        if (isOffline || !onEquipLootRecord || equippingLootId) return;
        const id = btn.dataset.equipLootId;
        const rec = allLootEvals.find((r) => String(r.id || '') === id);
        if (!rec?.raw_text) return;
        equippingLootId = id;
        render();
        try {
          await onEquipLootRecord(rec);
        } finally {
          equippingLootId = null;
          render();
        }
      });
    });

    const drawerEl = container.querySelector('[data-death-manual-drawer]');
    drawerEl?.addEventListener('toggle', () => { manualDrawerOpen = drawerEl.open; });
    const questEl = container.querySelector('[data-quest-checklist]');
    questEl?.addEventListener('toggle', () => { questDrawerOpen = questEl.open; });
    container.querySelector('[data-quest-all-acts]')?.addEventListener('change', (e) => { showAllQuestActs = Boolean(e.target.checked); questDrawerOpen = true; render(); });
    const runQuestUpdate = async (questId, body) => {
      if (isOffline || !onUpdateQuest || !questId || updatingQuestId) return;
      updatingQuestId = questId; questError = null; questDrawerOpen = true; render();
      try { await onUpdateQuest({ quest_id: questId, ...body }); }
      catch (err) { questError = err.message || 'Failed to update quest reward'; }
      finally { updatingQuestId = null; render(); }
    };
    container.querySelectorAll('[data-quest-claim]').forEach((btn) => {
      btn.addEventListener('click', () => runQuestUpdate(btn.dataset.questClaim, { claimed: btn.dataset.questNext === 'true' }));
    });
    container.querySelectorAll('[data-quest-choice]').forEach((sel) => {
      sel.addEventListener('change', () => runQuestUpdate(sel.dataset.questChoice, { option: sel.value || null, claimed: Boolean(sel.value) }));
    });
    container.querySelectorAll('[data-death-lightbox-url]').forEach((btn) => {
      btn.addEventListener('click', () => ensureLightbox()?.open(btn.dataset.deathLightboxUrl, btn.dataset.deathLightboxTitle));
    });

    container.querySelector('[data-prefill-death]')?.addEventListener('click', () => {
      if (prefillInfo?.isAutoLogged && prefillInfo.deathId) focusEntry(prefillInfo.deathId);
      else applyPrefillDraft(matchingPending, { focus: true });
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
    container.querySelectorAll('[data-toggle-death-edit]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = btn.dataset.toggleDeathEdit;
        editingDeathId = editingDeathId === id ? null : id;
        render();
      });
    });
    container.querySelectorAll('[data-cancel-death-edit]').forEach((btn) => {
      btn.addEventListener('click', () => { editingDeathId = null; render(); });
    });

    const handleQuickTag = async (deathId, patch) => {
      if (isOffline || !onUpdateDeath || !deathId || updatingDeathId) return;
      updatingDeathId = deathId;
      tagError = null;
      render();
      try {
        await onUpdateDeath(deathId, patch);
        if (patch.damage_type && expandedTagDeathId === deathId) expandedTagDeathId = null;
        if (patch.source !== undefined && editingDeathId === deathId) editingDeathId = null;
        if (pendingDeath && (pendingDeath.death_id === deathId || pendingDeath.entry?.id === deathId)) {
          pendingDeath = null;
        }
      } catch (err) {
        tagError = err.message || 'Failed to update death recap';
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
    container.querySelectorAll('[data-death-edit-form]').forEach((editForm) => {
      editForm.addEventListener('submit', async (e) => {
        e.preventDefault();
        const deathId = editForm.dataset.deathEditForm;
        const fd = new FormData(editForm);
        const source = String(fd.get('source') || '').trim();
        if (!source) return;
        const modsStr = String(fd.get('area_mods') || '').trim();
        const area_mods = modsStr ? modsStr.split(',').map((s) => s.trim()).filter(Boolean) : [];
        const notes = String(fd.get('notes') || '').trim();
        await handleQuickTag(deathId, { source, area_mods, notes });
      });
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
        if (matchingPending) {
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
    setZoneContext({ currentZone: nextZone = null, activeQuestZone: nextQuest = null } = {}) {
      currentZone = nextZone;
      activeQuestZone = nextQuest;
      if (currentOverview && !container?.hidden) render();
    },
    openQuestChecklist() {
      questDrawerOpen = true;
      if (currentOverview) render();
      container?.querySelector?.('[data-quest-checklist]')?.scrollIntoView?.({ block: 'nearest' });
    },
    setClipboardInsights(list) {
      insightsCtrl.setInsights(list);
      if (currentOverview && !container?.hidden) render();
    },
    addClipboardInsight(insight) {
      insightsCtrl.addInsight(insight);
      if (currentOverview && !container?.hidden) render();
    },
  };
}
