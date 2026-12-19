/**
 * Global Act Split toolbar rendered in the workbench header.
 */

import { escapeHtml, resolveRovingIndex } from '../core.js';
import {
  MILESTONES_ORDER,
  MILESTONE_LABELS,
  MILESTONE_META,
  normalizeMilestone,
  stepMilestone,
} from '../milestones.js';

export function mountActSplitBar(container, { mode = 'live', onSelectMilestone } = {}) {
  if (!container) return null;
  const isOffline = mode === 'offline';

  container.innerHTML = `
    <div class="act-split-bar milestone-bar" role="toolbar" focusgroup="toolbar wrap" aria-label="Act split filter" data-milestone-scrubber>
      <button type="button" class="act-step-btn" data-act-step="-1" aria-label="Previous Act Split" title="Previous Act Split">‹</button>
      <span class="act-split-prefix" aria-hidden="true">Act</span>
      <div class="act-split-group" role="group" aria-label="Act splits">
        ${MILESTONES_ORDER.map((m) => {
          const meta = MILESTONE_META[m];
          const label = MILESTONE_LABELS[m] || m;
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
  const focusableBtns = [prevBtn, ...splitBtns, nextBtn].filter(Boolean);

  let activeMilestone = 'endgame';
  let availableSet = new Set(MILESTONES_ORDER);
  let isSyncing = false;

  const hasNativeFocusgroup =
    typeof HTMLElement !== 'undefined' && 'focusGroup' in HTMLElement.prototype;

  function syncFallbackTabIndices(focusTarget = null) {
    if (hasNativeFocusgroup) return;
    const preferred =
      focusTarget ||
      splitBtns.find((b) => b.dataset.actBtn === activeMilestone) ||
      splitBtns[0];
    for (const btn of focusableBtns) {
      btn.tabIndex = btn === preferred ? 0 : -1;
    }
  }

  if (!hasNativeFocusgroup && toolbar) {
    toolbar.addEventListener('keydown', (e) => {
      const idx = focusableBtns.indexOf(document.activeElement);
      if (idx < 0) return;
      const rtl = typeof getComputedStyle === 'function' && getComputedStyle(toolbar).direction === 'rtl';
      const nextIdx = resolveRovingIndex(idx, focusableBtns.length, e.key, { rtl, wrap: true });
      if (nextIdx < 0) return;
      e.preventDefault();
      const target = focusableBtns[nextIdx];
      syncFallbackTabIndices(target);
      target?.focus();
    });
  }

  function triggerSelect(ms) {
    if (isSyncing || !ms || ms === activeMilestone) return;
    if (!availableSet.has(ms)) return;
    onSelectMilestone?.(ms);
  }

  for (const btn of splitBtns) {
    btn.addEventListener('click', () => {
      if (btn.getAttribute('aria-disabled') === 'true') return;
      triggerSelect(btn.dataset.actBtn);
    });
  }

  prevBtn?.addEventListener('click', () => {
    if (prevBtn.getAttribute('aria-disabled') === 'true') return;
    triggerSelect(stepMilestone(activeMilestone, -1, Array.from(availableSet)));
  });

  nextBtn?.addEventListener('click', () => {
    if (nextBtn.getAttribute('aria-disabled') === 'true') return;
    triggerSelect(stepMilestone(activeMilestone, 1, Array.from(availableSet)));
  });

  function update({
    milestone = activeMilestone,
    liveMilestone = null,
    stagedMilestones = [],
    availableMilestones = null,
    loading = false,
  } = {}) {
    isSyncing = true;
    try {
      activeMilestone = normalizeMilestone(milestone, activeMilestone);
      const allowedList =
        isOffline && Array.isArray(availableMilestones) && availableMilestones.length > 0
          ? MILESTONES_ORDER.filter((m) => availableMilestones.includes(m))
          : MILESTONES_ORDER;
      availableSet = new Set(allowedList);

      const stagedByMs = new Map(
        (Array.isArray(stagedMilestones) ? stagedMilestones : []).map((s) => [s.milestone, s])
      );

      for (const btn of splitBtns) {
        const ms = btn.dataset.actBtn;
        const isActive = ms === activeMilestone;
        const isAvailable = availableSet.has(ms);
        const stage = stagedByMs.get(ms);
        const meta = MILESTONE_META[ms];
        const label = MILESTONE_LABELS[ms] || ms;

        btn.setAttribute('aria-pressed', String(isActive));
        btn.toggleAttribute('focusgroupstart', isActive);
        if (!isAvailable) {
          btn.setAttribute('aria-disabled', 'true');
        } else {
          btn.removeAttribute('aria-disabled');
        }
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
      const atStart = activeIdx <= 0;
      const atEnd = activeIdx < 0 || activeIdx >= allowedList.length - 1;
      if (prevBtn) {
        if (atStart) prevBtn.setAttribute('aria-disabled', 'true');
        else prevBtn.removeAttribute('aria-disabled');
      }
      if (nextBtn) {
        if (atEnd) nextBtn.setAttribute('aria-disabled', 'true');
        else nextBtn.removeAttribute('aria-disabled');
      }
      toolbar?.classList.toggle('is-loading', Boolean(loading));
      syncFallbackTabIndices();
    } finally {
      isSyncing = false;
    }
  }

  update({ milestone: activeMilestone });
  return { update };
}
