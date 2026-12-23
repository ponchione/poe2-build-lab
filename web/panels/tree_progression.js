import { supportsCssHas } from '../live_state.js';
import { MILESTONE_LABELS } from '../milestones.js';
import {
  buildProgressionStepByNodeMap,
  formatProgressionClusterKey,
  renderTreeStepsBodyHtml,
  renderTreeStepsPillHtml,
  selectTreeSteps,
} from './tree_progression_view.js';

export function createTreeProgressionController({
  host,
  isOffline = false,
  onFocusNode = null,
  onToggleLiveNode = null,
  onUpdateQuest = null,
} = {}) {
  const pillEl = host.querySelector('[data-tree-steps-toggle]');
  const drawerEl = host.querySelector('[data-tree-steps-drawer]');
  const titleEl = drawerEl.querySelector('[data-tree-steps-title]');
  const countEl = drawerEl.querySelector('[data-tree-steps-count]');
  const closeEl = drawerEl.querySelector('[data-tree-steps-close]');
  const bodyEl = drawerEl.querySelector('[data-tree-steps-body]');
  const supportsHas = supportsCssHas();

  let overview = null;
  let selection = null;
  let stepByNodeId = new Map();
  let selectedNodeId = null;
  let clusterOpen = new Map();
  const pendingInputs = new Map();

  function restoreFocus(id) {
    const el = document.getElementById(id);
    el?.focus({ preventScroll: true });
    if (el && document.activeElement !== el) el.closest('details')?.querySelector('summary')?.focus();
  }

  function renderBody() {
    if (!selection || drawerEl.hidden) return;
    const focusedId = bodyEl.contains(document.activeElement) ? document.activeElement.id : '';
    titleEl.textContent = `${MILESTONE_LABELS[overview.milestone] || overview.milestone} steps`;
    countEl.textContent = `${selection.actSteps.filter((step) => step.live_done).length}/${selection.actSteps.length}`;
    bodyEl.innerHTML = renderTreeStepsBodyHtml(selection, {
      milestone: overview.milestone, selectedNodeId, clusterOpen, pendingInputs, isOffline, supportsHas,
    });
    if (focusedId) restoreFocus(focusedId);
  }

  function scrollToStep(selector) {
    bodyEl.querySelector(selector)?.scrollIntoView({ block: 'nearest' });
  }

  function setOpen(open) {
    if (open === !drawerEl.hidden || (open && !selection)) return;
    const hadFocus = drawerEl.contains(document.activeElement);
    drawerEl.hidden = !open;
    pillEl.setAttribute('aria-expanded', String(open));
    pillEl.hidden = open || !selection;
    if (open) {
      renderBody();
      scrollToStep('.is-next');
      closeEl.focus({ preventScroll: true });
    } else if (hadFocus) pillEl.focus({ preventScroll: true });
  }

  async function saveInput({ id }, value, request) {
    if (!pendingInputs.has(id)) {
      pendingInputs.set(id, value);
      try {
        await request();
      } finally {
        pendingInputs.delete(id);
      }
    }
    renderBody();
  }

  pillEl.addEventListener('click', () => setOpen(true));
  closeEl.addEventListener('click', () => setOpen(false));
  drawerEl.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    e.stopPropagation();
    setOpen(false);
  });

  bodyEl.addEventListener('change', (e) => {
    const { checked, value, dataset } = e.target;
    if (dataset.tpCheck) {
      const step = selection.actSteps.find((s) => String(s.step_index) === dataset.tpCheck);
      saveInput(e.target, checked, () => onToggleLiveNode(step, step.action === 'respec' ? !checked : checked));
    } else if (dataset.tpReward) {
      saveInput(e.target, checked, () => onUpdateQuest({ quest_id: dataset.tpReward, claimed: checked }));
    } else if (dataset.tpRewardChoice) {
      saveInput(e.target, value, () => onUpdateQuest({ quest_id: dataset.tpRewardChoice, option: value || null, claimed: Boolean(value) }));
    }
  });

  bodyEl.addEventListener('click', (e) => {
    const cluster = e.target.closest('summary')?.parentElement;
    if (cluster) {
      clusterOpen.set(cluster.dataset.tpCluster, !cluster.open);
      return;
    }
    const focusBtn = e.target.closest('[data-tp-focus-node]');
    if (!focusBtn) return;
    selectedNodeId = Number(focusBtn.dataset.tpFocusNode);
    renderBody();
    onFocusNode?.(selectedNodeId);
  });

  return {
    update(nextOverview) {
      if (nextOverview?.character?.slug !== overview?.character?.slug) {
        selectedNodeId = null;
        clusterOpen = new Map();
      }
      overview = nextOverview || null;
      stepByNodeId = buildProgressionStepByNodeMap(overview?.tree_progression);
      selection = overview ? selectTreeSteps(overview.tree_progression, overview.quest_tracker, overview.milestone) : null;
      if (!selection) setOpen(false);
      pillEl.hidden = !selection || !drawerEl.hidden;
      if (selection) pillEl.innerHTML = renderTreeStepsPillHtml(selection.nextStep);
      renderBody();
    },
    selectNode(nodeId) {
      if (nodeId === selectedNodeId) return;
      selectedNodeId = nodeId;
      const step = stepByNodeId.get(nodeId);
      if (step) clusterOpen.set(formatProgressionClusterKey(step), true);
      renderBody();
      if (step) scrollToStep('.is-selected');
    },
    open: () => setOpen(true),
    close: () => setOpen(false),
    toggle: () => setOpen(drawerEl.hidden),
    getCanvasOverlay: () => ({
      stepByNodeId,
      targetNodeId: selection?.nextStep ? Number(selection.nextStep.node_id) : null,
    }),
  };
}
