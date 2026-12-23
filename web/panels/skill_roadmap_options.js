import { escapeHtml } from '../core.js';
import { renderGemIconHtml } from '../game_assets.js';

function renderOptionalSkillHtml(option, loadout, { isOffline, busy, reportFor }) {
  const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : busy ? 'disabled' : '';
  const kind = option.is_spirit ? `Spirit ${option.spirit_cost}` : option.category;
  const limits = [
    String(option.req_label || '').includes('Off-stat') ? 'Off-stat' : '',
    option.unparsed_count ? `PoB can’t read ${option.unparsed_count} of its lines` : '',
  ].filter(Boolean);
  return `
    <article class="skill-option">
      ${renderGemIconHtml({ id: option.gem_id, name: option.name }, { attr: option.attr, size: 'lg' })}
      <div class="skill-gem-text">
        <h4>${escapeHtml(option.name)} <span class="badge badge-neutral">${escapeHtml(kind)}</span></h4>
        <p title="${escapeHtml(option.description || '')}">${escapeHtml(option.why)}</p>
        ${limits.length ? `<small>${escapeHtml(limits.join(' · '))}</small>` : ''}
      </div>
      <div class="skill-option-actions">
        <button type="button" class="btn btn-xs" data-live-add-skill="${escapeHtml(option.gem_id)}" data-level="${loadout.max_gem_level}" aria-label="Add ${escapeHtml(option.name)}" ${disabledAttr}>Add</button>
        <button type="button" class="btn btn-xs" data-action="rank-supports" data-gem-id="${escapeHtml(option.gem_id)}" data-gem-name="${escapeHtml(option.name)}" data-optional="1" data-unparsed="${Number(option.unparsed_count || 0)}" aria-label="Rank supports for ${escapeHtml(option.name)}" ${disabledAttr}>Rank supports</button>
      </div>
    </article>
    ${reportFor(option)}`;
}

export function renderSkillExtrasHtml({ loadout, temporary, optional }, ctx) {
  const total = temporary.length + optional.length;
  if (!total) return '';
  return `
    <details class="skill-extras" data-skill-extras${ctx.extrasOpen ? ' open' : ''}>
      <summary>Optional and temporary <span class="muted">${total}</span></summary>
      <div class="skill-extras-grid">
        ${ctx.temporaryHtml}
        ${optional.map((option) => renderOptionalSkillHtml(option, loadout, ctx)).join('')}
      </div>
    </details>`;
}

function supportRankRequest(target) {
  const req = { top: 15 };
  if (target.group_index) req.group_index = target.group_index;
  else req.gem_id = target.gem_id;
  if (target.replace_gem_index) req.replace_gem_index = target.replace_gem_index;
  if (target.stat_set) req.stat_set = target.stat_set;
  return req;
}

export function wireSupportRankControls(container, { getSupportTarget, runSupportRankRequest }) {
  const rank = (target) => runSupportRankRequest(supportRankRequest(target), target);

  container.querySelectorAll('[data-action="rank-supports"]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const d = btn.dataset;
      rank({
        gem_id: d.gemId,
        name: d.gemName,
        optional: Boolean(d.optional),
        unparsed_count: Number(d.unparsed || 0),
        group_index: Number(d.groupIndex || 0) || null,
        replace_gem_index: Number(d.replaceGemIndex || 0) || null,
        stat_set: null,
      });
    });
  });

  container.querySelectorAll('[data-report-stat-set]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = getSupportTarget();
      if (target) rank({ ...target, stat_set: Number(btn.dataset.reportStatSet) || null });
    });
  });

  const slotSelect = container.querySelector('[data-support-slot-select]');
  slotSelect?.addEventListener('change', () => {
    const target = getSupportTarget();
    if (target) rank({ ...target, replace_gem_index: Number(slotSelect.value) || null });
  });
}
