import { escapeHtml, parseRawItemHeader } from '../core.js';
import { resolveItemArt, resolveRuneIcon } from '../game_assets.js';

export const TIP_PROPERTY_PREFIXES = [
  'Item Class:', 'Quality:', 'Physical Damage:', 'Elemental Damage:', 'Chaos Damage:',
  'Critical Hit Chance:', 'Attacks per Second:', 'Weapon Range:', 'Armour:', 'Evasion:',
  'Energy Shield:', 'Block Chance:', 'Spirit:', 'Charm Slots:', 'Lasts ', 'Consumes ',
  'Currently has ', 'Recovers ', 'Radius:', 'Limited to:',
];

export const TIP_META_PREFIXES = [
  'Rarity:', 'Unique ID:', 'Variant:', 'Selected Variant:', 'Has Alt Variant:',
  'Prefix:', 'Suffix:', 'Crafted:', 'League:', 'ArmourData:', 'Note:', 'Implicits:',
  'Stack Size:',
];

export const TIP_STATUS_EXACT = new Set(['Corrupted', 'Mirrored', 'Split', 'Unidentified']);

let tipGlobalListenersInstalled = false;
const tipOwnedTriggers = new WeakSet();
const tipKeydownWiredContainers = new WeakSet();
const tipActiveFallbackByContainer = new WeakMap();

export function extractSlotRunesMap(rawRunes) {
  const bySlot = new Map();
  if (!rawRunes || typeof rawRunes !== 'object') return bySlot;
  const entries = [];
  for (const [k, v] of Object.entries(rawRunes)) {
    if (Array.isArray(v)) {
      const slotKey = k.trim().toLowerCase();
      v.forEach((name, idx) => {
        if (String(name || '').trim()) entries.push({ slotKey, order: idx + 1, name: String(name).trim() });
      });
      continue;
    }
    const name = String(v || '').trim();
    if (!name) continue;
    const match = k.match(/^(.+?)\s+rune\s*(\d+)?$/i);
    const slotKey = (match ? match[1] : k).trim().toLowerCase();
    const order = match && match[2] ? Number(match[2]) : 99;
    entries.push({ slotKey, order, name });
  }
  entries.sort((a, b) => a.order - b.order);
  for (const e of entries) {
    if (!bySlot.has(e.slotKey)) bySlot.set(e.slotKey, []);
    bySlot.get(e.slotKey).push(e.name);
  }
  return bySlot;
}

export function parseDetailedPoeItem(raw, slotRunes = []) {
  const parsed = parseRawItemHeader(raw || '');
  const properties = [];
  const requirements = [];
  const implicits = [];
  const enchants = [];
  const runeMods = [];
  const explicits = [];
  const statuses = [];
  let itemLevel = null;
  let socketCount = 0;

  for (const rawLine of String(raw || '').split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line === '--------') continue;
    if (line === parsed.title || line === parsed.baseName) continue;
    if (TIP_META_PREFIXES.some((p) => line.startsWith(p))) continue;

    if (line.startsWith('Sockets:')) {
      const val = line.slice('Sockets:'.length).trim();
      socketCount = (val.match(/[SRGBAW]/gi) || []).length;
      continue;
    }
    if (line.startsWith('Item Level:')) {
      itemLevel = line.slice('Item Level:'.length).trim();
      continue;
    }
    if (line.startsWith('Requires:') || line.startsWith('LevelReq:')) {
      requirements.push(line.replace(/^LevelReq:\s*/, 'Requires Level '));
      continue;
    }
    if (TIP_STATUS_EXACT.has(line)) {
      statuses.push(line);
      continue;
    }
    if (TIP_PROPERTY_PREFIXES.some((p) => line.startsWith(p))) {
      properties.push(line);
      continue;
    }

    const tags = [];
    const cleaned = line
      .replace(/\{([^}]+)\}\s*/g, (_, t) => {
        tags.push(t.trim().toLowerCase());
        return '';
      })
      .trim();
    if (!cleaned) continue;

    if (tags.includes('enchant')) {
      enchants.push(cleaned);
    } else if (tags.includes('implicit')) {
      implicits.push(cleaned);
    } else if (tags.includes('rune')) {
      runeMods.push(cleaned);
    } else {
      explicits.push({ text: cleaned, kind: ['fractured', 'crafted'].find((tag) => tags.includes(tag)) || 'explicit' });
    }
  }

  return {
    ...parsed,
    itemLevel,
    socketCount: Math.max(socketCount, slotRunes.length),
    runes: slotRunes,
    properties,
    requirements,
    enchants,
    implicits,
    runeMods,
    explicits,
    statuses,
  };
}

function tipSection(modifier, rows) {
  return rows.length ? `<div class="poe-tip-section poe-tip-${modifier}">${rows.join('')}</div>` : '';
}

const tipRow = (text) => `<div>${escapeHtml(text)}</div>`;

function tipPropertyRow(line) {
  const colon = line.indexOf(':');
  if (colon <= 0) return tipRow(line);
  return `<div><span class="poe-tip-label">${escapeHtml(line.slice(0, colon + 1))}</span> <span class="poe-tip-val">${escapeHtml(line.slice(colon + 1).trim())}</span></div>`;
}

export function renderPoeItemTooltipHtml(item, { slotLabel = '', slotRunes = [] } = {}) {
  const d = parseDetailedPoeItem(item.raw, slotRunes);
  const art = resolveItemArt({ title: d.title, baseName: d.baseName, rarity: d.rarity, raw: item.raw });
  const requirements = [...(d.itemLevel ? [`Item Level ${d.itemLevel}`] : []), ...d.requirements].map(escapeHtml).join(' · ');

  const runesSectionHtml =
    d.runes.length || d.runeMods.length
      ? `<div class="poe-tip-section poe-tip-runes">
          ${d.runes
            .map((r) => {
              const rUrl = resolveRuneIcon(r);
              return `<div class="poe-tip-rune-row">${rUrl ? `<img class="poe-tip-rune-icon" src="${escapeHtml(rUrl)}" alt="" loading="lazy" decoding="async" />` : `<span class="poe-tip-rune-dot" aria-hidden="true"></span>`}<span>${escapeHtml(r)}</span></div>`;
            })
            .join('')}
          ${d.runeMods.map((m) => `<div class="poe-tip-rune-mod">${escapeHtml(m)}</div>`).join('')}
        </div>`
      : '';

  const flags = [];
  if (item.build_enabler) flags.push(`<span class="badge badge-gold">Build Enabler</span>`);
  if (item.active === false) flags.push(`<span class="badge badge-neutral">Inactive</span>`);
  for (const st of d.statuses) flags.push(`<span class="badge badge-bad">${escapeHtml(st)}</span>`);

  return `
    <div class="poe-item-tooltip rarity-${escapeHtml((d.rarity || 'Normal').toLowerCase())}">
      <div class="poe-tip-head">
        <div class="poe-tip-titles">
          ${slotLabel ? `<div class="poe-tip-slot">${escapeHtml(slotLabel)}</div>` : ''}
          <div class="poe-tip-name">${escapeHtml(d.title || d.baseName || 'Item')}</div>
          ${d.title && d.baseName ? `<div class="poe-tip-base">${escapeHtml(d.baseName)}</div>` : ''}
        </div>
        ${art?.url ? `<img class="poe-tip-art" src="${escapeHtml(art.url)}" alt="" loading="lazy" decoding="async" />` : ''}
      </div>
      ${tipSection('props', d.properties.map(tipPropertyRow))}
      ${tipSection('req', requirements ? [requirements] : [])}
      ${tipSection('enchant', d.enchants.map(tipRow))}
      ${tipSection('implicit', d.implicits.map(tipRow))}
      ${runesSectionHtml}
      ${tipSection('mods', d.explicits.map((m) => `<div class="poe-mod-${m.kind}">${escapeHtml(m.text)}</div>`))}
      ${tipSection('flags', flags)}
    </div>
  `;
}

function supportsPopoverHint() {
  const probe = document.createElement('div');
  probe.popover = 'hint';
  return probe.popover === 'hint';
}

function positionTooltipNearAnchor(trigger, tip) {
  if (typeof window === 'undefined' || !trigger || !tip) return;
  if (window.CSS?.supports?.('position-area: block-end')) return;
  const rect = trigger.getBoundingClientRect();
  const vw = window.innerWidth || 1280;
  const vh = window.innerHeight || 720;
  const pad = 10;
  const tipRect = tip.getBoundingClientRect();
  const tw = tipRect.width || 300;
  const th = tipRect.height || 220;

  let left = rect.right + 10;
  if (left + tw + pad > vw) {
    left = rect.left - tw - 10;
  }
  if (left < pad) {
    left = Math.max(pad, Math.min(vw - tw - pad, rect.left + (rect.width - tw) / 2));
  }
  let top = rect.top;
  if (top + th + pad > vh) {
    top = Math.max(pad, vh - th - pad);
  }
  if (top < pad) top = pad;
  tip.style.left = `${Math.round(left)}px`;
  tip.style.top = `${Math.round(top)}px`;
}

function installGlobalTooltipSync() {
  if (tipGlobalListenersInstalled || typeof document === 'undefined') return;
  tipGlobalListenersInstalled = true;

  if (!supportsPopoverHint()) {
    document.addEventListener(
      'beforetoggle',
      (e) => {
        const target = e.target;
        if (!target || target.getAttribute?.('popover') !== 'hint') return;
        if (e.newState === 'open' && target.id && document.querySelector(`[popovertarget="${CSS.escape ? CSS.escape(target.id) : target.id}"]`)) {
          target.popover = 'auto';
        }
      },
      true
    );
  }

  document.addEventListener(
    'toggle',
    (e) => {
      const pop = e.target;
      if (!pop?.id || !pop.classList?.contains('gear-tip-popover')) return;
      const isOpen = e.newState === 'open';
      const escId = CSS.escape ? CSS.escape(pop.id) : pop.id;
      document.querySelectorAll(`[interestfor="${escId}"]`).forEach((trig) => {
        if (tipOwnedTriggers.has(trig)) {
          trig.setAttribute('aria-expanded', String(isOpen));
        }
        if (isOpen) {
          positionTooltipNearAnchor(trig, pop);
        }
      });
    },
    true
  );
}

export function wirePaperdollTooltips(container) {
  if (!container || typeof document === 'undefined') return;
  installGlobalTooltipSync();

  const supportsNativeInterest =
    typeof HTMLButtonElement !== 'undefined' && 'interestForElement' in HTMLButtonElement.prototype;
  const supportsNativePopover =
    typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');

  const triggers = Array.from(container.querySelectorAll('[interestfor]'));

  const hideFallbackTip = (tip, trigger) => {
    if (!tip) return;
    if (supportsNativePopover) {
      try {
        if (tip.matches(':popover-open')) tip.hidePopover();
      } catch {}
    } else {
      tip.classList.remove('is-open');
      if (trigger) trigger.setAttribute('aria-expanded', 'false');
    }
    if (tipActiveFallbackByContainer.get(container) === tip) tipActiveFallbackByContainer.delete(container);
  };

  for (const trigger of triggers) {
    const tipId = trigger.getAttribute('interestfor');
    if (!tipId) continue;
    const tip = document.getElementById(tipId);
    if (!tip) continue;

    if (!tip.hasAttribute('role')) tip.setAttribute('role', 'tooltip');
    if (!trigger.hasAttribute('aria-expanded')) {
      trigger.setAttribute('aria-expanded', 'false');
      tipOwnedTriggers.add(trigger);
    }

    if (supportsNativeInterest) continue;

    let closeTimer = null;
    const cancelClose = () => {
      if (closeTimer) {
        clearTimeout(closeTimer);
        closeTimer = null;
      }
    };
    const openTip = () => {
      cancelClose();
      const prevTip = tipActiveFallbackByContainer.get(container);
      if (prevTip && prevTip !== tip) {
        hideFallbackTip(prevTip);
      }
      if (supportsNativePopover) {
        try {
          if (!tip.matches(':popover-open')) tip.showPopover();
        } catch {}
      } else {
        tip.classList.add('is-open');
        trigger.setAttribute('aria-expanded', 'true');
      }
      tipActiveFallbackByContainer.set(container, tip);
      positionTooltipNearAnchor(trigger, tip);
    };
    const scheduleClose = () => {
      cancelClose();
      closeTimer = setTimeout(() => hideFallbackTip(tip, trigger), 140);
    };

    trigger.addEventListener('pointerenter', openTip);
    trigger.addEventListener('pointerleave', scheduleClose);
    trigger.addEventListener('focusin', openTip);
    trigger.addEventListener('focusout', (e) => {
      if (!tip.contains(e.relatedTarget)) scheduleClose();
    });
    if (!supportsNativePopover) {
      trigger.addEventListener('click', () => {
        if (tip.classList.contains('is-open')) hideFallbackTip(tip, trigger);
        else openTip();
      });
    }
    tip.addEventListener('pointerenter', cancelClose);
    tip.addEventListener('pointerleave', scheduleClose);
  }

  if (!supportsNativePopover && !tipKeydownWiredContainers.has(container)) {
    tipKeydownWiredContainers.add(container);
    container.addEventListener('keydown', (e) => {
      const activeTip = tipActiveFallbackByContainer.get(container);
      if (e.key === 'Escape' && activeTip) hideFallbackTip(activeTip);
    });
  }
}
