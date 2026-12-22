import { escapeHtml, parseRawItemHeader } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import { supportsCssHas } from '../live_state.js';
import { MILESTONE_LABELS } from '../milestones.js';
import {
  loadSavedGearViewMode,
  renderGearCardsHtml,
  renderGearPaperdollHtml,
  saveGearViewMode,
} from './gear_paperdoll.js';
import { renderGearTargetsHtml } from './gear_targets.js';
import { wirePaperdollTooltips } from './item_tooltip.js';
import { bindLiveSkillsAndGearControls } from './live_skills_controls.js';
import {
  loadSavedRoadmapChecks,
  renderSkillRoadmapHtml,
  resolveSkillRoadmap,
  saveRoadmapChecks,
} from './skill_roadmap.js';
import { wireSupportRankControls } from './skill_roadmap_options.js';
import {
  renderItemTesterDrawerHtml,
  renderStatPriorityHtml,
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
  onEquipLive,
  onOpenSlotDialog,
  onStartScanGear,
  onToggleLiveSkillStep,
  onUpdateLiveSkills,
} = {}) {
  const instanceId = ++skillsPanelInstanceSeq;
  const supportsHas = supportsCssHas();

  let currentOverview = null, supportReport = null, supportTarget = null, sensitivityReport = null, itemEvalResult = null;
  let loadingAction = null, loadingOptionalGemId = null, actionError = null, selectedGroupIndex = 1, selectedStatSet = null;
  let selectedReplaceGemIndex = null, itemDraftText = '', itemDraftSlot = '', itemTesterOpen = false, optionalSkillsOpen = false;
  let hideCheckedSteps = false, showAllRoadmapActs = false, roadmapOverrides = {};
  let gearViewMode = loadSavedGearViewMode(), gearWeaponSet = 1, priorityKey = '', priorityLoading = false;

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

    const isLiveEditable = !isOffline;
    const showPaperdoll = items.length > 0 || isLiveEditable;

    const gearHtml = showPaperdoll
      ? gearViewMode === 'cards' && items.length > 0
        ? renderGearCardsHtml(items, { runesBySlotRaw: runesBySlot, jewelsByKey, itemIssuesBySlot, isLiveEditable, extractLines: extractGearCardModLines })
        : renderGearPaperdollHtml(items, { instanceId, weaponSet: gearWeaponSet, runesBySlotRaw: runesBySlot, jewelsByKey, itemIssuesBySlot, isLiveEditable })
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

    const liveGearPromptHtml = isLiveEditable
      ? `<div class="live-slot-hint muted small-code">Level and passives follow the game's log while Companion is on. PoE 2 doesn't log gear changes, so update a slot with Scan Gear (Ctrl+C the item in game), by equipping an evaluated drop, or by clicking the slot.</div>`
      : '';

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const drawerOpen = itemTesterOpen || loadingAction === 'item' || Boolean(itemEvalResult);
    const activeMs = currentOverview.milestone || 'endgame';
    const msLabel = MILESTONE_LABELS[activeMs] || activeMs;
    const liveMs = currentOverview.character?.current_milestone || activeMs;
    const liveMsLabel = MILESTONE_LABELS[liveMs] || liveMs;

    const openDetails = Array.from(container.querySelectorAll('details[data-keep-open][open]'), (d) => d.dataset.keepOpen);
    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        ${renderSkillRoadmapHtml(roadmap, {
          instanceId, overrides: roadmapOverrides, hideDone: hideCheckedSteps,
          showAllActs: showAllRoadmapActs, activeMilestone: activeMs, specSkills: currentOverview.spec?.skills,
          selectedGroupIndex, selectedStatSet, selectedReplaceGemIndex, isOffline, loadingAction, supportsHas,
          optionsOpen: optionalSkillsOpen, loadingOptionalGemId,
        })}
        ${renderSupportReportHtml(supportReport, currentOverview, {
          instanceId, supportTarget, isOffline, loadingAction,
        })}
        ${renderItemTesterDrawerHtml({
          drawerOpen, isOffline, disabledAttr, loadingAction,
          itemDraftText, itemDraftSlot, itemEvalResult,
          jewelNodeIds: Object.keys(currentOverview.tree_state?.jewels || {}),
        })}

        <div class="card">
          <div class="card-header-row gear-head-row">
            <div class="inline-join"><h2 class="card-title">Equipped Gear (${items.length})</h2><span class="badge badge-good" title="Equipped on your live character sheet (live.toml)">Live · ${escapeHtml(liveMsLabel)}</span></div>
            <div class="inline-join">
              ${isLiveEditable ? `<button type="button" class="btn btn-sm btn-gold" data-action="scan-gear">Scan Gear</button>` : ''}
              ${wsToggleHtml}
              ${viewToggleHtml}
              <button type="button" class="btn btn-sm" data-action="run-sensitivity" ${disabledAttr} ${priorityLoading ? 'disabled' : ''}>
                ${priorityLoading ? 'Ranking...' : 'Refresh Gear Targets'}
              </button>
            </div>
          </div>
          ${liveGearPromptHtml}
          ${gearHtml}
          ${renderStatPriorityHtml(sensitivityReport, currentOverview)}
        </div>
        ${renderGearTargetsHtml(sensitivityReport, currentOverview, { loading: priorityLoading, extractLines: extractGearCardModLines })}
      </div>
    `;
    openDetails.forEach((key) => container.querySelector(`details[data-keep-open="${key}"]`)?.setAttribute('open', ''));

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

    const optDrawerEl = container.querySelector('[data-roadmap-options-drawer]');
    optDrawerEl?.addEventListener('toggle', () => { optionalSkillsOpen = optDrawerEl.open; });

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
      cb.addEventListener('change', async () => {
        const stepId = cb.dataset.roadmapCheck;
        if (!stepId) return;
        const checked = Boolean(cb.checked);
        if (!isOffline && onToggleLiveSkillStep) {
          cb.disabled = true;
          actionError = null;
          try {
            await onToggleLiveSkillStep(stepId, checked);
          } catch (err) {
            cb.checked = !checked;
            actionError = err?.message || 'Failed to sync skill roadmap step to live.toml';
            render();
          } finally {
            cb.disabled = false;
          }
          return;
        }
        roadmapOverrides[stepId] = checked;
        const slug = currentOverview?.character?.slug;
        if (slug) saveRoadmapChecks(slug, roadmapOverrides);
        if (hideCheckedSteps && checked) {
          render();
          const nextCb = container.querySelector('[data-roadmap-check]') || container.querySelector('[data-roadmap-hide-done]');
          nextCb?.focus?.();
        } else if (!supportsHas) {
          cb.closest('[data-roadmap-step-row]')?.classList.toggle('is-checked', checked);
        }
      });
    });

    bindLiveSkillsAndGearControls(container, {
      isOffline,
      isLiveEditable,
      items,
      jewelsByKey,
      onUpdateLiveSkills,
      onStartScanGear,
      onEquipLive,
      onOpenSlotDialog,
      getEvalEquipPayload: () =>
        itemDraftText.trim()
          ? {
              raw_text: itemDraftText,
              slot: itemEvalResult?.report?.resolved_slot || itemDraftSlot || undefined,
              unequip: false,
            }
          : null,
      setBusyAction: (next) => { loadingAction = next; },
      setError: (err) => { actionError = err; },
      rerender: render,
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

    const runPanelAction = async (actionName, fn, fallbackMsg, optGemId = null) => {
      loadingAction = actionName;
      loadingOptionalGemId = optGemId;
      actionError = null;
      render();
      try {
        await fn();
      } catch (err) {
        actionError = err.message || fallbackMsg;
      } finally {
        loadingAction = null;
        loadingOptionalGemId = null;
        render();
      }
    };

    const runSupportRankRequest = (req, targetMeta) => {
      if (isOffline || !onRankSupports) return;
      return runPanelAction(
        'supports',
        async () => { supportTarget = targetMeta; supportReport = await onRankSupports(req); },
        'Support ranking failed',
        targetMeta?.optional ? targetMeta.gem_id : null
      );
    };

    wireSupportRankControls(container, {
      getSelectedGroupIndex: () => selectedGroupIndex,
      getSelectedStatSet: () => selectedStatSet,
      setSelectedStatSet: (v) => { selectedStatSet = v; },
      getSelectedReplaceGemIndex: () => selectedReplaceGemIndex,
      getSupportTarget: () => supportTarget,
      onKeepOptionsOpen: () => { optionalSkillsOpen = true; },
      runSupportRankRequest,
    });

    container.querySelector('[data-action="run-sensitivity"]')?.addEventListener('click', () => refreshStatPriority(true));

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
      await runPanelAction(
        'item',
        async () => { itemEvalResult = await onEvalItem({ raw_text: itemDraftText, slot: itemDraftSlot || undefined }); },
        'Item evaluation failed'
      );
    });
  }

  async function refreshStatPriority(force) {
    const spec = currentOverview?.spec;
    const key = JSON.stringify([currentOverview?.character?.slug, currentOverview?.milestone, spec?.character?.level, spec?.items, spec?.skills]);
    if (isOffline || !onRunSensitivity || !currentOverview || (!force && key === priorityKey)) return;
    priorityKey = key;
    priorityLoading = true;
    render();
    try {
      const report = await onRunSensitivity();
      if (priorityKey === key) sensitivityReport = report;
    } catch (err) {
      if (priorityKey === key) actionError = err.message || 'Gear ranking failed';
    } finally {
      if (priorityKey === key) { priorityLoading = false; render(); }
    }
  }

  return {
    update(overview) {
      const prevSlug = currentOverview?.character?.slug || null;
      const prevKey = currentOverview
        ? `${prevSlug || ''}|${currentOverview.milestone || ''}`
        : '';
      const nextSlug = overview?.character?.slug || null;
      const nextKey = overview
        ? `${nextSlug || ''}|${overview.milestone || ''}`
        : '';
      currentOverview = overview;
      if (prevKey !== nextKey) {
        supportReport = null;
        supportTarget = null;
        loadingOptionalGemId = null;
        sensitivityReport = null;
        itemEvalResult = null;
        actionError = null;
      }
      if (prevSlug !== nextSlug) {
        itemTesterOpen = false;
        optionalSkillsOpen = false;
        selectedGroupIndex = 1;
        roadmapOverrides = nextSlug ? loadSavedRoadmapChecks(nextSlug) : {};
      }
      render();
      refreshStatPriority(false);
    },
    prefillItemTester({ slot = '', rawText = '' } = {}) {
      itemDraftSlot = String(slot || '');
      if (rawText) itemDraftText = String(rawText);
      itemTesterOpen = true;
      render();
      const ta = container.querySelector('[data-item-eval-form] textarea[name="raw_text"]');
      ta?.scrollIntoView?.({ block: 'nearest' });
      ta?.focus?.();
    },
  };
}
