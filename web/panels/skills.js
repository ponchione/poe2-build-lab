import { escapeHtml } from '../core.js';
import { onGameAssetsReady } from '../game_assets.js';
import { supportsCssHas } from '../live_state.js';
import { bindLiveSkillControls } from './live_skills_controls.js';
import {
  loadSavedRoadmapChecks,
  renderSkillRoadmapHtml,
  resolveSkillRoadmap,
  saveRoadmapChecks,
} from './skill_roadmap.js';
import { wireSupportRankControls } from './skill_roadmap_options.js';
import { renderSupportReportHtml } from './skills_gear_reports.js';

let skillsPanelInstanceSeq = 0;

export function formatWeaponSetsLabel(sets) {
  const list = Array.isArray(sets) && sets.length ? sets : [1];
  const unique = Array.from(new Set(list.map(Number).filter(Number.isFinite))).sort((a, b) => a - b);
  return `WS ${(unique.length ? unique : [1]).join('+')}`;
}

export function mountSkillsPanel(container, {
  isOffline = false,
  onRankSupports,
  onToggleLiveSkillStep,
  onUpdateLiveSkills,
} = {}) {
  const instanceId = ++skillsPanelInstanceSeq;
  const supportsHas = supportsCssHas();

  let currentOverview = null, supportReport = null, supportTarget = null;
  let loadingAction = null, loadingOptionalGemId = null, actionError = null, selectedGroupIndex = 1, selectedStatSet = null;
  let selectedReplaceGemIndex = null, optionalSkillsOpen = false;
  let hideCheckedSteps = false, showAllRoadmapActs = false, roadmapOverrides = {};

  onGameAssetsReady(() => {
    if (currentOverview && !container?.hidden) render();
  });

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view the skill gem roadmap and support ranking.</div>`;
      return;
    }

    const roadmap = resolveSkillRoadmap(currentOverview);
    const groupCount = roadmap.group_options?.length || currentOverview.spec?.skills?.length || 0;
    if (groupCount > 0 && (selectedGroupIndex < 1 || selectedGroupIndex > groupCount)) {
      selectedGroupIndex = 1;
      selectedStatSet = null;
      selectedReplaceGemIndex = null;
    }
    const activeGroup = (roadmap.active_groups || []).find((g) => g.group_index === selectedGroupIndex);
    if (activeGroup) {
      const validStatSet = (activeGroup.stat_sets || []).some((s) => s.index === selectedStatSet);
      if (selectedStatSet && !validStatSet) selectedStatSet = null;
      const validReplace = (activeGroup.supports || []).some(
        (s) => Number(s.gem_index) === Number(selectedReplaceGemIndex)
      );
      if (selectedReplaceGemIndex && !validReplace) selectedReplaceGemIndex = null;
    }

    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        ${renderSkillRoadmapHtml(roadmap, {
          instanceId, overrides: roadmapOverrides, hideDone: hideCheckedSteps,
          showAllActs: showAllRoadmapActs, activeMilestone: currentOverview.milestone || 'endgame', specSkills: currentOverview.spec?.skills,
          selectedGroupIndex, selectedStatSet, selectedReplaceGemIndex, isOffline, loadingAction, supportsHas,
          optionsOpen: optionalSkillsOpen, loadingOptionalGemId,
        })}
        ${renderSupportReportHtml(supportReport, currentOverview, {
          instanceId, supportTarget, isOffline, loadingAction,
        })}
      </div>
    `;

    const optDrawerEl = container.querySelector('[data-roadmap-options-drawer]');
    optDrawerEl?.addEventListener('toggle', () => { optionalSkillsOpen = optDrawerEl.open; });

    const allActsToggle = container.querySelector('[data-roadmap-show-all]');
    allActsToggle?.addEventListener('change', () => {
      showAllRoadmapActs = Boolean(allActsToggle.checked);
      render();
      container.querySelector('[data-roadmap-show-all]')?.focus?.();
    });

    const hideToggle = container.querySelector('[data-roadmap-hide-done]');
    hideToggle?.addEventListener('change', () => {
      hideCheckedSteps = Boolean(hideToggle.checked);
      render();
      container.querySelector('[data-roadmap-hide-done]')?.focus?.();
    });

    container.querySelectorAll('[data-roadmap-check]').forEach((cb) => {
      cb.addEventListener('change', async () => {
        const stepId = cb.dataset.roadmapCheck;
        if (!stepId) return;
        const checked = Boolean(cb.checked);
        if (!isOffline && onToggleLiveSkillStep) {
          cb.disabled = true;
          actionError = null;
          try {
            await onToggleLiveSkillStep(stepId, checked);
          } catch (err) {
            cb.checked = !checked;
            actionError = err?.message || 'Failed to sync skill roadmap step to live.toml';
            render();
          } finally {
            cb.disabled = false;
          }
          return;
        }
        roadmapOverrides[stepId] = checked;
        const slug = currentOverview?.character?.slug;
        if (slug) saveRoadmapChecks(slug, roadmapOverrides);
        if (hideCheckedSteps && checked) {
          render();
          const nextCb = container.querySelector('[data-roadmap-check]') || container.querySelector('[data-roadmap-hide-done]');
          nextCb?.focus?.();
        } else if (!supportsHas) {
          cb.closest('[data-roadmap-step-row]')?.classList.toggle('is-checked', checked);
        }
      });
    });

    bindLiveSkillControls(container, {
      isOffline,
      onUpdateLiveSkills,
      setBusyAction: (next) => { loadingAction = next; },
      setError: (err) => { actionError = err; },
      rerender: render,
    });

    const groupSelect = container.querySelector('[data-support-group-select]');
    groupSelect?.addEventListener('change', () => {
      selectedGroupIndex = Number(groupSelect.value || 1);
      selectedStatSet = null;
      selectedReplaceGemIndex = null;
      render();
      container.querySelector('[data-support-group-select]')?.focus?.();
    });

    const statSetSelect = container.querySelector('[data-support-stat-set-select]');
    statSetSelect?.addEventListener('change', () => {
      const next = Number(statSetSelect.value || 0);
      selectedStatSet = next > 0 ? next : null;
    });

    const slotSelect = container.querySelector('[data-support-slot-select]');
    slotSelect?.addEventListener('change', () => {
      const next = Number(slotSelect.value || 0);
      selectedReplaceGemIndex = next > 0 ? next : null;
    });

    const runSupportRankRequest = async (req, targetMeta) => {
      if (isOffline || !onRankSupports) return;
      loadingAction = 'supports';
      loadingOptionalGemId = targetMeta?.optional ? targetMeta.gem_id : null;
      actionError = null;
      render();
      try {
        supportTarget = targetMeta;
        supportReport = await onRankSupports(req);
      } catch (err) {
        actionError = err.message || 'Support ranking failed';
      } finally {
        loadingAction = null;
        loadingOptionalGemId = null;
        render();
      }
    };

    wireSupportRankControls(container, {
      getSelectedGroupIndex: () => selectedGroupIndex,
      getSelectedStatSet: () => selectedStatSet,
      setSelectedStatSet: (v) => { selectedStatSet = v; },
      getSelectedReplaceGemIndex: () => selectedReplaceGemIndex,
      getSupportTarget: () => supportTarget,
      onKeepOptionsOpen: () => { optionalSkillsOpen = true; },
      runSupportRankRequest,
    });
  }

  return {
    update(overview) {
      const prevSlug = currentOverview?.character?.slug || null;
      const nextSlug = overview?.character?.slug || null;
      if (prevSlug !== nextSlug || currentOverview?.milestone !== overview?.milestone) {
        supportReport = null;
        supportTarget = null;
        loadingOptionalGemId = null;
        actionError = null;
      }
      if (prevSlug !== nextSlug) {
        optionalSkillsOpen = false;
        selectedGroupIndex = 1;
        roadmapOverrides = nextSlug ? loadSavedRoadmapChecks(nextSlug) : {};
      }
      currentOverview = overview;
      render();
    },
  };
}
