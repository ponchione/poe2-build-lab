import { escapeHtml } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import { bindLiveSkillControls } from './live_skills_controls.js';
import { renderSkillRoadmapHtml } from './skill_roadmap.js';
import { wireSupportRankControls } from './skill_roadmap_options.js';
import { renderSupportReportHtml } from './skills_gear_reports.js';

let skillsPanelInstanceSeq = 0;

export function mountSkillsPanel(container, {
  isOffline = false,
  onRankSupports,
  onToggleLiveSkillStep,
  onUpdateLiveSkills,
} = {}) {
  const instanceId = ++skillsPanelInstanceSeq;

  let currentOverview = null, supportReport = null, supportTarget = null;
  let loadingAction = null, actionError = null;
  let priorityOpen = false, extrasOpen = true;
  let openMenuId = null, pendingFocusKey = null;

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

  function reportFor(gem) {
    if (supportTarget?.gem_id !== gem.gem_id) return '';
    if (loadingAction === 'supports') {
      return `<div class="skill-report" role="status">Ranking supports for ${escapeHtml(supportTarget.name)}...</div>`;
    }
    if (!supportReport) return '';
    return `<div class="skill-report" data-support-report>${renderSupportReportHtml(supportReport, currentOverview, {
      instanceId, supportTarget, isOffline, loadingAction,
    })}</div>`;
  }

  function restoreFocus(key) {
    if (!key) return;
    for (const el of container.querySelectorAll('[data-focus-key]')) {
      if (el.dataset.focusKey === key && !el.disabled) {
        el.focus({ preventScroll: true });
        return;
      }
    }
  }

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to see its skills and supports.</div>`;
      return;
    }
    const active = globalThis.document?.activeElement;
    const focusKey = active && container.contains(active)
      ? active.dataset.focusKey
      : active === globalThis.document?.body ? pendingFocusKey : null;

    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}
        ${renderSkillRoadmapHtml(currentOverview, {
          instanceId, isOffline, loadingAction, priorityOpen, extrasOpen, reportFor,
        })}
      </div>
    `;

    const extrasEl = container.querySelector('[data-skill-extras]');
    extrasEl?.addEventListener('toggle', () => { extrasOpen = extrasEl.open; });

    container.querySelector('[data-action="toggle-priority-list"]')?.addEventListener('click', () => {
      priorityOpen = !priorityOpen;
      render();
    });

    container.querySelectorAll('[data-roadmap-check]').forEach((box) => {
      box.addEventListener('change', () => {
        pendingFocusKey = box.dataset.focusKey;
        runLiveEdit(() => onToggleLiveSkillStep?.(box.dataset.roadmapCheck, box.checked));
      });
    });

    container.querySelectorAll('[data-skill-menu]').forEach((menu) => {
      menu.addEventListener('toggle', (e) => {
        if (e.newState === 'open') openMenuId = menu.id;
        else if (openMenuId === menu.id) openMenuId = null;
      });
    });

    bindLiveSkillControls(container, {
      runLiveSkillAction: (action, { keepMenuOpen = false } = {}) => {
        if (!keepMenuOpen) openMenuId = null;
        return runLiveEdit(() => onUpdateLiveSkills?.(action));
      },
    });
    wireSupportRankControls(container, { getSupportTarget: () => supportTarget, runSupportRankRequest });

    if (openMenuId) container.querySelector(`#${openMenuId}`)?.showPopover?.();
    restoreFocus(focusKey);
  }

  async function runLiveEdit(save) {
    if (isOffline || loadingAction) return;
    const active = globalThis.document?.activeElement;
    if (active && container.contains(active)) pendingFocusKey = active.dataset.focusKey || null;
    loadingAction = 'live_skills';
    actionError = null;
    for (const el of container.querySelectorAll('.skill-plan :is(button, input, select)')) el.disabled = true;
    try {
      await save();
    } catch (err) {
      actionError = err?.message || 'Live skill update failed';
    } finally {
      loadingAction = null;
      render();
      pendingFocusKey = null;
    }
  }

  async function runSupportRankRequest(req, target) {
    if (isOffline || !onRankSupports || loadingAction) return;
    loadingAction = 'supports';
    supportTarget = target;
    supportReport = null;
    actionError = null;
    openMenuId = null;
    pendingFocusKey = `menu:${target.gem_id}`;
    render();
    try {
      const report = await onRankSupports(req);
      if (supportTarget === target) supportReport = report;
    } catch (err) {
      actionError = err.message || 'Support ranking failed';
    } finally {
      loadingAction = null;
      render();
      pendingFocusKey = null;
      container.querySelector('[data-support-report]')?.scrollIntoView?.({ block: 'nearest' });
    }
  }

  return {
    update(overview) {
      const sameSkills =
        currentOverview?.character?.slug === overview?.character?.slug &&
        currentOverview?.milestone === overview?.milestone &&
        JSON.stringify(currentOverview?.spec?.skills) === JSON.stringify(overview?.spec?.skills);
      if (!sameSkills) {
        supportReport = null;
        supportTarget = null;
        actionError = null;
      }
      currentOverview = overview;
      render();
    },
  };
}
