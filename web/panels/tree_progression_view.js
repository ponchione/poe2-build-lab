import { escapeHtml } from '../core.js';
import { MILESTONE_LABELS, getMilestoneMeta } from '../milestones.js';

const TP_MAJOR_KINDS = new Set(['notable', 'keystone', 'jewel', 'variant', 'choice']);

export function formatProgressionClusterKey(step) {
  return `${step.milestone}:${step.pool}:${step.cluster_name || 'Passive Path'}`;
}

export function buildProgressionStepByNodeMap(progression) {
  const byId = new Map();
  for (const step of progression?.steps || []) {
    const nid = Number(step.node_id);
    if (!Number.isFinite(nid)) continue;
    if (!byId.has(nid) || step.action === 'allocate') {
      byId.set(nid, step);
    }
  }
  return byId;
}

export function selectTreeSteps(progression, questTracker, milestone) {
  const rewards = (questTracker?.entries || []).filter((entry) => entry.passive_node_id != null);
  const rewardNodeIds = new Set(rewards.map((entry) => entry.passive_node_id));
  const pointSteps = (progression?.steps || []).filter((step) => !rewardNodeIds.has(step.node_id));
  const { act } = getMilestoneMeta(milestone);
  return {
    nextStep: pointSteps.find((step) => !step.live_done) || null,
    actSteps: pointSteps.filter((step) => step.milestone === milestone),
    freeRewards: rewards.filter((entry) => entry.act === act || (entry.act < act && !entry.claimed)),
  };
}

export function buildProgressionClusterGroups(steps) {
  const groups = [];
  let cur = null;
  for (const step of steps || []) {
    const key = formatProgressionClusterKey(step);
    if (!cur || cur.key !== key) {
      cur = {
        key,
        pool: step.pool,
        name: step.cluster_name || 'Passive Path',
        steps: [],
        questBanner: null,
        minLevel: step.estimated_level,
        maxLevel: step.estimated_level,
      };
      groups.push(cur);
    }
    cur.steps.push(step);
    if (step.quest_banner && !cur.questBanner) cur.questBanner = step.quest_banner;
    if (step.estimated_level < cur.minLevel) cur.minLevel = step.estimated_level;
    if (step.estimated_level > cur.maxLevel) cur.maxLevel = step.estimated_level;
  }
  return groups;
}

function poolDotClass(pool) {
  if (pool === 'ws1') return 'dot-ws1';
  if (pool === 'ws2') return 'dot-ws2';
  if (pool === 'ws3') return 'dot-ws3';
  if (pool === 'asc') return 'dot-anointed';
  return 'dot-set0';
}

function nodeGlyph(kind, action) {
  if (action === 'respec') return '↺';
  if (kind === 'keystone') return '❖';
  if (kind === 'notable' || kind === 'variant') return '★';
  if (kind === 'jewel') return '◆';
  if (kind === 'attribute') return '◈';
  return '•';
}

function stepInputId(step) {
  return `tp-check-${step.step_index}`;
}

function renderStepRowHtml(step, { isNext, isSelected, isDone, isOffline, supportsHas }) {
  const rowClasses = [
    'tp-step-row',
    !supportsHas && isDone ? 'is-checked' : '',
    isSelected ? 'is-selected' : '',
    isNext ? 'is-next' : '',
    step.action === 'respec' ? 'is-respec' : '',
  ]
    .filter(Boolean)
    .join(' ');

  const chips = [];
  if (step.attribute_choice) {
    chips.push(`<span class="badge badge-neutral">+5 ${escapeHtml(step.attribute_choice)}</span>`);
  }
  if (step.variant_name) {
    chips.push(`<span class="badge badge-gold">${escapeHtml(step.variant_name)}</span>`);
  }
  if (step.jewel_name) {
    chips.push(`<span class="badge badge-warn">${escapeHtml(step.jewel_name)}</span>`);
  }
  if (step.pool === 'ws1') chips.push('<span class="badge badge-crimson">WS 1</span>');
  else if (step.pool === 'ws2') chips.push('<span class="badge badge-cyan">WS 2</span>');
  else if (step.pool === 'ws3') chips.push('<span class="badge badge-violet">WS 3</span>');

  const statText = step.stats?.length
    ? `<span class="tp-step-stats">${escapeHtml(step.stats.join(' · '))}</span>`
    : '';
  const pairLine = step.paired_with
    ? `<span class="tp-step-pair">Paired: ${escapeHtml(step.paired_with)}</span>`
    : '';

  return `
    <div class="${rowClasses}">
      <input type="checkbox" id="${stepInputId(step)}" class="tp-step-check" data-tp-check="${step.step_index}" aria-label="Mark ${escapeHtml(step.name)} ${step.action === 'respec' ? 'refunded' : 'allocated'}" ${isDone ? 'checked' : ''} ${isOffline ? 'disabled' : ''} />
      <button type="button" id="tp-step-${step.step_index}" class="tp-step-btn" data-tp-focus-node="${step.node_id}">
        <span class="tp-step-top">
          <span class="tp-step-left">
            <span class="tp-glyph tp-pool-${escapeHtml(step.pool)}" aria-hidden="true">${nodeGlyph(step.kind, step.action)}</span>
            <span class="tp-step-name${TP_MAJOR_KINDS.has(step.kind) ? ' is-major' : ''}">${escapeHtml(step.name)}</span>
            ${chips.join('')}
          </span>
          <span class="tp-step-source mono" title="${escapeHtml(step.source_label)}">${escapeHtml(step.short_badge || step.source_label)}</span>
        </span>
        ${statText}
        ${pairLine}
      </button>
    </div>
  `;
}

function renderClusterHtml(cluster, { nextStep, clusterOpen, renderRow }) {
  const hasNext = Boolean(nextStep && cluster.steps.includes(nextStep));
  const isOpen = clusterOpen.get(cluster.key) ?? hasNext;
  const lvSpan = cluster.minLevel === cluster.maxLevel ? `Lv ${cluster.minLevel}` : `Lv ${cluster.minLevel}–${cluster.maxLevel}`;
  const statusHtml = hasNext
    ? '<span class="badge badge-good">Next</span>'
    : cluster.steps.every((step) => step.live_done)
      ? '<span class="badge badge-neutral">Done</span>'
      : `<span class="tp-cluster-count mono">${cluster.steps.length} ${cluster.steps.length === 1 ? 'pt' : 'pts'}</span>`;
  const questHtml = cluster.questBanner
    ? `<div class="tp-quest-banner">${cluster.pool === 'asc' ? '✦' : '⚔'} ${escapeHtml(cluster.questBanner)}</div>`
    : '';
  return `
    ${questHtml}
    <details class="tp-cluster${hasNext ? ' has-next' : ''}" data-tp-cluster="${escapeHtml(cluster.key)}" ${isOpen ? 'open' : ''}>
      <summary id="tp-cluster-${cluster.steps[0].step_index}" class="tp-cluster-summary">
        <span class="tp-cluster-left">
          <i class="dot ${poolDotClass(cluster.pool)}" aria-hidden="true"></i>
          <span class="tp-cluster-name">${escapeHtml(cluster.name)}</span>
        </span>
        <span class="tp-cluster-right">
          <span class="tp-cluster-lv mono">${lvSpan}</span>
          ${statusHtml}
        </span>
      </summary>
      <div class="tp-cluster-body">${cluster.steps.map(renderRow).join('')}</div>
    </details>
  `;
}

function rewardInputId(entry) {
  return `tp-reward-${entry.passive_node_id}`;
}

function renderFreeRewardHtml(entry, { act, isOffline, pendingValue }) {
  const inputId = rewardInputId(entry);
  const disabledAttr = isOffline ? 'disabled' : '';
  const options = entry.options || [];
  const isChoice = options.length > 0;
  const claimed = pendingValue === undefined ? entry.claimed : Boolean(pendingValue);
  const picked = claimed ? pendingValue ?? entry.selected_option : '';
  const name = entry.info || entry.area;
  const where = entry.act < act ? `${entry.area} · Act ${entry.act}` : entry.area;
  const controlHtml = isChoice
    ? `<select id="${inputId}" class="select select-sm tp-reward-choice" data-tp-reward-choice="${escapeHtml(entry.id)}" aria-label="Reward taken from ${escapeHtml(name)}" ${disabledAttr}>
        <option value="" ${picked ? '' : 'selected'}>Pick one of ${options.length}</option>
        ${options.map((option) => `<option value="${escapeHtml(option)}" ${picked === option ? 'selected' : ''}>${escapeHtml(option)}</option>`).join('')}
      </select>`
    : '';
  return `
    <li class="tp-reward${claimed ? ' is-claimed' : ''}">
      ${isChoice
        ? `<span class="tp-reward-mark" aria-hidden="true">${claimed ? '✓' : '◇'}</span>`
        : `<input type="checkbox" id="${inputId}" class="tp-step-check" data-tp-reward="${escapeHtml(entry.id)}" ${claimed ? 'checked' : ''} ${disabledAttr} />`}
      <div class="tp-reward-copy">
        ${isChoice ? `<span class="tp-reward-name">${escapeHtml(name)}</span>` : `<label for="${inputId}" class="tp-reward-name">${escapeHtml(name)}</label>`}
        ${entry.stat ? `<span class="tp-reward-stat">${escapeHtml(entry.stat)}</span>` : ''}
        <button type="button" id="${inputId}-where" class="tp-reward-where" data-tp-focus-node="${entry.passive_node_id}" title="Show on the tree">${escapeHtml(where)}</button>
        ${controlHtml}
      </div>
    </li>
  `;
}

export function renderTreeStepsPillHtml(nextStep) {
  if (!nextStep) return '<span class="tp-next-copy">Tree Steps</span><span aria-hidden="true">▸</span>';
  const attribute = nextStep.attribute_choice ? ` (+5 ${escapeHtml(nextStep.attribute_choice)})` : '';
  return `
    <span class="tp-next-dot" aria-hidden="true"></span>
    <span class="tp-next-copy"><strong>Next:</strong> ${escapeHtml(nextStep.name)}${attribute}</span>
    <span class="tp-next-src mono">${escapeHtml(nextStep.source_label)}</span>
    <span aria-hidden="true">▸</span>
  `;
}

export function renderTreeStepsBodyHtml(
  { nextStep, actSteps, freeRewards },
  { milestone, selectedNodeId = null, clusterOpen = new Map(), pendingInputs = new Map(), isOffline = false, supportsHas = true } = {}
) {
  const renderRow = (step) =>
    renderStepRowHtml(step, {
      isNext: step === nextStep,
      isSelected: selectedNodeId === step.node_id,
      isDone: pendingInputs.get(stepInputId(step)) ?? step.live_done,
      isOffline,
      supportsHas,
    });
  const clustersHtml = actSteps.length
    ? buildProgressionClusterGroups(actSteps).map((cluster) => renderClusterHtml(cluster, { nextStep, clusterOpen, renderRow })).join('')
    : `<div class="panel-muted">The plan adds no passives in ${escapeHtml(MILESTONE_LABELS[milestone] || milestone)}.</div>`;
  const { act } = getMilestoneMeta(milestone);
  const rewardsHtml = freeRewards.length
    ? `
      <h3 class="card-title tp-rewards-title">Free Rewards</h3>
      <ul class="tp-rewards">${freeRewards.map((entry) => renderFreeRewardHtml(entry, { act, isOffline, pendingValue: pendingInputs.get(rewardInputId(entry)) })).join('')}</ul>
    `
    : '';
  return `<div class="tp-act-list">${clustersHtml}</div>${rewardsHtml}`;
}
