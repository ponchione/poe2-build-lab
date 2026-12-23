import { escapeHtml, parseRawItemHeader } from '../core.js';
import {
  renderItemThumbHtml,
  renderSlotSilhouetteSvg,
  resolveItemArt,
  resolveRuneIcon,
} from '../game_assets.js';
import { extractSlotRunesMap } from './item_tooltip.js';

const DOLL_AREAS = {
  'Weapon 1': 'weapon1',
  Helmet: 'helmet',
  'Weapon 2': 'weapon2',
  'Ring 1': 'ring1',
  'Body Armour': 'body',
  Amulet: 'amulet',
  'Ring 2': 'ring2',
  Gloves: 'gloves',
  Belt: 'belt',
  Boots: 'boots',
};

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

function isSwitchedOffFlaskOrCharm(item) {
  return /^(flask|charm) /i.test(String(item?.slot || '')) && !item?.active;
}

function renderPaperdollSlotHtml(area, { slot, label, item, rank, keep }, selectedSlot) {
  const art = item ? resolveItemArt(item) : null;
  const name = item?.title || item?.baseName || '';
  const state = keep ? ', yours is better' : rank ? `, upgrade ${rank}` : '';
  const mark = keep ? '✓' : rank;
  return `
    <button
      type="button"
      class="pd-slot pd-area-${area}${item ? ` rarity-${escapeHtml(item.rarity.toLowerCase())}` : ' is-empty'}${keep ? ' is-keep' : ''}"
      data-target-slot="${escapeHtml(slot)}"
      aria-pressed="${slot === selectedSlot}"
      aria-label="${escapeHtml(`${label}${name ? `: ${name}` : ''}${state}`)}"
    >
      ${art?.url ? `<img class="pd-item-img" src="${escapeHtml(art.url)}" alt="" loading="lazy" decoding="async" />` : renderSlotSilhouetteSvg(slotToSilhouetteKind(slot))}
      ${mark ? `<span class="pd-rank" aria-hidden="true">${mark}</span>` : ''}
      <span class="${name ? 'pd-slot-caption' : 'pd-slot-tag'}" aria-hidden="true">${escapeHtml(item?.caption || name || label)}</span>
    </button>
  `;
}

export function renderGearPaperdollHtml(slots, { selectedSlot = '' } = {}) {
  const buttons = Object.entries(DOLL_AREAS).map(([key, area]) => {
    const entry = slots.find((s) => s.slot === key || s.slot.startsWith(`${key} S`));
    return entry ? renderPaperdollSlotHtml(area, entry, selectedSlot) : '';
  });
  return `<div class="paperdoll-stage" data-gear-paperdoll><div class="paperdoll-main">${buttons.join('')}</div></div>`;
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
