import { escapeHtml, parseRawItemHeader, readStorage, writeStorage } from '../core.js';
import {
  renderItemThumbHtml,
  renderSlotSilhouetteSvg,
  resolveItemArt,
  resolveRuneIcon,
} from '../game_assets.js';
import {
  extractSlotRunesMap,
  parseDetailedPoeItem,
  renderPoeItemTooltipHtml,
} from './item_tooltip.js';

const GEAR_VIEW_STORAGE_KEY = 'poe2lab.gearViewMode';

const TWO_HAND_NO_OFFHAND_CLASSES = [
  'staves', 'quarterstaves', 'two hand maces', 'two hand swords', 'two hand axes',
  'crossbows', 'talismans', 'warstaves',
];

export function loadSavedGearViewMode(storage = globalThis.window?.localStorage) {
  return readStorage(GEAR_VIEW_STORAGE_KEY, storage) === 'cards' ? 'cards' : 'paperdoll';
}

export function saveGearViewMode(mode, storage = globalThis.window?.localStorage) {
  writeStorage(GEAR_VIEW_STORAGE_KEY, mode === 'cards' ? 'cards' : 'paperdoll', storage);
}

export function isTwoHandBlockingOffhand(raw) {
  const lower = String(raw || '').toLowerCase();
  const clsMatch = lower.match(/^item class:\s*(.+)$/m);
  if (clsMatch) {
    const cls = clsMatch[1].trim();
    if (cls.includes('bow') && !cls.includes('crossbow')) return false;
    if (TWO_HAND_NO_OFFHAND_CLASSES.some((c) => cls.includes(c))) return true;
  }
  return false;
}

export function slotToSilhouetteKind(slotName) {
  const s = String(slotName || '').toLowerCase();
  if (s.includes('weapon 2') || s.includes('quiver') || s.includes('shield')) return 'offhand';
  if (s.includes('weapon')) return 'weapon';
  if (s.includes('helmet') || s.includes('helm')) return 'helmet';
  if (s.includes('body')) return 'body';
  if (s.includes('glove')) return 'gloves';
  if (s.includes('boot')) return 'boots';
  if (s.includes('amulet')) return 'amulet';
  if (s.includes('ring')) return 'ring';
  if (s.includes('belt')) return 'belt';
  if (s.includes('flask')) return 'flask';
  if (s.includes('charm')) return 'charm';
  if (s.includes('jewel') || s.includes('coin')) return 'jewel';
  return 'weapon';
}

function renderRuneOverlayHtml(runes, socketCount) {
  const total = Math.max(runes.length, socketCount || 0);
  if (total <= 0) return '';
  const slots = [];
  for (let i = 0; i < Math.min(total, 4); i += 1) {
    const runeName = runes[i] || '';
    if (runeName) {
      const rUrl = resolveRuneIcon(runeName);
      slots.push(
        `<span class="pd-rune-socket is-filled" title="${escapeHtml(runeName)}">${rUrl ? `<img class="pd-rune-img" src="${escapeHtml(rUrl)}" alt="" loading="lazy" decoding="async" />` : `<span class="pd-rune-glyph" aria-hidden="true">◆</span>`}</span>`
      );
    } else {
      slots.push(`<span class="pd-rune-socket is-empty" aria-hidden="true"></span>`);
    }
  }
  return `<span class="pd-rune-cluster" aria-hidden="true">${slots.join('')}</span>`;
}

function isSwitchedOffFlaskOrCharm(item) {
  return /^(flask|charm) /i.test(String(item?.slot || '')) && !item?.active;
}

function renderPaperdollSlotHtml({
  area,
  slotKey,
  canonicalSlot,
  slotLabel,
  silhouette,
  item,
  ghostItem = null,
  slotRunes = [],
  hasCovIssue = false,
  isLiveEditable = false,
  tipId,
}) {
  if (!item) {
    if (ghostItem) {
      const gp = parseRawItemHeader(ghostItem.raw || '');
      const gArt = resolveItemArt({ title: gp.title, baseName: gp.baseName, rarity: gp.rarity, raw: ghostItem.raw });
      return `
        <div class="pd-slot pd-area-${area} is-ghost" aria-label="${escapeHtml(slotLabel)} occupied by two-handed weapon">
          ${gArt?.url ? `<img class="pd-item-img pd-ghost-img" src="${escapeHtml(gArt.url)}" alt="" loading="lazy" decoding="async" />` : renderSlotSilhouetteSvg(silhouette)}
          <span class="pd-slot-tag">${escapeHtml(slotLabel)}</span>
        </div>
      `;
    }
    if (isLiveEditable) {
      return `
        <button type="button" class="pd-slot pd-area-${area} is-empty is-live-slot" data-live-slot="${escapeHtml(canonicalSlot)}" aria-label="${escapeHtml(slotLabel)} (empty — click to equip live item)" title="Click to paste & equip item into ${escapeHtml(canonicalSlot)}">
          ${renderSlotSilhouetteSvg(silhouette)}
          <span class="pd-slot-tag">${escapeHtml(slotLabel)} +</span>
        </button>
      `;
    }
    return `
      <div class="pd-slot pd-area-${area} is-empty" aria-label="${escapeHtml(slotLabel)} (empty)">
        ${renderSlotSilhouetteSvg(silhouette)}
        <span class="pd-slot-tag">${escapeHtml(slotLabel)}</span>
      </div>
    `;
  }

  const detailed = parseDetailedPoeItem(item.raw || '', slotRunes);
  const rar = (detailed.rarity || 'Normal').toLowerCase();
  const art = resolveItemArt({ title: detailed.title, baseName: detailed.baseName, rarity: detailed.rarity, raw: item.raw });
  const displayName = detailed.title || detailed.baseName || slotLabel;
  const accessibleName = `${slotLabel}: ${displayName}${detailed.title && detailed.baseName ? ` (${detailed.baseName})` : ''}, ${detailed.rarity}${isLiveEditable ? ' — click to edit live slot' : ''}`;
  const isInactive = isSwitchedOffFlaskOrCharm(item);

  const cornerBadges = [];
  if (item.build_enabler) cornerBadges.push(`<span class="pd-flag-dot pd-flag-enabler" title="Build Enabler">★</span>`);
  if (hasCovIssue) cornerBadges.push(`<span class="pd-flag-dot pd-flag-warn" title="Partial PoB2 coverage">!</span>`);

  return `
    <div class="pd-slot-wrap pd-area-${area}">
      <button
        type="button"
        class="pd-slot rarity-${escapeHtml(rar)}${isInactive ? ' is-inactive' : ''}${isLiveEditable ? ' is-live-slot' : ''}"
        data-pd-slot="${escapeHtml(slotKey)}"
        ${isLiveEditable ? `data-live-slot="${escapeHtml(canonicalSlot)}"` : ''}
        interestfor="${escapeHtml(tipId)}"
        popovertarget="${escapeHtml(tipId)}"
        popovertargetaction="show"
        aria-label="${escapeHtml(accessibleName)}"
      >
        ${art?.url ? `<img class="pd-item-img" src="${escapeHtml(art.url)}" alt="" loading="lazy" decoding="async" />` : renderSlotSilhouetteSvg(silhouette)}
        ${renderRuneOverlayHtml(slotRunes, detailed.socketCount)}
        ${cornerBadges.length ? `<span class="pd-corner-flags" aria-hidden="true">${cornerBadges.join('')}</span>` : ''}
        <span class="pd-slot-caption" aria-hidden="true">${escapeHtml(displayName)}</span>
      </button>
      <div id="${escapeHtml(tipId)}" popover="hint" class="gear-tip-popover">
        ${renderPoeItemTooltipHtml(item, { slotLabel, slotRunes, hasCovIssue, detailed, art })}
      </div>
    </div>
  `;
}

export function renderGearPaperdollHtml(items, {
  instanceId = 1,
  weaponSet = 1,
  runesBySlotRaw = {},
  jewelsByKey = new Map(),
  itemIssuesBySlot = new Set(),
  isLiveEditable = false,
} = {}) {
  const runesMap = extractSlotRunesMap(runesBySlotRaw);
  const bySlot = new Map();
  const extras = [];

  for (const it of items) {
    if (it.slot) {
      bySlot.set(String(it.slot).trim().toLowerCase(), it);
    } else {
      extras.push(it);
    }
  }

  const ws1Key = weaponSet === 2 ? 'weapon 1 swap' : weaponSet === 3 ? 'weapon 1 set 3' : 'weapon 1';
  const ws2Key = weaponSet === 2 ? 'weapon 2 swap' : weaponSet === 3 ? 'weapon 2 set 3' : 'weapon 2';
  const w1Item = bySlot.get(ws1Key) || (weaponSet === 1 ? null : bySlot.get('weapon 1') || null);
  const w2Item = bySlot.get(ws2Key) || null;
  const ghostOffhand = !w2Item && w1Item && isTwoHandBlockingOffhand(w1Item.raw) ? w1Item : null;

  const hasRing3 = bySlot.has('ring 3');
  const getRunes = (slotKey) => runesMap.get(slotKey) || [];
  const hasIssue = (it, slotName) => {
    if (!it) return false;
    const parsed = parseRawItemHeader(it.raw || '');
    return itemIssuesBySlot.has(String(it.slot || slotName)) || itemIssuesBySlot.has(parsed.title || parsed.baseName);
  };

  let tipSeq = 0;
  const mkSlot = (area, slotKey, canonicalSlot, slotLabel, silhouette, itemOverride, ghost = null) => {
    const it = itemOverride !== undefined ? itemOverride : bySlot.get(slotKey) || null;
    const actualKey = it?.slot ? String(it.slot).trim().toLowerCase() : slotKey;
    return renderPaperdollSlotHtml({
      area,
      slotKey: actualKey,
      canonicalSlot: it?.slot || canonicalSlot,
      slotLabel,
      silhouette,
      item: it,
      ghostItem: ghost,
      slotRunes: getRunes(actualKey),
      hasCovIssue: hasIssue(it, slotLabel),
      isLiveEditable,
      tipId: `gear-tip-${instanceId}-${++tipSeq}`,
    });
  };

  const ws1Canonical = weaponSet === 2 ? 'Weapon 1 Swap' : weaponSet === 3 ? 'Weapon 1 Set 3' : 'Weapon 1';
  const ws2Canonical = weaponSet === 2 ? 'Weapon 2 Swap' : weaponSet === 3 ? 'Weapon 2 Set 3' : 'Weapon 2';
  const mainGridHtml = `
    <div class="paperdoll-main${hasRing3 ? ' has-ring3' : ''}">
      ${mkSlot('weapon1', ws1Key, ws1Canonical, weaponSet > 1 ? `Weapon 1 (WS${weaponSet})` : 'Weapon 1', 'weapon', w1Item)}
      ${mkSlot('helmet', 'helmet', 'Helmet', 'Helmet', 'helmet')}
      ${mkSlot('weapon2', ws2Key, ws2Canonical, weaponSet > 1 ? `Weapon 2 (WS${weaponSet})` : 'Weapon 2', 'offhand', w2Item, ghostOffhand)}
      ${mkSlot('ring1', 'ring 1', 'Ring 1', 'Ring 1', 'ring')}
      ${mkSlot('body', 'body armour', 'Body Armour', 'Body Armour', 'body')}
      ${mkSlot('amulet', 'amulet', 'Amulet', 'Amulet', 'amulet')}
      ${mkSlot('ring2', 'ring 2', 'Ring 2', 'Ring 2', 'ring')}
      ${hasRing3 ? mkSlot('ring3', 'ring 3', 'Ring 3', 'Ring 3', 'ring') : ''}
      ${mkSlot('gloves', 'gloves', 'Gloves', 'Gloves', 'gloves')}
      ${mkSlot('belt', 'belt', 'Belt', 'Belt', 'belt')}
      ${mkSlot('boots', 'boots', 'Boots', 'Boots', 'boots')}
    </div>
  `;

  const trayHtml = `
    <div class="paperdoll-tray">
      ${mkSlot('flask1', 'flask 1', 'Flask 1', 'Life Flask', 'flask')}
      ${mkSlot('charm1', 'charm 1', 'Charm 1', 'Charm 1', 'charm')}
      ${mkSlot('charm2', 'charm 2', 'Charm 2', 'Charm 2', 'charm')}
      ${mkSlot('charm3', 'charm 3', 'Charm 3', 'Charm 3', 'charm')}
      ${mkSlot('flask2', 'flask 2', 'Flask 2', 'Mana Flask', 'flask')}
    </div>
  `;

  const coinsAndJewels = [
    ...['charm 4', 'charm 5', 'charm 6', "prospero's coin 1", "prospero's coin 2"].map((k) => bySlot.get(k)).filter(Boolean),
    ...extras,
  ];
  const extrasHtml = coinsAndJewels.length
    ? `
      <div class="paperdoll-extras">
        <div class="paperdoll-extras-title">Socketed Jewels &amp; Relics (${coinsAndJewels.length})</div>
        <div class="paperdoll-extras-row">
          ${coinsAndJewels
            .map((it) => {
              const nid = !it.slot ? jewelsByKey.get(String(it.key || '')) : null;
              const canonical = it.slot || (nid != null ? `Jewel ${nid}` : it.key || 'Jewel');
              const label = it.slot || (nid != null ? `Jewel #${nid}` : it.key || 'Jewel');
              return mkSlot('extra', label.toLowerCase(), canonical, label, 'jewel', it);
            })
            .join('')}
        </div>
      </div>
    `
    : '';

  return `<div class="paperdoll-stage" data-gear-paperdoll>${mainGridHtml}${trayHtml}${extrasHtml}</div>`;
}

export function renderGearCardsHtml(items, {
  runesBySlotRaw = {},
  jewelsByKey = new Map(),
  itemIssuesBySlot = new Set(),
  isLiveEditable = false,
  extractLines,
} = {}) {
  const runesMap = extractSlotRunesMap(runesBySlotRaw);
  return `
    <div class="gear-grid" data-gear-cards>
      ${items
        .map((it) => {
          const parsed = parseRawItemHeader(it.raw || '');
          const rarityClass = `rarity-${parsed.rarity.toLowerCase()}`;
          const bodyLines = extractLines(it.raw || '', parsed, 6);
          const jewelNodeId = !it.slot ? jewelsByKey.get(String(it.key || '')) : null;
          const slotLabel = it.slot || (jewelNodeId != null ? `Jewel #${jewelNodeId}` : it.key);
          const canonicalSlot = it.slot || (jewelNodeId != null ? `Jewel ${jewelNodeId}` : it.key);
          const slotRunes = it.slot ? runesMap.get(String(it.slot).trim().toLowerCase()) || [] : [];
          const hasCovIssue =
            itemIssuesBySlot.has(String(it.slot || '')) || itemIssuesBySlot.has(parsed.title || parsed.baseName);
          const thumbHtml = renderItemThumbHtml({
            title: parsed.title,
            baseName: parsed.baseName,
            rarity: parsed.rarity,
            slotKind: slotToSilhouetteKind(slotLabel),
            raw: it.raw,
            size: 'md',
          });
          return `
            <div class="gear-card ${rarityClass} ${isSwitchedOffFlaskOrCharm(it) ? 'disabled' : ''}">
              <div class="gear-card-head">
                <span class="gear-slot">${escapeHtml(slotLabel)}</span>
                <span class="inline-join">
                  ${it.build_enabler ? `<span class="badge badge-gold">Enabler</span>` : ''}
                  ${isSwitchedOffFlaskOrCharm(it) ? `<span class="badge badge-neutral">Inactive</span>` : ''}
                  ${hasCovIssue ? `<span class="badge badge-warn">Partial PoB2</span>` : ''}
                  <span class="badge badge-neutral">${escapeHtml(parsed.rarity)}</span>
                </span>
              </div>
              <div class="gear-card-identity">
                ${thumbHtml}
                <div class="gear-card-titles">
                  <div class="gear-name">${escapeHtml(parsed.title || parsed.baseName)}</div>
                  ${parsed.title ? `<div class="gear-base">${escapeHtml(parsed.baseName)}</div>` : ''}
                </div>
              </div>
              ${
                slotRunes.length
                  ? `<div class="gear-card-runes">${slotRunes
                      .map((r) => {
                        const rUrl = resolveRuneIcon(r);
                        return `<span class="gear-rune-chip">${rUrl ? `<img class="gear-rune-mini" src="${escapeHtml(rUrl)}" alt="" loading="lazy" decoding="async" />` : ''}${escapeHtml(r)}</span>`;
                      })
                      .join('')}</div>`
                  : ''
              }
              <ul class="gear-mods">
                ${bodyLines.map((l) => `<li>${escapeHtml(l)}</li>`).join('')}
              </ul>
              ${
                isLiveEditable
                  ? `<div class="gear-card-actions">
                      <button type="button" class="btn btn-xs" data-live-slot="${escapeHtml(canonicalSlot)}">Replace</button>
                      <button type="button" class="btn btn-xs btn-danger" data-live-unequip="${escapeHtml(canonicalSlot)}">Unequip</button>
                    </div>`
                  : ''
              }
            </div>
          `;
        })
        .join('')}
    </div>
  `;
}
