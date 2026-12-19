import { escapeHtml, parseRawItemHeader } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import {
  MILESTONE_LABELS,
  formatMilestoneSourceBadge,
} from '../milestones.js';
import {
  loadSavedGearViewMode,
  renderGearCardsHtml,
  renderGearPaperdollHtml,
  saveGearViewMode,
} from './gear_paperdoll.js';
import { wirePaperdollTooltips } from './item_tooltip.js';
import {
  loadSavedRoadmapChecks,
  renderSkillRoadmapHtml,
  resolveSkillRoadmap,
  saveRoadmapChecks,
} from './skill_roadmap.js';
import {
  renderItemEvalResultHtml,
  renderSensitivityReportHtml,
  renderSupportReportHtml,
} from './skills_gear_reports.js';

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
  let selectedStatSet = null;
  let selectedReplaceGemIndex = null;
  let itemDraftText = '';
  let itemDraftSlot = '';
  let itemTesterOpen = false;
  let hideCheckedSteps = false;
  let showAllRoadmapActs = false;
  let roadmapOverrides = {};
  let gearViewMode = loadSavedGearViewMode();
  let gearWeaponSet = 1;

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view skill gem roadmap, support ranking, and gear.</div>`;
      return;
    }

    const roadmap = resolveSkillRoadmap(currentOverview);
    const groupCount = roadmap.group_options?.length || currentOverview.spec?.skills?.length || 0;
    if (groupCount > 0 && (selectedGroupIndex < 1 || selectedGroupIndex > groupCount)) {
      selectedGroupIndex = 1;
      selectedStatSet = null;
      selectedReplaceGemIndex = null;
    }
    const activeGroup = (roadmap.active_groups || []).find((g) => g.group_index === selectedGroupIndex);
    if (activeGroup) {
      const validStatSet = (activeGroup.stat_sets || []).some((s) => s.index === selectedStatSet);
      if (selectedStatSet && !validStatSet) selectedStatSet = null;
      const validReplace = (activeGroup.supports || []).some(
        (s) => Number(s.gem_index) === Number(selectedReplaceGemIndex)
      );
      if (selectedReplaceGemIndex && !validReplace) selectedReplaceGemIndex = null;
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

    const hasWs2 = items.some((it) => /swap$/i.test(String(it.slot || '')));
    const hasWs3 = items.some((it) => /set 3$/i.test(String(it.slot || '')));
    if ((gearWeaponSet === 2 && !hasWs2) || (gearWeaponSet === 3 && !hasWs3)) {
      gearWeaponSet = 1;
    }

    const gearHtml = items.length
      ? gearViewMode === 'cards'
        ? renderGearCardsHtml(items, {
            runesBySlotRaw: runesBySlot,
            jewelsByKey,
            itemIssuesBySlot,
            extractLines: extractGearCardModLines,
          })
        : renderGearPaperdollHtml(items, {
            instanceId,
            weaponSet: gearWeaponSet,
            runesBySlotRaw: runesBySlot,
            jewelsByKey,
            itemIssuesBySlot,
          })
      : `<div class="panel-muted">No equipped items in spec (evaluated against starter-gear templates).</div>`;

    const wsToggleHtml =
      gearViewMode === 'paperdoll' && (hasWs2 || hasWs3)
        ? `<div class="segmented" role="group" aria-label="Weapon set">
            <button type="button" class="seg-btn ${gearWeaponSet === 1 ? 'active' : ''}" data-gear-ws="1" aria-pressed="${gearWeaponSet === 1}">WS I</button>
            ${hasWs2 ? `<button type="button" class="seg-btn ${gearWeaponSet === 2 ? 'active' : ''}" data-gear-ws="2" aria-pressed="${gearWeaponSet === 2}">WS II</button>` : ''}
            ${hasWs3 ? `<button type="button" class="seg-btn ${gearWeaponSet === 3 ? 'active' : ''}" data-gear-ws="3" aria-pressed="${gearWeaponSet === 3}">WS III</button>` : ''}
          </div>`
        : '';

    const viewToggleHtml = items.length
      ? `<div class="segmented" role="group" aria-label="Gear view mode">
          <button type="button" class="seg-btn ${gearViewMode === 'paperdoll' ? 'active' : ''}" data-gear-view="paperdoll" aria-pressed="${gearViewMode === 'paperdoll'}">Paper Doll</button>
          <button type="button" class="seg-btn ${gearViewMode === 'cards' ? 'active' : ''}" data-gear-view="cards" aria-pressed="${gearViewMode === 'cards'}">Cards</button>
        </div>`
      : '';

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
          selectedGroupIndex, selectedStatSet, selectedReplaceGemIndex, isOffline, loadingAction, supportsHas,
        })}
        ${renderSupportReportHtml(supportReport, currentOverview, { instanceId })}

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
            ${renderItemEvalResultHtml(itemEvalResult, { itemDraftText, itemDraftSlot })}
          </div>
        </details>

        <div class="card">
          <div class="card-header-row gear-head-row">
            <div class="inline-join"><h2 class="card-title">Equipped Gear (${items.length})</h2><span class="badge badge-${srcBadge.tone}">${escapeHtml(msLabel)} · ${escapeHtml(srcBadge.label)}</span></div>
            <div class="inline-join">
              ${wsToggleHtml}
              ${viewToggleHtml}
              <button type="button" class="btn btn-sm" data-action="run-sensitivity" ${disabledAttr} ${loadingAction === 'sensitivity' ? 'disabled' : ''}>
                ${loadingAction === 'sensitivity' ? 'Probing...' : 'Affix Sensitivity'}
              </button>
            </div>
          </div>
          ${renderSensitivityReportHtml(sensitivityReport, currentOverview)}
          ${gearHtml}
        </div>
      </div>
    `;

    if (gearViewMode === 'paperdoll') {
      wirePaperdollTooltips(container);
    }

    container.querySelectorAll('[data-gear-view]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const next = btn.dataset.gearView === 'cards' ? 'cards' : 'paperdoll';
        if (next === gearViewMode) return;
        gearViewMode = next;
        saveGearViewMode(next);
        render();
      });
    });

    container.querySelectorAll('[data-gear-ws]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const next = Number(btn.dataset.gearWs || 1);
        if (next === gearWeaponSet) return;
        gearWeaponSet = next;
        render();
      });
    });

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
      selectedStatSet = null;
      selectedReplaceGemIndex = null;
      render();
      container.querySelector('[data-support-group-select]')?.focus?.();
    });

    const statSetSelect = container.querySelector('[data-support-stat-set-select]');
    statSetSelect?.addEventListener('change', () => {
      const next = Number(statSetSelect.value || 0);
      selectedStatSet = next > 0 ? next : null;
    });

    const slotSelect = container.querySelector('[data-support-slot-select]');
    slotSelect?.addEventListener('change', () => {
      const next = Number(slotSelect.value || 0);
      selectedReplaceGemIndex = next > 0 ? next : null;
    });

    container.querySelector('[data-action="rank-supports"]')?.addEventListener('click', async () => {
      if (isOffline || !onRankSupports) return;
      loadingAction = 'supports';
      actionError = null;
      render();
      try {
        const req = { group_index: selectedGroupIndex, top: 15 };
        if (selectedReplaceGemIndex) req.replace_gem_index = selectedReplaceGemIndex;
        if (selectedStatSet) req.stat_set = selectedStatSet;
        supportReport = await onRankSupports(req);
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
