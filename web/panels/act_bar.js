/**
 * Global Act Split toolbar rendered in the workbench header.
 */

import { escapeHtml } from '../core.js';
import { bindRovingFocus, supportsFocusgroup } from '../live_state.js';
import {
  MILESTONES_ORDER,
  MILESTONE_LABELS,
  MILESTONE_META,
  normalizeMilestone,
  stepMilestone,
} from '../milestones.js';

const isAriaDisabled = (btn) => btn.getAttribute('aria-disabled') === 'true';

function setAriaDisabled(btn, disabled) {
  if (disabled) btn.setAttribute('aria-disabled', 'true');
  else btn.removeAttribute('aria-disabled');
}

export function mountActSplitBar(container, { mode = 'live', onSelectMilestone } = {}) {
  const isOffline = mode === 'offline';

  container.innerHTML = `
    <div class="act-split-bar milestone-bar" role="toolbar" focusgroup="toolbar wrap" aria-label="Act split filter" data-milestone-scrubber>
      <button type="button" class="act-step-btn" data-act-step="-1" aria-label="Previous Act Split" title="Previous Act Split">‹</button>
      <span class="act-split-prefix" aria-hidden="true">Act</span>
      <div class="act-split-group" role="group" aria-label="Act splits">
        ${MILESTONES_ORDER.map((m) => {
          const meta = MILESTONE_META[m];
          const label = MILESTONE_LABELS[m];
          return `<button type="button" class="act-split-btn" data-act-btn="${m}" aria-pressed="false" aria-label="${escapeHtml(label)}" title="${escapeHtml(label)} · Lv ${meta.level}">${escapeHtml(meta.shortBtn)}</button>`;
        }).join('')}
      </div>
      <button type="button" class="act-step-btn" data-act-step="1" aria-label="Next Act Split" title="Next Act Split">›</button>
    </div>
  `;

  const toolbar = container.querySelector('[data-milestone-scrubber]');
  const prevBtn = container.querySelector('[data-act-step="-1"]');
  const nextBtn = container.querySelector('[data-act-step="1"]');
  const splitBtns = Array.from(container.querySelectorAll('[data-act-btn]'));
  const focusableBtns = [prevBtn, ...splitBtns, nextBtn];

  let activeMilestone = 'endgame';
  let allowedList = MILESTONES_ORDER;

  function syncFallbackTabIndices(focusTarget = null) {
    if (supportsFocusgroup()) return;
    const preferred =
      focusTarget ||
      splitBtns.find((b) => b.dataset.actBtn === activeMilestone) ||
      splitBtns[0];
    for (const btn of focusableBtns) btn.tabIndex = btn === preferred ? 0 : -1;
  }

  bindRovingFocus(toolbar, () => focusableBtns, {
    onSelect: (target) => { syncFallbackTabIndices(target); target?.focus(); },
  });

  function bindSelect(btn, resolveMilestone) {
    btn.addEventListener('click', () => {
      if (isAriaDisabled(btn)) return;
      const ms = resolveMilestone();
      if (ms !== activeMilestone && allowedList.includes(ms)) onSelectMilestone?.(ms);
    });
  }
  for (const btn of splitBtns) bindSelect(btn, () => btn.dataset.actBtn);
  bindSelect(prevBtn, () => stepMilestone(activeMilestone, -1, allowedList));
  bindSelect(nextBtn, () => stepMilestone(activeMilestone, 1, allowedList));

  function update({
    milestone = activeMilestone,
    liveMilestone = null,
    stagedMilestones = [],
    availableMilestones = null,
    loading = false,
  } = {}) {
    activeMilestone = normalizeMilestone(milestone, activeMilestone);
    allowedList =
      isOffline && Array.isArray(availableMilestones) && availableMilestones.length > 0
        ? MILESTONES_ORDER.filter((m) => availableMilestones.includes(m))
        : MILESTONES_ORDER;

    const stagedByMs = new Map(
      (Array.isArray(stagedMilestones) ? stagedMilestones : []).map((s) => [s.milestone, s])
    );

    for (const btn of splitBtns) {
      const ms = btn.dataset.actBtn;
      const isActive = ms === activeMilestone;
      const isAvailable = allowedList.includes(ms);
      const stage = stagedByMs.get(ms);
      const meta = MILESTONE_META[ms];
      const label = MILESTONE_LABELS[ms];

      btn.setAttribute('aria-pressed', String(isActive));
      btn.toggleAttribute('focusgroupstart', isActive);
      setAriaDisabled(btn, !isAvailable);
      btn.dataset.hasOverride = stage?.has_override ? 'true' : 'false';
      btn.dataset.isLiveCurrent = liveMilestone === ms ? 'true' : 'false';

      const ptsPart = stage && Number.isFinite(stage.point_count) ? ` · ${stage.point_count} pts` : '';
      const srcPart = stage?.has_override ? ' · Custom Split' : '';
      const livePart = liveMilestone === ms ? ' · Current Character Act' : '';
      btn.title = isAvailable
        ? `${label} · Lv ${stage?.level || meta.level}${ptsPart}${srcPart}${livePart}`
        : `${label} not embedded in this offline snapshot`;
    }

    const activeIdx = allowedList.indexOf(activeMilestone);
    setAriaDisabled(prevBtn, activeIdx <= 0);
    setAriaDisabled(nextBtn, activeIdx < 0 || activeIdx >= allowedList.length - 1);
    toolbar.classList.toggle('is-loading', Boolean(loading));
    syncFallbackTabIndices();
  }

  update({ milestone: activeMilestone });
  return { update };
}
