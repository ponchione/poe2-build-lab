import { escapeHtml } from '../core.js';
import { renderGemIconHtml } from '../game_assets.js';

export function renderActiveActSkillsHtml(groups, msLabel, { isLiveEditable = false, loadingAction = null } = {}) {
  const busy = loadingAction === 'live_skills';
  const cards = (groups || [])
    .map((grp) => {
      const sets = Array.isArray(grp.sets) && grp.sets.length ? grp.sets : [1];
      const wsTag = sets.length < 3 ? `WS ${sets.join('+')}` : '';
      const activeIconHtml = renderGemIconHtml(
        { id: grp.active_id, name: grp.active_name },
        { isSupport: false, attr: grp.attr, size: 'lg' }
      );
      const supports = Array.isArray(grp.supports) ? grp.supports : [];
      const supChainHtml = supports.length
        ? `<div class="active-skill-chain">${supports
            .map(
              (s) => `
          <span class="active-sup-chip" title="${escapeHtml(`${s.name}${s.level ? ` L${s.level}` : ''}`)}">
            ${renderGemIconHtml({ id: s.id, name: s.name }, { isSupport: true, attr: s.attr, size: 'xs' })}
            <span class="active-sup-name">${escapeHtml(s.name)}${s.level ? ` <span class="muted mono">L${s.level}</span>` : ''}</span>
            ${
              isLiveEditable
                ? `<button type="button" class="live-chip-x" data-live-rm-sup="${grp.group_index}:${s.gem_index}" aria-label="Remove ${escapeHtml(s.name)}" ${busy ? 'disabled' : ''}>✕</button>`
                : ''
            }
          </span>
        `
            )
            .join('')}</div>`
        : `<div class="active-skill-links muted small-code">Unlinked</div>`;

      const liveControls = isLiveEditable
        ? `
          <div class="live-skill-controls">
            <button type="button" class="btn btn-xs" data-live-gem-lvl="${grp.group_index}:1:${Math.max(1, (grp.active_level || 1) - 1)}" aria-label="Decrease ${escapeHtml(grp.active_name)} level" ${busy || (grp.active_level || 1) <= 1 ? 'disabled' : ''}>−</button>
            <button type="button" class="btn btn-xs" data-live-gem-lvl="${grp.group_index}:1:${Math.min(40, (grp.active_level || 1) + 1)}" aria-label="Increase ${escapeHtml(grp.active_name)} level" ${busy || (grp.active_level || 1) >= 40 ? 'disabled' : ''}>+</button>
            <button type="button" class="btn btn-xs btn-danger" data-live-rm-group="${grp.group_index}" aria-label="Remove ${escapeHtml(grp.active_name)} group" ${busy ? 'disabled' : ''}>Remove</button>
          </div>
        `
        : '';

      return `
      <div class="active-skill-row">
        <div class="active-skill-main">
          <div class="active-skill-icon-wrap">
            ${activeIconHtml}
            ${grp.active_level ? `<span class="gem-lv-pill mono">L${grp.active_level}</span>` : ''}
          </div>
          <div class="active-skill-body">
            <div class="active-skill-head">
              <strong>${escapeHtml(grp.active_name)}</strong>
              <span class="inline-join">
                ${wsTag ? `<span class="muted small-code mono">${escapeHtml(wsTag)}</span>` : ''}
                ${grp.full_dps ? `<span class="badge badge-gold">Main</span>` : ''}
                ${liveControls}
              </span>
            </div>
            ${supChainHtml}
          </div>
        </div>
      </div>
    `;
    })
    .join('');

  if (!groups.length && !isLiveEditable) return '';

  const addSkillFormHtml = isLiveEditable
    ? `
      <form class="live-skill-add-form" data-live-skill-add-form>
        <input type="text" name="gem_id" class="input input-sm" placeholder="Add active or support gem name (e.g. Lightning Arrow)" aria-label="Gem name or ID" ${busy ? 'disabled' : ''} />
        ${
          groups.length
            ? `<select name="target_group" class="select select-sm" aria-label="Add as new group or support" ${busy ? 'disabled' : ''}>
                <option value="">+ New Skill Group</option>
                ${groups.map((g) => `<option value="${g.group_index}">+ Support on #${g.group_index} ${escapeHtml(g.active_name)}</option>`).join('')}
              </select>`
            : ''
        }
        <button type="submit" class="btn btn-sm btn-primary" ${busy ? 'disabled' : ''}>${busy ? 'Saving...' : 'Add Gem'}</button>
      </form>
    `
    : '';

  const titleText = isLiveEditable
    ? `Live Active Gems (${groups.length} ${groups.length === 1 ? 'group' : 'groups'})`
    : `Active Setup in ${msLabel} (${groups.length} ${groups.length === 1 ? 'group' : 'groups'})`;

  return `
    <div class="active-skills-section" data-active-act-skills>
      <div class="active-skills-title">${escapeHtml(titleText)}</div>
      ${cards ? `<div class="active-skills-grid">${cards}</div>` : `<div class="panel-muted">No live skill gems yet — check off Skill Roadmap steps below or add a gem.</div>`}
      ${addSkillFormHtml}
    </div>
  `;
}

export function bindLiveSkillsAndGearControls(
  container,
  {
    isOffline,
    isLiveEditable,
    items,
    jewelsByKey,
    onUpdateLiveSkills,
    onStartLiveClick,
    onStartScanGear,
    onEquipLive,
    onOpenSlotDialog,
    getEvalEquipPayload,
    setBusyAction,
    setError,
    rerender,
  }
) {
  const runLiveSkillAction = async (action) => {
    if (isOffline || !onUpdateLiveSkills) return;
    setBusyAction('live_skills');
    setError(null);
    rerender();
    try {
      await onUpdateLiveSkills(action);
    } catch (err) {
      setError(err?.message || 'Live skill update failed');
    } finally {
      setBusyAction(null);
      rerender();
    }
  };

  container.querySelectorAll('[data-live-gem-lvl]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const [g, gi, lv] = String(btn.dataset.liveGemLvl || '').split(':').map(Number);
      if (g > 0 && gi > 0 && lv > 0) {
        runLiveSkillAction({ action: 'set_gem_level', group_index: g, gem_index: gi, level: lv });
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

  container.querySelector('[data-live-skill-add-form]')?.addEventListener('submit', (e) => {
    e.preventDefault();
    const fd = new FormData(e.currentTarget);
    const gemId = String(fd.get('gem_id') || '').trim();
    const targetGroup = Number(fd.get('target_group') || 0);
    if (!gemId) return;
    if (targetGroup > 0) runLiveSkillAction({ action: 'add_support', group_index: targetGroup, gem_id: gemId });
    else runLiveSkillAction({ action: 'add_group', gem_id: gemId });
  });

  container.querySelector('[data-action="start-live"]')?.addEventListener('click', () => onStartLiveClick?.());
  container.querySelector('[data-action="scan-gear"]')?.addEventListener('click', () => onStartScanGear?.());

  container.querySelector('[data-action="equip-eval-item"]')?.addEventListener('click', async () => {
    const payload = getEvalEquipPayload?.();
    if (isOffline || !onEquipLive || !payload?.raw_text) return;
    setBusyAction('equip');
    setError(null);
    rerender();
    try {
      await onEquipLive(payload);
    } catch (err) {
      setError(err?.message || 'Failed to equip item to Live');
    } finally {
      setBusyAction(null);
      rerender();
    }
  });

  const findItemForSlot = (slotName) => {
    const target = String(slotName || '').trim().toLowerCase();
    return (
      items.find((it) => {
        if (it.slot && String(it.slot).trim().toLowerCase() === target) return true;
        const nid = !it.slot ? jewelsByKey.get(String(it.key || '')) : null;
        return nid != null && `jewel ${nid}` === target;
      }) || null
    );
  };

  container.querySelectorAll('[data-live-slot]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      if (!isLiveEditable || !onOpenSlotDialog) return;
      e.preventDefault();
      const slotName = btn.dataset.liveSlot;
      onOpenSlotDialog({ slot: slotName, item: findItemForSlot(slotName) });
    });
  });

  container.querySelectorAll('[data-live-unequip]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      if (!isLiveEditable || !onEquipLive) return;
      const slotName = btn.dataset.liveUnequip;
      if (!slotName) return;
      setError(null);
      try {
        await onEquipLive({ slot: slotName, unequip: true });
      } catch (err) {
        setError(err?.message || 'Failed to unequip slot');
        rerender();
      }
    });
  });
}
