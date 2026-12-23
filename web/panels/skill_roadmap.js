import { escapeHtml, formatSkillRole } from '../core.js';
import { renderGemIconHtml } from '../game_assets.js';
import { renderLiveSkillAddFormHtml, renderSkillMenuHtml } from './live_skills_controls.js';
import { renderSkillExtrasHtml } from './skill_roadmap_options.js';

const SUPPORT_ATTRIBUTE_COST = 5;

export function formatWeaponSetsLabel(sets) {
  const list = Array.isArray(sets) && sets.length ? sets : [1];
  const unique = Array.from(new Set(list.map(Number).filter(Number.isFinite))).sort((a, b) => a - b);
  return `WS ${(unique.length ? unique : [1]).join('+')}`;
}

function describeUnplannedSkill(gemId, planned, loadouts, at) {
  const runsIt = (loadout) => loadout.skills.some((s) => s.gem_id === gemId);
  const heir = planned.find((card) => card.replaces?.gem_id === gemId);
  const later = loadouts.slice(at + 1).find(runsIt);
  const reason = heir ? `Run it until you cut ${heir.name}.` : `Not in the ${loadouts[at].label} plan.`;
  if (!later) return reason;
  return `${reason} It ${loadouts.slice(0, at).some(runsIt) ? 'returns' : 'starts'} in ${later.label}.`;
}

export function buildSkillCards(roadmap, milestone) {
  const loadouts = roadmap?.loadouts || [];
  const at = loadouts.findIndex((l) => l.milestone === milestone);
  if (at < 0) return null;
  const loadout = loadouts[at];
  const liveGroups = roadmap.active_groups || [];
  const notes = new Map((roadmap.rank_order || []).map((r) => [r.gem_id, r.note]));
  const everyPlanned = loadouts.flatMap((l) => l.skills);
  const options = (roadmap.optional_acts || []).flatMap((act) => act.options);
  const used = new Set();

  const planned = loadout.skills.map((skill, i) => {
    const live = liveGroups.find((g) => g.active_id === skill.gem_id && !used.has(g.group_index)) || null;
    if (live) used.add(live.group_index);
    const claimed = new Set(skill.supports.flatMap((s) => [s.filled_by?.gem_id, s.replaces?.gem_id]));
    return {
      ...skill,
      rank: i + 1,
      note: notes.get(skill.gem_id) || '',
      live,
      extras: (live?.supports || []).filter((s) => !claimed.has(s.id)),
    };
  });
  const unplanned = liveGroups.filter((g) => !used.has(g.group_index)).map((live) => {
    const elsewhere = everyPlanned.find((s) => s.gem_id === live.active_id);
    const known = elsewhere || options.find((o) => o.gem_id === live.active_id);
    return {
      gem_id: live.active_id,
      name: live.active_name,
      attr: live.attr,
      is_spirit: Boolean(known?.is_spirit),
      spirit_cost: known?.spirit_cost || 0,
      sets: live.sets,
      supports: [],
      extras: live.supports || [],
      live,
      temporary: Boolean(elsewhere),
      detail: elsewhere ? describeUnplannedSkill(live.active_id, planned, loadouts, at) : known?.why || '',
    };
  });
  const liveIds = new Set(liveGroups.map((g) => g.active_id));
  const optional = ((roadmap.optional_acts || []).find((a) => a.milestone === milestone)?.options || [])
    .filter((o) => !liveIds.has(o.gem_id));
  return {
    loadout,
    planned,
    added: unplanned.filter((c) => !c.temporary),
    temporary: unplanned.filter((c) => c.temporary),
    optional,
  };
}

function listPriorityItems(planned) {
  return planned.flatMap((card) => {
    const level = card.live?.active_level;
    const title = card.levels_with_you ? card.name : card.live ? `${card.name} to level ${card.target_level}` : `Cut ${card.name}`;
    return [
      {
        card,
        id: card.gem_id,
        name: card.name,
        attr: card.attr,
        title,
        detail: card.live && !card.levels_with_you ? `Now level ${level}. ${card.note}` : card.note,
        done: card.live_done || card.levels_with_you,
      },
      ...card.supports.map((support) => ({
        card,
        support,
        id: support.gem_id,
        name: support.name,
        attr: support.attr,
        title: support.name,
        detail: support.replaces ? `Replaces ${support.replaces.name} on ${card.name}` : `On ${card.name}`,
        done: support.live_done,
      })),
    ];
  });
}

function renderTickHtml(card, support, { isOffline, busy }) {
  if (!support && card.levels_with_you) return '';
  const gem = support || card;
  const swappedOut = gem.live_done && (support ? support.filled_by?.gem_id !== support.gem_id : !card.live);
  const label = support
    ? `${support.name} socketed on ${card.name}`
    : `${card.name} at level ${card.target_level}`;
  const title = isOffline ? 'Disabled in Offline Snapshot mode' : swappedOut ? 'A later gem already took this place' : label;
  const focusKey = `tick:${card.gem_id}:${support?.gem_id || ''}`;
  return `<label class="skill-tick" title="${escapeHtml(title)}"><input type="checkbox" data-roadmap-check="${escapeHtml(gem.step_id)}" data-focus-key="${escapeHtml(focusKey)}" aria-label="${escapeHtml(label)}" ${gem.live_done ? 'checked' : ''} ${isOffline || busy || swappedOut ? 'disabled' : ''} /></label>`;
}

function renderRankedIconHtml(card, size) {
  const done = (card.live_done || card.levels_with_you) && card.supports.every((s) => s.live_done);
  const badge = card.rank ? `<span class="skill-rank mono${done ? ' is-done' : ''}">${card.rank}</span>` : '';
  return `<span class="skill-icon">${renderGemIconHtml({ id: card.gem_id, name: card.name }, { attr: card.attr, size })}${badge}</span>`;
}

function renderPriorityHtml({ planned }, roadmap, ctx) {
  const items = listPriorityItems(planned);
  if (!items.length) return '';
  const next = items.find((item) => !item.done);
  const iconOf = (item, size) =>
    item.support
      ? renderGemIconHtml({ id: item.id, name: item.name }, { isSupport: true, attr: item.attr, size })
      : renderRankedIconHtml(item.card, size);
  const icons = () => `
    <ol class="skill-pips">
      ${planned
        .map((card) => `<li>${items
          .filter((item) => item.card === card)
          .map((item) => {
            const text = `${item.title}. ${item.detail}${item.done && !card.levels_with_you ? '. Done' : ''}`;
            const state = item === next ? ' is-next' : item.done && (item.support || !card.levels_with_you) ? ' is-done' : '';
            return `<span class="skill-pip${state}" role="img" aria-label="${escapeHtml(text)}" title="${escapeHtml(text)}">${iconOf(item, 'md')}</span>`;
          })
          .join('')}</li>`)
        .join('')}
    </ol>`;
  const list = () => `
    <ol class="skill-order">
      ${items
        .map((item) => `
          <li class="${item.support ? 'is-support' : ''}${item.done ? ' is-done' : ''}">
            <span class="skill-order-rank mono">${item.support ? '' : item.card.rank}</span>
            ${renderGemIconHtml({ id: item.id, name: item.name }, { isSupport: Boolean(item.support), attr: item.attr, size: 'sm' })}
            <span class="skill-gem-text"><strong>${escapeHtml(item.title)}</strong><small>${escapeHtml(item.detail)}</small></span>
            ${renderTickHtml(item.card, item.support, ctx)}
          </li>`)
        .join('')}
    </ol>
    ${renderCurrencyOrderHtml(roadmap)}`;
  return `
    <section class="skill-strip" aria-label="Gem priority">
      <div class="skill-strip-head">
        <h3 class="skill-strip-title">Gem priority</h3>
        <span class="skill-strip-next">${next ? `Next: ${escapeHtml(next.title)}` : 'Every gem in this act is done'}</span>
        <button type="button" class="btn btn-xs" data-action="toggle-priority-list" data-focus-key="priority" aria-pressed="${ctx.priorityOpen}">List</button>
      </div>
      ${ctx.priorityOpen ? list() : icons()}
    </section>`;
}

function renderCurrencyOrderHtml(roadmap) {
  const rows = [
    ['Jeweller’s Orbs', roadmap.jeweller_order || []],
    ['Quality', roadmap.quality_order || []],
  ].filter(([, order]) => order.length);
  if (!rows.length) return '';
  return `<div class="skill-currency">${rows
    .map(([label, order]) => `<p><strong>${label}</strong> ${order.map(escapeHtml).join(' → ')}</p>`)
    .join('')}</div>`;
}

function renderHeaderHtml({ loadout, planned, added }, overview) {
  const need = { Str: 0, Dex: 0, Int: 0, Spirit: 0 };
  const attrKey = { str: 'Str', dex: 'Dex', int: 'Int' };
  for (const card of [...planned, ...added]) {
    need.Spirit += card.is_spirit ? card.spirit_cost : 0;
    for (const support of card.supports.length ? card.supports : card.extras) {
      if (attrKey[support.attr]) need[attrKey[support.attr]] += SUPPORT_ATTRIBUTE_COST;
    }
  }
  const have = overview?.eval?.raw_outputs || {};
  const short = (key) => need[key] > Number(have[key] || 0);
  const amount = (key, label = `${key} `) =>
    `<span class="${short(key) ? 'tone-bad' : ''}">${label}${need[key]}</span>`;
  const attrs = ['Str', 'Dex', 'Int'];
  const here = overview?.character?.current_milestone === loadout.milestone;
  return `
    <header class="skill-head">
      <div>
        <h2 class="skill-act">${escapeHtml(loadout.label)}${here ? ' <span class="badge badge-good">You are here</span>' : ''}</h2>
        <p>Level ${loadout.min_level}–${loadout.level} · gems to level ${loadout.max_gem_level} · ${loadout.max_support_gems} supports each</p>
      </div>
      <dl class="skill-budget">
        <div><dt>Supports need</dt><dd>${attrs.map((key) => amount(key)).join(' · ')} <small>${attrs.some(short) ? 'short' : 'met'}</small></dd></div>
        <div><dt>Spirit</dt><dd>${amount('Spirit', '')} <small>you have ${Number(have.Spirit || 0)}</small></dd></div>
      </dl>
    </header>`;
}

function renderSkillMetaHtml(card) {
  const level = card.live?.active_level;
  const parts = [];
  if (!card.is_spirit && card.role) parts.push(escapeHtml(formatSkillRole(card.role)));
  if (card.levels_with_you) parts.push('Levels with you');
  else if (level && card.target_level > level) parts.push(`Level ${level} → <strong>${card.target_level}</strong>`);
  else parts.push(`Level ${level || card.target_level}`);
  if (card.is_spirit && card.spirit_cost) parts.push(`Spirit ${card.spirit_cost}`);
  const sets = card.sets || [1];
  if (sets.length < 3 && sets.join() !== '1') parts.push(formatWeaponSetsLabel(sets));
  return parts.join(' · ');
}

function renderSupportRowHtml(card, support, ctx) {
  const note = support.replaces
    ? `replaces ${support.replaces.name}`
    : support.filled_by && support.filled_by.gem_id !== support.gem_id
      ? `now ${support.filled_by.name}`
      : '';
  return `
    <li>
      ${renderGemIconHtml({ id: support.gem_id, name: support.name }, { isSupport: true, attr: support.attr, size: 'md' })}
      <span class="skill-gem-text">${escapeHtml(support.name)}${note ? `<small>${escapeHtml(note)}</small>` : ''}</span>
      ${renderTickHtml(card, support, ctx)}
    </li>`;
}

function renderExtraSupportHtml(card, support, { isOffline, busy }) {
  const remove = isOffline
    ? ''
    : `<button type="button" class="btn-icon skill-remove" data-live-rm-sup="${card.live.group_index}:${support.gem_index}" aria-label="Remove ${escapeHtml(support.name)} from ${escapeHtml(card.name)}" ${busy ? 'disabled' : ''}>✕</button>`;
  return `
    <li>
      ${renderGemIconHtml({ id: support.id, name: support.name }, { isSupport: true, attr: support.attr, size: 'md' })}
      <span class="skill-gem-text">${escapeHtml(support.name)}${card.rank ? '<small>not in this plan</small>' : ''}</span>
      ${remove}
    </li>`;
}

function renderSkillCardHtml(card, ctx) {
  const next = card.next_change;
  const chip = card.temporary || next?.ends
    ? '<span class="badge badge-warn">Temporary</span>'
    : card.rank
      ? ''
      : '<span class="badge badge-violet">Optional</span>';
  const rows = [
    ...card.supports.map((support) => renderSupportRowHtml(card, support, ctx)),
    ...card.extras.map((support) => renderExtraSupportHtml(card, support, ctx)),
  ];
  const detail = card.detail || (card.replaces ? `Takes the place of ${card.replaces.name}.` : '');
  const empty = card.rank ? 'No supports planned.' : 'No supports socketed.';
  return `
    <article class="skill-card${card.temporary ? ' is-temporary' : ''}">
      <header class="skill-card-head">
        ${renderRankedIconHtml(card, 'xl')}
        <div class="skill-gem-text">
          <h3>${escapeHtml(card.name)} ${chip}</h3>
          <p>${renderSkillMetaHtml(card)}</p>
        </div>
        ${card.rank ? renderTickHtml(card, null, ctx) : ''}
        ${renderSkillMenuHtml(card, ctx)}
      </header>
      ${detail || !rows.length ? `<p class="skill-card-note">${escapeHtml([detail, rows.length || card.temporary ? '' : empty].filter(Boolean).join(' '))}</p>` : ''}
      ${rows.length ? `<ul class="skill-supports">${rows.join('')}</ul>` : ''}
      ${next ? `<p class="skill-next"><strong>${escapeHtml(next.label)}</strong> ${escapeHtml(next.text)}</p>` : ''}
    </article>
    ${ctx.reportFor(card)}`;
}

export function renderSkillRoadmapHtml(
  overview,
  { instanceId = 1, isOffline = false, loadingAction = null, priorityOpen = false, extrasOpen = true, reportFor = () => '' } = {}
) {
  const roadmap = overview?.skill_roadmap;
  const cards = buildSkillCards(roadmap, overview?.milestone);
  const ctx = { instanceId, isOffline, busy: Boolean(loadingAction), priorityOpen, reportFor };
  if (!cards) return '<div class="card panel-muted">No skill plan for this act.</div>';
  const mainCards = [...cards.planned, ...cards.added];
  return `
    <div class="skill-plan">
      ${renderHeaderHtml(cards, overview)}
      ${renderPriorityHtml(cards, roadmap, ctx)}
      ${mainCards.length
        ? `<div class="skill-grid">${mainCards.map((card) => renderSkillCardHtml(card, ctx)).join('')}</div>`
        : '<div class="panel-muted">No skills in this plan yet.</div>'}
      ${renderSkillExtrasHtml(cards, {
        ...ctx,
        extrasOpen,
        temporaryHtml: cards.temporary.map((card) => renderSkillCardHtml(card, ctx)).join(''),
      })}
      ${renderLiveSkillAddFormHtml(roadmap.active_groups || [], ctx)}
    </div>`;
}
