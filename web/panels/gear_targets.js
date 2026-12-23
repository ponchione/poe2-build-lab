import { escapeHtml, parseRawItemHeader } from '../core.js';
import { MILESTONE_LABELS } from '../milestones.js';
import { renderGearPaperdollHtml } from './gear_paperdoll.js';
import { extractSlotRunesMap, renderPoeItemTooltipHtml } from './item_tooltip.js';
import { SLOT_LABELS, formatAffixGain } from './skills_gear_reports.js';

const MAX_PICKUP_NAMES = 5;

const DEFAULT_SLOTS = ['Weapon 1', 'Weapon 2', 'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Amulet', 'Ring 1', 'Ring 2', 'Belt'];

const FIX_LABELS = {
  resist: 'low resist',
  attributes: 'low attributes',
  spirit: 'low Spirit',
  sustain: 'low mana',
  max_hit: 'low max hit',
};

const formatRanges = (lines) =>
  (lines || []).map((l) => String(l).replace(/\(([\d.]+)-([\d.]+)\)/g, '$1–$2')).join(' / ');

const formatFixes = (fixes) => (fixes || []).map((f) => FIX_LABELS[f]).filter(Boolean).join(', ');

const slotLabel = (target) =>
  target.slot.startsWith('Weapon') ? target.item_type || SLOT_LABELS[target.slot] : target.slot;

function parseGoal(goal) {
  const lines = goal.raw.split(/\r?\n/).map((l) => l.trim());
  const at = lines.findIndex((l) => l.startsWith('Implicits:'));
  const implicits = at < 0 ? 0 : Number(lines[at].slice('Implicits:'.length)) || 0;
  const mods = lines.slice(at + 1).filter(Boolean).map((l) => l.replace(/\{[^}]+\}\s*/g, ''));
  return { ...parseRawItemHeader(goal.raw), implicits: mods.slice(0, implicits), affixes: at < 0 ? [] : mods.slice(implicits) };
}

function dollItem(target, stage) {
  if (stage === 'plan') {
    if (!target.goal) return null;
    const { title, baseName, rarity } = parseGoal(target.goal);
    return rarity === 'UNIQUE' ? { title, baseName, rarity } : { title: '', baseName: baseName || title, rarity };
  }
  const caption = target.any_base ? `Any ${target.item_type.toLowerCase()}` : target.base.name;
  return { title: '', baseName: target.base.name, rarity: target.upgrade ? 'Rare' : 'Normal', caption };
}

function rankOf(target, targets) {
  return target.upgrade ? targets.filter((t) => t.upgrade).indexOf(target) + 1 : 0;
}

function renderGainHtml(target, rank) {
  const gains = [['DPS', target.drop.dps_gain_pct], ['EHP', target.drop.ehp_gain_pct]]
    .filter(([, pct]) => Math.abs(pct || 0) >= 0.05)
    .map(([label, pct]) => `<span class="mono ${pct > 0 ? 'tone-good' : 'tone-warn'}">${label} ${pct > 0 ? '+' : '−'}${Math.abs(pct).toFixed(1)}%</span>`)
    .join(' ');
  if (!target.upgrade) {
    return `<p><strong class="tone-good">Yours is better</strong>${target.pickups.length ? ' once the numbered upgrades are on. Until then a good drop here still helps.' : ' than anything that drops yet.'}</p>`;
  }
  if (target.drop.score <= 0) {
    return `<p>Your plan needs a ${escapeHtml(target.item_type)} here, even while it measures lower. ${gains}</p>`;
  }
  const earlier = rank > 2 ? ` with upgrades 1–${rank - 1} on` : rank === 2 ? ' with upgrade 1 on' : '';
  const fixes = formatFixes(target.drop.fixes);
  return `<p>${gains} over yours${earlier}${fixes ? `. Helps ${escapeHtml(fixes)}` : ''}</p>`;
}

function renderAffixListHtml(target, isPrefix) {
  const rows = target.affixes
    .map((affix, index) => ({ affix, wanted: index < target.drop_affix_count }))
    .filter(({ affix }) => affix.is_prefix === isPrefix)
    .map(({ affix, wanted }) => {
      const gain = affix.group === 'MovementVelocity' ? 'always worth it' : formatAffixGain(affix);
      const fixes = formatFixes(affix.fixes?.filter((f) => f !== 'max_hit'));
      return `<li${wanted ? ' class="is-wanted"' : ''}>${wanted ? '<span class="visually-hidden">Get first: </span>' : ''}<span>${escapeHtml(formatRanges(affix.lines))}</span><span class="mono muted">${escapeHtml([gain, fixes].filter(Boolean).join(' · '))}</span></li>`;
    });
  return rows.length ? `<div><h4>${isPrefix ? 'Prefixes' : 'Suffixes'}</h4><ul class="gear-affixes">${rows.join('')}</ul></div>` : '';
}

function renderPickupsHtml(pickups) {
  const names = (list) => {
    const more = list.length - MAX_PICKUP_NAMES;
    return `${list.slice(0, MAX_PICKUP_NAMES).map((p) => p.name).join(', ')}${more > 0 ? ` and ${more} more` : ''}`;
  };
  const rows = [
    ['Pick up rare or blue', pickups.filter((p) => p.magic)],
    ['Pick up rare', pickups.filter((p) => !p.magic)],
  ].filter(([, list]) => list.length);
  return rows.map(([label, list]) => `<p><strong>${label}:</strong> ${escapeHtml(names(list))}</p>`).join('');
}

function renderWornHtml(slot, { items, runes, isLiveEditable }) {
  const item = items.find((it) => it.slot === slot);
  const { title, baseName } = parseRawItemHeader(item?.raw);
  const name = item ? (title && baseName ? `${title} (${baseName})` : title || baseName) : 'nothing';
  const slotRunes = extractSlotRunesMap(runes).get(slot.toLowerCase()) || [];
  return `<div class="gear-detail-worn">
    ${item ? `<button type="button" class="gear-worn-name" interestfor="gear-worn-tip" popovertarget="gear-worn-tip" popovertargetaction="show">You wear ${escapeHtml(name)}</button>
    <div id="gear-worn-tip" popover="hint" class="gear-tip-popover">${renderPoeItemTooltipHtml(item, { slotLabel: slot, slotRunes })}</div>` : '<span>You wear nothing here</span>'}
    ${isLiveEditable ? `<button type="button" class="btn btn-xs" data-live-slot="${escapeHtml(slot)}">Update</button>` : ''}
  </div>`;
}

function renderNowDetailHtml(target, targets) {
  const { base } = target;
  const rank = rankOf(target, targets);
  const about = [
    target.slot.startsWith('Weapon') ? '' : base.sub_type,
    base.req_level > 1 ? `Lv ${base.req_level}` : '',
    formatRanges(base.implicits),
  ].filter(Boolean).join(' · ');
  return `
    <p class="gear-detail-slot">${escapeHtml(slotLabel(target))}${rank ? ` · upgrade ${rank}` : ''}</p>
    <h3 class="gear-target-base">${escapeHtml(target.any_base ? `Any ${target.item_type.toLowerCase()}` : base.name)}</h3>
    ${target.any_base ? '<p class="muted">No base measures better than another</p>' : about ? `<p class="muted">${escapeHtml(about)}</p>` : ''}
    ${target.affixes.length ? renderGainHtml(target, rank) : '<p class="muted">No affix moves DPS or EHP here. Add your main skill to the live sheet to rank damage.</p>'}
    ${renderAffixListHtml(target, true)}
    ${renderAffixListHtml(target, false)}
    ${renderPickupsHtml(target.pickups)}`;
}

function renderPlanDetailHtml(target) {
  if (!target.goal) return `<p class="gear-detail-slot">${escapeHtml(slotLabel(target))}</p><p class="muted">The plan has no item here.</p>`;
  const { title, baseName, rarity, implicits, affixes } = parseGoal(target.goal);
  return `
    <p class="gear-detail-slot">${escapeHtml(slotLabel(target))} · Lv ${escapeHtml(target.goal.level)}</p>
    <h3 class="gear-target-base">${escapeHtml(rarity === 'UNIQUE' ? title : baseName || title)}</h3>
    ${implicits.length ? `<p class="muted">${implicits.map(escapeHtml).join('<br>')}</p>` : ''}
    ${affixes.length ? `<div><h4>Affixes</h4><ul class="gear-affixes">${affixes.map((l) => `<li class="is-wanted"><span>${escapeHtml(l)}</span></li>`).join('')}</ul></div>` : ''}`;
}

export function resolveSelectedSlot(report, selectedSlot) {
  const targets = report?.gear_targets || [];
  return targets.some((t) => t.slot === selectedSlot) || !targets.length ? selectedSlot || DEFAULT_SLOTS[0] : targets[0].slot;
}

export function renderGearDetailHtml(report, { selectedSlot, stage, loading, ...worn }) {
  const targets = report?.gear_targets || [];
  const slot = resolveSelectedSlot(report, selectedSlot);
  const target = targets.find((t) => t.slot === slot);
  const body = target
    ? stage === 'plan' ? renderPlanDetailHtml(target) : renderNowDetailHtml(target, targets)
    : `<p class="gear-detail-slot">${escapeHtml(SLOT_LABELS[slot] || slot)}</p><p class="muted">${loading ? 'Finding the best base and affixes with PoB2...' : 'No target yet. Press Refresh to measure your gear.'}</p>`;
  return `${body}${renderWornHtml(slot, worn)}`;
}

export function renderGearTargetsHtml(report, options) {
  const targets = report?.gear_targets || [];
  const { stage } = options;
  const slots = targets.length
    ? targets.map((t) => {
        const rank = stage === 'plan' ? 0 : rankOf(t, targets);
        return { slot: t.slot, label: slotLabel(t), item: dollItem(t, stage), rank, keep: stage !== 'plan' && !t.upgrade && t.affixes.length > 0 };
      })
    : DEFAULT_SLOTS.map((slot) => ({ slot, label: SLOT_LABELS[slot] || slot, item: null, rank: 0, keep: false }));
  return `<div class="gear-doll-layout">
    ${renderGearPaperdollHtml(slots, { selectedSlot: resolveSelectedSlot(report, options.selectedSlot) })}
    <section class="gear-detail" data-gear-detail aria-live="polite" aria-label="Selected slot">${renderGearDetailHtml(report, options)}</section>
  </div>`;
}

export function renderStageToggleHtml(report, stage) {
  const goal = (report?.gear_targets || []).find((t) => t.goal)?.goal;
  if (!goal) return '';
  const label = (ms) => MILESTONE_LABELS[ms] || ms;
  return `<div class="segmented" role="group" aria-label="Gear stage">
    ${[['now', `${label(report.milestone)} (now)`], ['plan', `${label(goal.milestone)} (plan)`]]
      .map(([key, text]) => `<button type="button" class="seg-btn ${stage === key ? 'active' : ''}" data-gear-stage="${key}" aria-pressed="${stage === key}">${escapeHtml(text)}</button>`)
      .join('')}
  </div>`;
}
