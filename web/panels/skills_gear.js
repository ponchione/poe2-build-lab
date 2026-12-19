import {
  escapeHtml,
  formatCompactNumber,
  formatSignedDelta,
  formatVerdictBadge,
  parseRawItemHeader,
} from '../core.js';
import {
  MILESTONE_LABELS,
  formatMilestoneSourceBadge,
  getMilestoneMeta,
} from '../milestones.js';
import {
  loadSavedRoadmapChecks,
  renderSkillRoadmapHtml,
  resolveSkillRoadmap,
  saveRoadmapChecks,
} from './skill_roadmap.js';

let skillsPanelInstanceSeq = 0;

const GEAR_HEADER_PREFIXES = [
  'Item Class:', 'Rarity:', 'Requires:', 'LevelReq:', 'Item Level:', 'Quality:', 'Implicits:', 'Sockets:',
  'Unique ID:', 'Variant:', 'Selected Variant:', 'Has Alt Variant:', 'Prefix:', 'Suffix:', 'Crafted:', 'League:',
  'ArmourData:', 'Radius:', 'Limited to:', 'Note:', 'Energy Shield:', 'Armour:', 'Evasion:', 'Block Chance:',
  'Physical Damage:', 'Elemental Damage:', 'Chaos Damage:', 'Critical Hit Chance:', 'Attacks per Second:',
  'Weapon Range:', 'Spirit:', 'Charm Slots:', 'Lasts ', 'Consumes ', 'Currently has ', 'Recovers ', 'Stack Size:',
];
const GEAR_EXACT_HEADERS = new Set(['Corrupted', 'Mirrored', 'Split', 'Unidentified']);

export function formatWeaponSetsLabel(sets) {
  const list = Array.isArray(sets) && sets.length ? sets : [1];
  const unique = Array.from(new Set(list.map(Number).filter(Number.isFinite))).sort((a, b) => a - b);
  return `WS ${(unique.length ? unique : [1]).join('+')}`;
}

export function extractGearCardModLines(raw, parsed = parseRawItemHeader(raw), maxLines = 6) {
  return String(raw || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => {
      if (!l || l === '--------' || GEAR_EXACT_HEADERS.has(l)) return false;
      if (l === parsed.title || l === parsed.baseName) return false;
      return !GEAR_HEADER_PREFIXES.some((prefix) => l.startsWith(prefix));
    })
    .map((l) => {
      const tags = [];
      const cleaned = l.replace(/\{([^}]+)\}\s*/g, (_, tag) => {
        const lower = tag.trim().toLowerCase();
        if (lower === 'enchant' || lower === 'implicit' || lower === 'rune' || lower === 'crafted' || lower === 'fractured') {
          tags.push(lower);
        }
        return '';
      }).trim();
      if (!cleaned) return '';
      return tags.length ? `[${tags[0]}] ${cleaned}` : cleaned;
    })
    .filter(Boolean)
    .slice(0, maxLines);
}

export function mountSkillsGearPanel(container, {
  isOffline = false,
  onRankSupports,
  onRunSensitivity,
  onEvalItem,
} = {}) {
  const instanceId = ++skillsPanelInstanceSeq;
  const supportsHas = Boolean(
    typeof globalThis.CSS !== 'undefined' && typeof globalThis.CSS.supports === 'function'
      ? globalThis.CSS.supports('selector(:has(*))')
      : true
  );

  let currentOverview = null;
  let supportReport = null;
  let sensitivityReport = null;
  let itemEvalResult = null;
  let loadingAction = null;
  let actionError = null;
  let selectedGroupIndex = 1;
  let itemDraftText = '';
  let itemDraftSlot = '';
  let itemTesterOpen = false;
  let hideCheckedSteps = false;
  let showAllRoadmapActs = false;
  let roadmapOverrides = {};

  function renderItemEvalResult() {
    if (!itemEvalResult) return '';
    const verdict = itemEvalResult.verdict || (itemEvalResult.has_unparsed_lines ? 'warning' : 'sidegrade');
    const report = itemEvalResult.report || itemEvalResult;
    const badge = formatVerdictBadge(verdict);
    const sets = report.weapon_sets || [];
    const unparsed = report.unparsed_lines || [];
    const altSlots = report.alternate_slot_comparisons || [];

    return `
      <div class="subcard eval-result-card">
        <div class="card-header-row">
          <div>
            <strong>${escapeHtml(report.item_name || 'Evaluated Item')}</strong>
            <span class="muted">→ ${escapeHtml(report.resolved_slot || 'Unknown Slot')}</span>
            ${report.replaced_item ? `<span class="muted">(vs ${escapeHtml(report.replaced_item)})</span>` : ''}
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

  function renderSupportReport() {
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
                        <strong>${escapeHtml(r.name)}</strong>
                        <span class="badge badge-${cov.tone}">${cov.text}</span>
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

  function renderSensitivityReport() {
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

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view skill gem roadmap, support ranking, and gear.</div>`;
      return;
    }

    const roadmap = resolveSkillRoadmap(currentOverview);
    const groupCount = roadmap.group_options?.length || currentOverview.spec?.skills?.length || 0;
    if (groupCount > 0 && (selectedGroupIndex < 1 || selectedGroupIndex > groupCount)) {
      selectedGroupIndex = 1;
    }

    const items = currentOverview.spec?.items || [];
    const runesBySlot = currentOverview.spec?.runes || {};
    const jewelsByKey = new Map();
    for (const [nid, key] of Object.entries(currentOverview.tree_state?.jewels || {})) {
      if (key) jewelsByKey.set(String(key), Number(nid));
    }
    const itemIssuesBySlot = new Set(
      (currentOverview.audit?.pass1_coverage?.item_issues || []).map((x) => String(x.slot || x.name || ''))
    );

    const gearHtml = items.length
      ? `<div class="gear-grid">
          ${items
            .map((it) => {
              const parsed = parseRawItemHeader(it.raw || '');
              const rarityClass = `rarity-${parsed.rarity.toLowerCase()}`;
              const bodyLines = extractGearCardModLines(it.raw || '', parsed, 6);
              const jewelNodeId = !it.slot ? jewelsByKey.get(String(it.key || '')) : null;
              const slotLabel = it.slot || (jewelNodeId != null ? `Jewel #${jewelNodeId}` : it.key);
              const slotRunes = it.slot && Array.isArray(runesBySlot[it.slot]) ? runesBySlot[it.slot] : [];
              const hasCovIssue = itemIssuesBySlot.has(String(it.slot || '')) || itemIssuesBySlot.has(parsed.title || parsed.baseName);
              return `
                <div class="gear-card ${rarityClass} ${it.active === false ? 'disabled' : ''}">
                  <div class="gear-card-head">
                    <span class="gear-slot">${escapeHtml(slotLabel)}</span>
                    <span class="inline-join">
                      ${it.build_enabler ? `<span class="badge badge-gold">Enabler</span>` : ''}
                      ${it.active === false ? `<span class="badge badge-neutral">Inactive</span>` : ''}
                      ${hasCovIssue ? `<span class="badge badge-warn">Partial PoB2</span>` : ''}
                      <span class="badge badge-neutral">${escapeHtml(parsed.rarity)}</span>
                    </span>
                  </div>
                  <div class="gear-name">${escapeHtml(parsed.title || parsed.baseName)}</div>
                  ${parsed.title ? `<div class="gear-base">${escapeHtml(parsed.baseName)}</div>` : ''}
                  ${slotRunes.length ? `<div class="small-code muted">Runes: ${slotRunes.map(escapeHtml).join(', ')}</div>` : ''}
                  <ul class="gear-mods">
                    ${bodyLines.map((l) => `<li>${escapeHtml(l)}</li>`).join('')}
                  </ul>
                </div>
              `;
            })
            .join('')}
        </div>`
      : `<div class="panel-muted">No equipped items in spec (evaluated against starter-gear templates).</div>`;

    const slotOptions = [
      'Weapon 1', 'Weapon 2', 'Weapon 1 Swap', 'Weapon 2 Swap', 'Weapon 1 Set 3', 'Weapon 2 Set 3',
      'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Amulet', 'Ring 1', 'Ring 2', 'Ring 3', 'Belt',
      'Flask 1', 'Flask 2', 'Charm 1', 'Charm 2', 'Charm 3', "Prospero's Coin 1", "Prospero's Coin 2",
      ...Object.keys(currentOverview.tree_state?.jewels || {}).map((nid) => `Jewel ${nid}`),
    ];

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const drawerOpen = itemTesterOpen || loadingAction === 'item' || Boolean(itemEvalResult);
    const activeMs = currentOverview.milestone || 'endgame';
    const msLabel = MILESTONE_LABELS[activeMs] || activeMs;
    const srcBadge = formatMilestoneSourceBadge(currentOverview.milestone_source, currentOverview.spec_source);

    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        ${renderSkillRoadmapHtml(roadmap, {
          instanceId, overrides: roadmapOverrides, hideDone: hideCheckedSteps,
          showAllActs: showAllRoadmapActs, activeMilestone: activeMs, specSkills: currentOverview.spec?.skills,
          selectedGroupIndex, isOffline, loadingAction, supportsHas,
        })}
        ${renderSupportReport()}

        <details class="card drawer-card" data-item-tester-drawer${drawerOpen ? ' open' : ''}>
          <summary class="drawer-summary">
            <span class="card-title">Raw PoE 2 Item Tester (Ctrl+C)</span>
            <span class="muted small-code">${itemEvalResult ? 'Result ready' : `Test vs ${escapeHtml(msLabel)}`}</span>
          </summary>
          <div class="drawer-body">
            <form class="item-eval-form" data-item-eval-form>
              <textarea class="textarea mono" rows="6" name="raw_text" placeholder="Paste raw PoE 2 Ctrl+C item text here (Item Class: ... / Rarity: ...)" ${isOffline ? 'disabled' : ''}>${escapeHtml(itemDraftText)}</textarea>
              <div class="form-row-between">
                <label class="inline-field">
                  <span>Override Slot</span>
                  <select class="select select-sm" name="slot" ${isOffline ? 'disabled' : ''}>
                    <option value="">Auto-detect from Item Class</option>
                    ${slotOptions.map((s) => `<option value="${escapeHtml(s)}" ${itemDraftSlot === s ? 'selected' : ''}>${escapeHtml(s)}</option>`).join('')}
                  </select>
                </label>
                <button type="submit" class="btn btn-sm btn-gold" ${disabledAttr} ${loadingAction === 'item' ? 'disabled' : ''}>
                  ${loadingAction === 'item' ? 'Evaluating...' : `Evaluate vs ${escapeHtml(msLabel)}`}
                </button>
              </div>
            </form>
            ${renderItemEvalResult()}
          </div>
        </details>

        <div class="card">
          <div class="card-header-row">
            <div class="inline-join"><h2 class="card-title">Equipped Gear (${items.length})</h2><span class="badge badge-${srcBadge.tone}">${escapeHtml(msLabel)} · ${escapeHtml(srcBadge.label)}</span></div>
            <button type="button" class="btn btn-sm" data-action="run-sensitivity" ${disabledAttr} ${loadingAction === 'sensitivity' ? 'disabled' : ''}>
              ${loadingAction === 'sensitivity' ? 'Probing...' : 'Affix Sensitivity'}
            </button>
          </div>
          ${renderSensitivityReport()}
          ${gearHtml}
        </div>
      </div>
    `;

    const drawerEl = container.querySelector('[data-item-tester-drawer]');
    drawerEl?.addEventListener('toggle', () => { itemTesterOpen = drawerEl.open; });

    const allActsToggle = container.querySelector('[data-roadmap-show-all]');
    allActsToggle?.addEventListener('change', () => {
      showAllRoadmapActs = Boolean(allActsToggle.checked);
      render();
      container.querySelector('[data-roadmap-show-all]')?.focus?.();
    });

    const hideToggle = container.querySelector('[data-roadmap-hide-done]');
    hideToggle?.addEventListener('change', () => {
      hideCheckedSteps = Boolean(hideToggle.checked);
      render();
      container.querySelector('[data-roadmap-hide-done]')?.focus?.();
    });

    container.querySelectorAll('[data-roadmap-check]').forEach((cb) => {
      cb.addEventListener('change', () => {
        const stepId = cb.dataset.roadmapCheck;
        if (!stepId) return;
        roadmapOverrides[stepId] = Boolean(cb.checked);
        const slug = currentOverview?.character?.slug;
        if (slug) saveRoadmapChecks(slug, roadmapOverrides);
        if (hideCheckedSteps && cb.checked) {
          render();
          const nextCb = container.querySelector('[data-roadmap-check]') || container.querySelector('[data-roadmap-hide-done]');
          nextCb?.focus?.();
        } else if (!supportsHas) {
          cb.closest('[data-roadmap-step-row]')?.classList.toggle('is-checked', Boolean(cb.checked));
        }
      });
    });

    const groupSelect = container.querySelector('[data-support-group-select]');
    groupSelect?.addEventListener('change', () => {
      selectedGroupIndex = Number(groupSelect.value || 1);
    });

    container.querySelector('[data-action="rank-supports"]')?.addEventListener('click', async () => {
      if (isOffline || !onRankSupports) return;
      loadingAction = 'supports';
      actionError = null;
      render();
      try {
        supportReport = await onRankSupports({ group_index: selectedGroupIndex, top: 15 });
      } catch (err) {
        actionError = err.message || 'Support ranking failed';
      } finally {
        loadingAction = null;
        render();
      }
    });

    container.querySelector('[data-action="run-sensitivity"]')?.addEventListener('click', async () => {
      if (isOffline || !onRunSensitivity) return;
      loadingAction = 'sensitivity';
      actionError = null;
      render();
      try {
        sensitivityReport = await onRunSensitivity();
      } catch (err) {
        actionError = err.message || 'Sensitivity probe failed';
      } finally {
        loadingAction = null;
        render();
      }
    });

    const itemForm = container.querySelector('[data-item-eval-form]');
    itemForm?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onEvalItem) return;
      const fd = new FormData(itemForm);
      itemDraftText = String(fd.get('raw_text') || '');
      itemDraftSlot = String(fd.get('slot') || '');
      itemTesterOpen = true;
      if (!itemDraftText.trim()) {
        actionError = 'Paste PoE 2 item text before running evaluation.';
        render();
        return;
      }
      loadingAction = 'item';
      actionError = null;
      render();
      try {
        itemEvalResult = await onEvalItem({
          raw_text: itemDraftText,
          slot: itemDraftSlot || undefined,
        });
      } catch (err) {
        actionError = err.message || 'Item evaluation failed';
      } finally {
        loadingAction = null;
        render();
      }
    });
  }

  return {
    update(overview) {
      const prevSlug = currentOverview?.character?.slug || null;
      const nextSlug = overview?.character?.slug || null;
      currentOverview = overview;
      supportReport = null;
      sensitivityReport = null;
      itemEvalResult = null;
      actionError = null;
      if (prevSlug !== nextSlug) {
        itemTesterOpen = false;
        selectedGroupIndex = 1;
        roadmapOverrides = nextSlug ? loadSavedRoadmapChecks(nextSlug) : {};
      }
      render();
    },
  };
}
