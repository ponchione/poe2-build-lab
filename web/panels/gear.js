import { escapeHtml, parseRawItemHeader } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import {
  loadSavedGearViewMode,
  renderGearCardsHtml,
  renderGearPaperdollHtml,
  saveGearViewMode,
} from './gear_paperdoll.js';
import { renderGearTargetsHtml } from './gear_targets.js';
import { wirePaperdollTooltips } from './item_tooltip.js';
import { renderItemTesterDrawerHtml, renderStatPriorityHtml } from './skills_gear_reports.js';

let gearPanelInstanceSeq = 0;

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
} = {}) {
  const instanceId = ++gearPanelInstanceSeq;

  let currentOverview = null, sensitivityReport = null, itemEvalResult = null, loadingAction = null, actionError = null;
  let itemDraftText = '', itemDraftSlot = '', evaluatedText = '', itemTesterOpen = false;
  let gearViewMode = loadSavedGearViewMode(), gearWeaponSet = 1, priorityKey = '', priorityLoading = false;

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

    const openDetails = Array.from(container.querySelectorAll('details[data-keep-open][open]'), (d) => d.dataset.keepOpen);
    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        ${renderItemTesterDrawerHtml({
          drawerOpen, isOffline, disabledAttr, loadingAction,
          itemDraftText, itemDraftSlot, itemEvalResult, evaluatedText,
          jewelNodeIds: Object.keys(currentOverview.tree_state?.jewels || {}),
        })}

        <div class="card">
          <div class="card-header-row gear-head-row">
            <h2 class="card-title" title="Equipped on your live character sheet (live.toml)">Equipped Gear (${items.length})</h2>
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

    container.querySelector('[data-action="scan-gear"]')?.addEventListener('click', () => onStartScanGear?.());

    container.querySelector('[data-action="equip-eval-item"]')?.addEventListener('click', () => {
      if (isOffline || !onEquipLive) return;
      runPanelAction(
        'equip',
        () => onEquipLive({ raw_text: evaluatedText, slot: itemEvalResult?.report?.resolved_slot || itemDraftSlot || undefined, unequip: false }),
        'Failed to equip item to Live'
      );
    });

    container.querySelectorAll('[data-live-slot]').forEach((btn) => {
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
      if (slugChanged) itemTesterOpen = false;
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
