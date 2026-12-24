import { escapeHtml, parseRawItemHeader } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import { renderGearCardsHtml } from './gear_paperdoll.js';
import { bindFilterStrictness, renderFilterLegendHtml, renderFilterStrictnessHtml } from './header_export.js';
import { renderGearDetailHtml, renderGearTargetsHtml, renderStageToggleHtml } from './gear_targets.js';
import { wirePaperdollTooltips } from './item_tooltip.js';
import { renderItemTesterDrawerHtml, renderStatPriorityHtml } from './skills_gear_reports.js';

const GEAR_HEADER_PREFIXES = [
  'Item Class:', 'Rarity:', 'Requires:', 'LevelReq:', 'Item Level:', 'Quality:', 'Implicits:', 'Sockets:',
  'Unique ID:', 'Variant:', 'Selected Variant:', 'Has Alt Variant:', 'Prefix:', 'Suffix:', 'Crafted:', 'League:',
  'ArmourData:', 'Radius:', 'Limited to:', 'Note:', 'Energy Shield:', 'Armour:', 'Evasion:', 'Block Chance:',
  'Physical Damage:', 'Elemental Damage:', 'Chaos Damage:', 'Critical Hit Chance:', 'Attacks per Second:',
  'Weapon Range:', 'Spirit:', 'Charm Slots:', 'Lasts ', 'Consumes ', 'Currently has ', 'Recovers ', 'Stack Size:',
];
const GEAR_EXACT_HEADERS = new Set(['Corrupted', 'Mirrored', 'Split', 'Unidentified']);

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

export function mountGearPanel(container, {
  isOffline = false,
  onRunSensitivity,
  onEvalItem,
  onEquipLive,
  onOpenSlotDialog,
  onStartScanGear,
  onInstallFilter,
} = {}) {
  let currentOverview = null, sensitivityReport = null, itemEvalResult = null, loadingAction = null, actionError = null;
  let itemDraftText = '', itemDraftSlot = '', evaluatedText = '', itemTesterOpen = false;
  let selectedSlot = '', gearStage = 'now', filterInstall = null, priorityKey = '', priorityLoading = false;

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view equipped gear and upgrades.</div>`;
      return;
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

    const isLiveEditable = !isOffline;
    const targetOptions = () => ({ selectedSlot, stage: gearStage, loading: priorityLoading, items, runes: runesBySlot, isLiveEditable });
    const lowMaxHit = (sensitivityReport?.gear_targets || []).some((t) => t.affixes.some((a) => a.fixes?.includes('max_hit')));

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const drawerOpen = itemTesterOpen || loadingAction === 'item' || Boolean(itemEvalResult);

    const openDetails = Array.from(container.querySelectorAll('details[data-keep-open][open]'), (d) => d.dataset.keepOpen);
    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        ${renderItemTesterDrawerHtml({
          drawerOpen, isOffline, disabledAttr, loadingAction,
          itemDraftText, itemDraftSlot, itemEvalResult, evaluatedText,
          jewelNodeIds: Object.keys(currentOverview.tree_state?.jewels || {}),
        })}

        <section class="card" aria-labelledby="gear-targets-title">
          <div class="card-header-row gear-head-row">
            <h2 class="card-title" id="gear-targets-title">Gear to Look For${priorityLoading ? ' <span class="badge badge-neutral" role="status">Measuring</span>' : ''}</h2>
            <div class="inline-join">
              ${renderStageToggleHtml(sensitivityReport, gearStage)}
              ${isLiveEditable ? `<button type="button" class="btn btn-sm btn-gold" data-action="scan-gear" title="Ctrl+C on gear you wear saves it here. It does not judge drops">Save Worn Gear</button>` : ''}
              <span class="filter-strictness-row">
                ${renderFilterStrictnessHtml('gear-filter-strictness', disabledAttr)}
                <button type="button" class="btn btn-sm" data-action="install-gear-filter" title="Highlight these pickups on the ground in game" ${disabledAttr} ${loadingAction === 'filter' ? 'disabled' : ''}>${loadingAction === 'filter' ? 'Writing...' : 'Update Loot Filter'}</button>
              </span>
              <button type="button" class="btn btn-sm" data-action="run-sensitivity" ${disabledAttr} ${priorityLoading ? 'disabled' : ''}>Refresh</button>
            </div>
          </div>
          ${filterInstall ? `<div class="alert alert-good" role="status">Loot filter saved. In game, pick <strong>${escapeHtml(filterInstall.filename.replace(/\.filter$/, ''))}</strong> under Options &gt; Game &gt; Item Filter. If it is already on, type <code>/reloaditemfilter</code> in chat. It adjusts to the area you are in. Update it when your gear changes and every few levels.</div>
          <details data-keep-open="filter-legend"><summary>What you will see in game</summary>${renderFilterLegendHtml(filterInstall.legend)}</details>` : ''}
          ${renderGearTargetsHtml(sensitivityReport, targetOptions())}
          <p class="muted gear-doll-note">${gearStage === 'plan'
            ? 'The final gear in your plan.'
            : `Numbers are the order to upgrade in, and ✓ means yours is better. Gold stats are the ones to get first. PoB2 measures each at an average roll for your level.${lowMaxHit ? ' Your max hit is low for this act, so life and defences rank above damage.' : ''}`}</p>
        </section>

        <details class="card" data-keep-open="worn-gear" ${isOffline ? 'open' : ''}>
          <summary class="card-title">What You Wear (${items.length})</summary>
          ${isLiveEditable ? '<p class="live-slot-hint muted">PoE 2 doesn\'t log gear changes. Update a slot here, with Save Worn Gear, or by equipping a tested item.</p>' : ''}
          ${items.length
            ? renderGearCardsHtml(items, { runesBySlotRaw: runesBySlot, jewelsByKey, itemIssuesBySlot, isLiveEditable, extractLines: extractGearCardModLines })
            : '<div class="panel-muted">No equipped items in spec (evaluated against starter-gear templates).</div>'}
          ${renderStatPriorityHtml(sensitivityReport, currentOverview)}
        </details>
      </div>
    `;
    openDetails.forEach((key) => container.querySelector(`details[data-keep-open="${key}"]`)?.setAttribute('open', ''));

    wirePaperdollTooltips(container);

    container.querySelectorAll('[data-gear-stage]').forEach((btn) => {
      btn.addEventListener('click', () => {
        gearStage = btn.dataset.gearStage;
        render();
        container.querySelector(`[data-gear-stage="${gearStage}"]`)?.focus();
      });
    });

    const slotButtons = container.querySelectorAll('[data-target-slot]');
    slotButtons.forEach((btn) => {
      btn.addEventListener('click', () => {
        selectedSlot = btn.dataset.targetSlot;
        slotButtons.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
        const detail = container.querySelector('[data-gear-detail]');
        detail.innerHTML = renderGearDetailHtml(sensitivityReport, targetOptions());
        wirePaperdollTooltips(detail);
        wireLiveSlots(detail);
      });
    });

    container.querySelector('[data-action="install-gear-filter"]')?.addEventListener('click', () => {
      if (isOffline || !onInstallFilter) return;
      runPanelAction('filter', async () => { filterInstall = await onInstallFilter(); }, 'Failed to write the loot filter');
    });

    bindFilterStrictness(container);

    const drawerEl = container.querySelector('[data-item-tester-drawer]');
    drawerEl?.addEventListener('toggle', () => { itemTesterOpen = drawerEl.open; });

    container.querySelector('[data-action="scan-gear"]')?.addEventListener('click', () => onStartScanGear?.());

    container.querySelector('[data-action="equip-eval-item"]')?.addEventListener('click', () => {
      if (isOffline || !onEquipLive) return;
      runPanelAction(
        'equip',
        () => onEquipLive({ raw_text: evaluatedText, slot: itemEvalResult?.report?.resolved_slot || itemDraftSlot || undefined, unequip: false }),
        'Failed to equip item to Live'
      );
    });

    const wireLiveSlots = (root) => root.querySelectorAll('[data-live-slot]').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        if (!isLiveEditable || !onOpenSlotDialog) return;
        e.preventDefault();
        const slot = btn.dataset.liveSlot;
        const target = slot.trim().toLowerCase();
        const item = items.find((it) => {
          if (it.slot) return String(it.slot).trim().toLowerCase() === target;
          return `jewel ${jewelsByKey.get(String(it.key || ''))}` === target;
        });
        onOpenSlotDialog({ slot, item: item || null });
      });
    });
    wireLiveSlots(container);

    container.querySelectorAll('[data-live-unequip]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        if (!isLiveEditable || !onEquipLive || !btn.dataset.liveUnequip) return;
        actionError = null;
        try {
          await onEquipLive({ slot: btn.dataset.liveUnequip, unequip: true });
        } catch (err) {
          actionError = err?.message || 'Failed to unequip slot';
          render();
        }
      });
    });

    container.querySelector('[data-action="run-sensitivity"]')?.addEventListener('click', () => refreshStatPriority(true));

    const itemForm = container.querySelector('[data-item-eval-form]');
    itemForm?.addEventListener('input', () => {
      const fd = new FormData(itemForm);
      itemDraftText = String(fd.get('raw_text') || '');
      itemDraftSlot = String(fd.get('slot') || '');
    });
    itemForm?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onEvalItem) return;
      itemTesterOpen = true;
      if (!itemDraftText.trim()) {
        actionError = 'Paste PoE 2 item text before running evaluation.';
        render();
        return;
      }
      await runPanelAction(
        'item',
        async () => {
          const rawText = itemDraftText;
          itemEvalResult = await onEvalItem({ raw_text: rawText, slot: itemDraftSlot || undefined });
          evaluatedText = rawText;
        },
        'Item evaluation failed'
      );
    });
  }

  async function runPanelAction(actionName, fn, fallbackMsg) {
    loadingAction = actionName;
    actionError = null;
    render();
    try {
      await fn();
    } catch (err) {
      actionError = err?.message || fallbackMsg;
    } finally {
      loadingAction = null;
      render();
    }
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
      const slugChanged = currentOverview?.character?.slug !== overview?.character?.slug;
      if (slugChanged || currentOverview?.milestone !== overview?.milestone) {
        sensitivityReport = null;
        itemEvalResult = null;
        actionError = null;
      }
      if (slugChanged) {
        itemTesterOpen = false;
        selectedSlot = '';
        gearStage = 'now';
        filterInstall = null;
      }
      currentOverview = overview;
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
