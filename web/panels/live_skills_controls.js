import { escapeHtml } from '../core.js';

const MAX_GEM_LEVEL = 40;

export function renderSkillMenuHtml(card, { instanceId, isOffline, busy }) {
  if (isOffline) return '';
  const name = escapeHtml(card.name);
  const group = card.live?.group_index;
  const level = card.live?.active_level || 1;
  const menuId = `skill-menu-${instanceId}-${card.rank ? `plan-${card.rank}` : `live-${group}`}`;
  const planned = card.supports.find((s) => s.replaces)?.replaces.gem_id;
  const replace = card.live?.supports?.find((s) => s.id === planned)?.gem_index;
  const levelButton = (label, next) =>
    `<button type="button" data-live-gem-lvl="${group}:1:${next}" data-focus-key="${label}:${escapeHtml(card.gem_id)}" ${busy || !group || card.levels_with_you || next < 1 || next > MAX_GEM_LEVEL ? 'disabled' : ''}>${label}</button>`;
  return `
    <button type="button" class="btn-icon skill-menu-trigger" popovertarget="${menuId}" data-focus-key="menu:${escapeHtml(card.gem_id)}" aria-label="Actions for ${name}">⋯</button>
    <div id="${menuId}" popover="auto" class="skill-menu" data-skill-menu role="group" aria-label="Actions for ${name}">
      <button type="button" data-action="rank-supports" data-gem-id="${escapeHtml(card.gem_id)}" data-gem-name="${name}" ${group ? `data-group-index="${group}"` : ''} ${replace ? `data-replace-gem-index="${replace}"` : ''} ${busy ? 'disabled' : ''}>Rank supports</button>
      ${levelButton('Level up', level + 1)}
      ${levelButton('Level down', level - 1)}
      <button type="button" data-live-rm-group="${group || ''}" ${busy || !group ? 'disabled' : ''}>Remove from live</button>
    </div>`;
}

export function renderLiveSkillAddFormHtml(groups, { isOffline, busy }) {
  if (isOffline) return '';
  const disabledAttr = busy ? 'disabled' : '';
  return `
    <form class="skill-add-form" data-live-skill-add-form>
      <input type="text" name="gem_id" class="input input-sm" placeholder="Add any gem by name, such as Lightning Arrow" aria-label="Gem name or ID" ${disabledAttr} />
      <select name="target_group" class="select select-sm" aria-label="Add as a new skill or as a support" ${disabledAttr}>
        <option value="">As a new skill</option>
        ${groups.map((g) => `<option value="${g.group_index}">Support on ${escapeHtml(g.active_name)}</option>`).join('')}
      </select>
      <button type="submit" class="btn btn-sm" ${disabledAttr}>Add gem</button>
    </form>`;
}

export function bindLiveSkillControls(container, { runLiveSkillAction }) {
  container.querySelectorAll('[data-live-gem-lvl]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const [g, gi, lv] = String(btn.dataset.liveGemLvl || '').split(':').map(Number);
      if (g > 0 && gi > 0 && lv > 0) {
        runLiveSkillAction({ action: 'set_gem_level', group_index: g, gem_index: gi, level: lv }, { keepMenuOpen: true });
      }
    });
  });

  container.querySelectorAll('[data-live-rm-sup]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const [g, gi] = String(btn.dataset.liveRmSup || '').split(':').map(Number);
      if (g > 0 && gi > 0) {
        runLiveSkillAction({ action: 'remove_support', group_index: g, gem_index: gi });
      }
    });
  });

  container.querySelectorAll('[data-live-rm-group]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const g = Number(btn.dataset.liveRmGroup || 0);
      if (g > 0) runLiveSkillAction({ action: 'remove_group', group_index: g });
    });
  });

  container.querySelectorAll('[data-live-add-skill]').forEach((btn) => {
    btn.addEventListener('click', () => {
      runLiveSkillAction({ action: 'add_group', gem_id: btn.dataset.liveAddSkill, level: Number(btn.dataset.level) });
    });
  });

  container.querySelector('[data-live-skill-add-form]')?.addEventListener('submit', (e) => {
    e.preventDefault();
    const fd = new FormData(e.currentTarget);
    const gemId = String(fd.get('gem_id') || '').trim();
    const targetGroup = Number(fd.get('target_group') || 0);
    if (!gemId) return;
    if (targetGroup > 0) runLiveSkillAction({ action: 'add_support', group_index: targetGroup, gem_id: gemId });
    else runLiveSkillAction({ action: 'add_group', gem_id: gemId });
  });
}
