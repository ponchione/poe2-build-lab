import { escapeHtml, parseRawItemHeader } from '../core.js';
import { MILESTONE_LABELS } from '../milestones.js';
import { SLOT_LABELS, formatAffixGain } from './skills_gear_reports.js';

const MIN_UPGRADE_SCORE = 0.05;

const FIX_LABELS = {
  resist: 'low resist',
  attributes: 'low attributes',
  spirit: 'low Spirit',
  sustain: 'low mana',
};

const formatRanges = (lines) =>
  (lines || []).map((l) => String(l).replace(/\(([\d.]+)-([\d.]+)\)/g, '$1–$2')).join(' / ');

const describeBase = (base) => (base.sub_type ? `${base.name} (${base.sub_type})` : base.name);

function renderDropGainHtml(drop) {
  return [['DPS', drop.dps_gain_pct], ['EHP', drop.ehp_gain_pct]]
    .filter(([, pct]) => Math.abs(pct || 0) >= 0.05)
    .map(([label, pct]) => `<span class="mono ${pct > 0 ? 'tone-good' : 'tone-warn'}">${label} ${pct > 0 ? '+' : '−'}${Math.abs(pct).toFixed(1)}%</span>`)
    .join(' ');
}

function describeWorn(target, items) {
  if (!target.worn) return 'Empty slot';
  const { rarity, title } = parseRawItemHeader(items.find((it) => it.slot === target.slot)?.raw);
  return `You wear: ${rarity === 'UNIQUE' && title ? title : describeBase(target.worn)}`;
}

function renderBaseHtml(target) {
  const { base } = target;
  if (target.any_base) {
    return `<p><strong class="gear-target-base">Any ${escapeHtml(target.item_type.toLowerCase())}</strong> <span class="muted">No base measures better than another</span></p>`;
  }
  const detail = [
    base.sub_type || (target.slot.startsWith('Weapon') ? target.item_type : ''),
    formatRanges(base.implicits),
    base.req_level > 1 ? `Lv ${base.req_level}` : '',
  ].filter(Boolean).join(' · ');
  const others = (target.other_bases || [])
    .map((b) => (b.sub_type || !b.implicits?.length ? describeBase(b) : `${b.name} (${formatRanges(b.implicits)})`))
    .join(', ');
  return `<p><strong class="gear-target-base">${escapeHtml(base.name)}</strong> <span class="muted">${escapeHtml(detail)}</span></p>
    ${others ? `<p class="muted">Next best: ${escapeHtml(others)}</p>` : ''}`;
}

function renderAffixHtml(affix) {
  const fixes = (affix.fixes || []).map((f) => FIX_LABELS[f]).filter(Boolean);
  const gain = affix.group === 'MovementVelocity' ? 'always worth it' : formatAffixGain(affix);
  return `<li><div class="gear-target-affix"><span>${escapeHtml(formatRanges(affix.lines))}</span><span class="mono tone-good">${escapeHtml(gain)}${fixes.length ? ` <span class="tone-warn">${escapeHtml(fixes.join(', '))}</span>` : ''}</span></div></li>`;
}

function renderGoalHtml({ slot, goal }, extractLines) {
  if (!goal) return '';
  const parsed = parseRawItemHeader(goal.raw);
  const name = parsed.rarity === 'UNIQUE' ? parsed.title : parsed.baseName || parsed.title;
  return `<details class="gear-target-goal" data-keep-open="goal-${escapeHtml(slot)}">
    <summary>Plan for ${escapeHtml(MILESTONE_LABELS[goal.milestone] || goal.milestone)} (Lv ${escapeHtml(goal.level)}): ${escapeHtml(name)}</summary>
    <ul class="stat-priority-list">${extractLines(goal.raw, parsed, 8).map((l) => `<li>${escapeHtml(l)}</li>`).join('')}</ul>
  </details>`;
}

function renderTargetHtml(target, items, extractLines) {
  const upgrade = target.drop.score >= MIN_UPGRADE_SCORE;
  const wanted = target.affixes.slice(0, target.drop_affix_count);
  const extras = target.affixes.slice(target.drop_affix_count);
  const gain = upgrade ? renderDropGainHtml(target.drop) : wanted.length ? '<span class="muted">Yours is better</span>' : '';
  return `<article class="gear-target">
    <header class="stat-priority-head"><h4>${escapeHtml(SLOT_LABELS[target.slot] || target.slot)}</h4><div>${gain}</div></header>
    <div>
      ${renderBaseHtml(target)}
      ${wanted.length ? `<ol class="stat-priority-list">${wanted.map(renderAffixHtml).join('')}</ol>` : '<p class="muted">No affix moves DPS or EHP here. Add your main skill to the live sheet to rank damage.</p>'}
      ${extras.length ? `<p class="muted">Also good: ${escapeHtml(extras.map((a) => formatRanges(a.lines)).join(', '))}</p>` : ''}
      <p class="muted">${escapeHtml(describeWorn(target, items))}</p>
    </div>
    ${renderGoalHtml(target, extractLines)}
  </article>`;
}

export function renderGearTargetsHtml(report, currentOverview, { loading = false, extractLines }) {
  const targets = [...(report?.gear_targets || [])].sort((a, b) => b.drop.score - a.drop.score);
  if (!targets.length) {
    return loading ? '<div class="card muted" role="status">Finding the best base and affixes for each slot with PoB2...</div>' : '';
  }
  const act = MILESTONE_LABELS[report.milestone] || report.milestone;
  const level = currentOverview?.spec?.character?.level;
  const lowMaxHit = targets.some((t) => t.affixes.some((a) => a.fixes?.includes('max_hit')));
  return `
    <section class="card" aria-labelledby="gear-targets-title">
      <div class="card-header-row">
        <h2 class="card-title" id="gear-targets-title">Gear to Look For</h2>
        <span class="muted">${escapeHtml(act)}${level ? ` · Lv ${escapeHtml(level)}` : ''} · most urgent first${loading ? ' <span class="badge badge-neutral" role="status">Updating</span>' : ''}</span>
      </div>
      <p class="muted">The base and affixes to want from drops at your level, measured by PoB2 for your build whatever you wear now. Each slot's gain is for a drop with its numbered affixes at average rolls. Slots are measured one at a time and re-rank when you equip something.${lowMaxHit ? ` Your max hit is below the ${escapeHtml(act)} floor, so life and defences rank above damage.` : ''} Bases PoB2 can't fully measure are left out.</p>
      <div class="stat-priority-grid">${targets.map((t) => renderTargetHtml(t, currentOverview?.spec?.items || [], extractLines)).join('')}</div>
    </section>
  `;
}
