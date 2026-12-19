import { cleanStatText, escapeHtml } from '../core.js';
import { MILESTONE_LABELS } from '../milestones.js';

const TREE_CHECKS_PREFIX = 'poe2lab.treeChecks.';

export function loadSavedTreeChecks(slug, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return {};
  try {
    const raw = storage.getItem(`${TREE_CHECKS_PREFIX}${slug}`);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

export function saveTreeChecks(slug, overrides, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return;
  try {
    storage.setItem(`${TREE_CHECKS_PREFIX}${slug}`, JSON.stringify(overrides || {}));
  } catch {}
}

export function isTreeStepChecked(step, overrides = {}, hasLiveSpec = false) {
  if (!step) return false;
  if (hasLiveSpec) return Boolean(step.live_done);
  const key = String(step.node_id);
  if (overrides && Object.hasOwn(overrides, key)) {
    return Boolean(overrides[key]);
  }
  return Boolean(step.live_done);
}

export function resolveTreeProgression(overview, geometry = null) {
  if (overview?.tree_progression && Array.isArray(overview.tree_progression.steps)) {
    return overview.tree_progression;
  }
  const tree = overview?.tree_state;
  const milestone = overview?.milestone || overview?.character?.current_milestone || 'endgame';
  const level = Number(overview?.character?.current_level || overview?.spec?.character?.level || 1);
  if (!tree) {
    return {
      current_milestone: milestone, current_level: level, has_live_spec: Boolean(overview?.live_tree_diff),
      total_points: 0, total_ascendancy_points: 0, live_allocated_count: 0, next_step_index: null, acts: [], steps: [],
    };
  }

  const nodeById = new Map((geometry?.nodes || []).map((n) => [Number(n.id), n]));
  const ordered =
    Array.isArray(tree.allocation_order) && tree.allocation_order.length
      ? tree.allocation_order
      : Array.isArray(tree.set0)
        ? tree.set0
        : [];
  const strSet = new Set((tree.attributes?.str || []).map(Number));
  const dexSet = new Set((tree.attributes?.dex || []).map(Number));
  const intSet = new Set((tree.attributes?.int || []).map(Number));
  const steps = ordered.map((rawId, idx) => {
    const nid = Number(rawId);
    const node = nodeById.get(nid);
    const lv = Math.min(100, idx + 2);
    const attr = strSet.has(nid) ? 'STR' : dexSet.has(nid) ? 'DEX' : intSet.has(nid) ? 'INT' : null;
    const isMajor = node?.kind === 'notable' || node?.kind === 'keystone';
    return {
      step_index: idx + 1, point_number: idx + 1, node_id: nid,
      name: node?.name ? cleanStatText(node.name) : `Node #${nid}`, kind: node?.kind || 'small',
      pool: 'set0', action: 'allocate', milestone, estimated_level: lv, source_kind: 'level',
      source_label: `Lv ${lv}`, short_badge: `L${lv}`, quest_banner: null,
      cluster_name: isMajor ? cleanStatText(node.name || '') : 'Passive Path',
      attribute_choice: attr, variant_name: null, jewel_name: null, paired_with: null,
      stats: (node?.stats || []).slice(0, 2).map(cleanStatText), live_done: false,
    };
  });

  return {
    current_milestone: milestone, current_level: level, has_live_spec: Boolean(overview?.live_tree_diff),
    total_points: steps.length, total_ascendancy_points: Array.isArray(tree.ascendancy) ? tree.ascendancy.length : 0,
    live_allocated_count: 0, next_step_index: null,
    acts: steps.length ? [{ milestone, label: MILESTONE_LABELS[milestone] || milestone, level, is_current: true, start_step_index: 1, end_step_index: steps.length, points_added: steps.length, asc_added: 0 }] : [],
    steps,
  };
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

export function buildProgressionClusterGroups(steps) {
  const groups = [];
  let cur = null;
  for (const step of steps || []) {
    const name = step.cluster_name || 'Passive Path';
    const key = `${step.milestone}:${step.pool}:${name}`;
    if (!cur || cur.key !== key) {
      cur = {
        key,
        milestone: step.milestone,
        pool: step.pool,
        name,
        steps: [],
        questBanner: null,
        minLevel: step.estimated_level,
        maxLevel: step.estimated_level,
        landmarkStep: null,
      };
      groups.push(cur);
    }
    cur.steps.push(step);
    if (step.quest_banner && !cur.questBanner) cur.questBanner = step.quest_banner;
    if (step.estimated_level < cur.minLevel) cur.minLevel = step.estimated_level;
    if (step.estimated_level > cur.maxLevel) cur.maxLevel = step.estimated_level;
    if (['notable', 'keystone', 'jewel', 'variant', 'choice'].includes(step.kind)) {
      cur.landmarkStep = step;
    }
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

function renderStepRowHtml(step, {
  instanceId,
  variant,
  checked,
  isNext,
  isSelected,
  isScrubbed,
  supportsHas,
}) {
  const inputId = `tp-chk-${instanceId}-${step.step_index}`;
  const isMajor = ['notable', 'keystone', 'jewel', 'variant', 'choice'].includes(step.kind);
  const compact = variant === 'drawer';
  const rowClasses = [
    'tp-step-row',
    !supportsHas && checked ? 'is-checked' : '',
    isSelected ? 'is-selected' : '',
    isNext ? 'is-next' : '',
    isScrubbed ? 'is-scrub-future' : '',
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
  else if (step.pool === 'asc') chips.push('<span class="badge badge-gold">Asc</span>');

  const statText = !compact && Array.isArray(step.stats) && step.stats.length
    ? `<div class="tp-step-stats">${escapeHtml(step.stats.join(' · '))}</div>`
    : '';
  const pairLine = step.paired_with
    ? `<div class="tp-step-pair">Paired: ${escapeHtml(step.paired_with)}</div>`
    : '';
  const ptTag = step.action === 'respec'
    ? '↺'
    : step.point_number != null
      ? `#${step.point_number}`
      : '★';

  return `
    <div class="${rowClasses}" data-tp-step-row="${step.step_index}">
      <input type="checkbox" id="${inputId}" class="tp-step-check" data-tp-check="${step.node_id}" aria-label="Mark ${escapeHtml(step.name)} allocated" ${checked ? 'checked' : ''} />
      <button type="button" class="tp-step-btn" data-tp-focus-node="${step.node_id}" data-tp-focus-step="${step.step_index}">
        <span class="tp-step-top">
          <span class="tp-step-left">
            <span class="tp-step-pt mono">${isNext ? '→' : ptTag}</span>
            <span class="tp-glyph tp-pool-${escapeHtml(step.pool)}" aria-hidden="true">${nodeGlyph(step.kind, step.action)}</span>
            <span class="tp-step-name${isMajor ? ' is-major' : ''}">${escapeHtml(step.name)}</span>
            ${chips.join('')}
          </span>
          <span class="tp-step-source mono">${escapeHtml(step.source_label)}</span>
        </span>
        ${statText}
        ${pairLine}
      </button>
    </div>
  `;
}

export function renderTreeProgressionHtml(
  progression,
  {
    instanceId = 1,
    variant = 'panel',
    grouped = true,
    showBadges = true,
    showAllActs = true,
    hideDone = false,
    activeMilestone = null,
    scrubStepIndex = null,
    selectedNodeId = null,
    overrides = {},
    openClusters = new Set(),
    supportsHas = true,
  } = {}
) {
  const allSteps = Array.isArray(progression?.steps) ? progression.steps : [];
  const allActs = Array.isArray(progression?.acts) ? progression.acts : [];
  const totalSteps = allSteps.length;
  const activeMs = activeMilestone || progression?.current_milestone || 'endgame';
  const acts = showAllActs ? allActs : allActs.filter((a) => a.milestone === activeMs);
  const compact = variant === 'drawer';
  const hasLiveSpec = Boolean(progression?.has_live_spec);

  let nextStep = null;
  for (const s of allSteps) {
    if (!isTreeStepChecked(s, overrides, hasLiveSpec)) {
      nextStep = s;
      break;
    }
  }
  const doneCount = allSteps.filter((s) => isTreeStepChecked(s, overrides, hasLiveSpec)).length;
  const scrubVal = scrubStepIndex != null ? Math.max(0, Math.min(totalSteps, scrubStepIndex)) : totalSteps;
  const scrubbedStep = scrubVal > 0 ? allSteps[scrubVal - 1] : null;
  const scrubLabel = scrubStepIndex == null
    ? `All ${totalSteps} steps`
    : scrubbedStep
      ? `Step ${scrubVal}/${totalSteps} · ${scrubbedStep.source_label}`
      : `Step 0/${totalSteps} · Start`;
  const scrubAria = scrubStepIndex == null
    ? `All ${totalSteps} passive steps`
    : scrubbedStep
      ? `Step ${scrubVal} of ${totalSteps}, ${scrubbedStep.source_label}, ${scrubbedStep.name}`
      : `Step 0 of ${totalSteps}, Class Start`;

  const grpId = `tp-grp-${instanceId}`;
  const bdgId = `tp-bdg-${instanceId}`;
  const actsId = `tp-all-${instanceId}`;
  const hideId = `tp-hide-${instanceId}`;
  const rangeId = `tp-range-${instanceId}`;

  let visibleCount = 0;
  const actsHtml = acts
    .map((act) => {
      const actSteps = allSteps.filter((s) => s.milestone === act.milestone);
      const filtered = hideDone
        ? actSteps.filter((s) => !isTreeStepChecked(s, overrides, hasLiveSpec))
        : actSteps;
      if (!filtered.length) return '';
      visibleCount += filtered.length;

      let contentHtml = '';
      if (grouped) {
        const clusters = buildProgressionClusterGroups(filtered);
        contentHtml = clusters
          .map((c) => {
            const hasNext = Boolean(nextStep && c.steps.some((s) => s.step_index === nextStep.step_index));
            const allDone = c.steps.every((s) => isTreeStepChecked(s, overrides, hasLiveSpec));
            const isOpen = openClusters.has(c.key) || hasNext;
            const lvSpan = c.minLevel === c.maxLevel ? `Lv ${c.minLevel}` : `Lv ${c.minLevel}–${c.maxLevel}`;
            const statusPill = hasNext
              ? '<span class="badge badge-good">Next</span>'
              : allDone
                ? '<span class="badge badge-neutral">Done</span>'
                : `<span class="tp-cluster-count mono">${c.steps.length} pts</span>`;
            const questHtml = c.questBanner
              ? `<div class="tp-quest-banner">${c.pool === 'asc' ? '✦' : '⚔'} ${escapeHtml(c.questBanner)}</div>`
              : '';
            const rowsHtml = c.steps
              .map((s) =>
                renderStepRowHtml(s, {
                  instanceId,
                  variant,
                  checked: isTreeStepChecked(s, overrides, hasLiveSpec),
                  isNext: Boolean(nextStep && nextStep.step_index === s.step_index),
                  isSelected: selectedNodeId != null && Number(selectedNodeId) === Number(s.node_id),
                  isScrubbed: scrubStepIndex != null && s.step_index > scrubStepIndex,
                  supportsHas,
                })
              )
              .join('');

            return `
              ${questHtml}
              <details class="tp-cluster${hasNext ? ' has-next' : ''}" data-tp-cluster="${escapeHtml(c.key)}" ${isOpen ? 'open' : ''}>
                <summary class="tp-cluster-summary">
                  <span class="tp-cluster-left">
                    <i class="dot ${poolDotClass(c.pool)}" aria-hidden="true"></i>
                    <span class="tp-cluster-name">${escapeHtml(c.name)}</span>
                  </span>
                  <span class="tp-cluster-right">
                    <span class="tp-cluster-lv mono">${lvSpan}</span>
                    ${statusPill}
                  </span>
                </summary>
                <div class="tp-cluster-body">${rowsHtml}</div>
              </details>
            `;
          })
          .join('');
      } else {
        contentHtml = filtered
          .map((s) => {
            const qHtml = s.quest_banner
              ? `<div class="tp-quest-banner">${s.pool === 'asc' ? '✦' : '⚔'} ${escapeHtml(s.quest_banner)}</div>`
              : '';
            return `${qHtml}${renderStepRowHtml(s, {
              instanceId,
              variant,
              checked: isTreeStepChecked(s, overrides, hasLiveSpec),
              isNext: Boolean(nextStep && nextStep.step_index === s.step_index),
              isSelected: selectedNodeId != null && Number(selectedNodeId) === Number(s.node_id),
              isScrubbed: scrubStepIndex != null && s.step_index > scrubStepIndex,
              supportsHas,
            })}`;
          })
          .join('');
      }

      const subParts = [];
      if (act.points_added > 0) subParts.push(`+${act.points_added} pts`);
      if (act.asc_added > 0) subParts.push(`+${act.asc_added} Asc`);
      const actSub = `Lv ${act.level}${subParts.length ? ` · ${subParts.join(' · ')}` : ''}`;

      return `
        <section class="tp-act${act.is_current ? ' is-current' : ''}">
          <div class="tp-act-head">
            <span class="inline-join">
              <span class="tp-act-title">${escapeHtml(act.label)}</span>
              ${act.is_current ? '<span class="badge badge-good">Active Act</span>' : ''}
            </span>
            <span class="tp-act-sub mono">${escapeHtml(actSub)}</span>
          </div>
          <div class="tp-act-list">${contentHtml}</div>
        </section>
      `;
    })
    .filter(Boolean)
    .join('');

  const nextBarHtml = nextStep
    ? `
      <button type="button" class="tp-next-pill" data-tp-focus-node="${nextStep.node_id}" data-tp-focus-step="${nextStep.step_index}" title="Jump to next passive node on the tree">
        <span class="tp-next-dot" aria-hidden="true"></span>
        <span class="tp-next-copy"><strong>Next:</strong> ${escapeHtml(nextStep.name)}${nextStep.attribute_choice ? ` (+5 ${escapeHtml(nextStep.attribute_choice)})` : ''}</span>
        <span class="tp-next-src mono">${escapeHtml(nextStep.source_label)}</span>
      </button>
    `
    : '';

  const scrubberHtml = totalSteps > 0
    ? `
      <div class="tp-scrubber">
        <div class="tp-scrubber-row">
          <button type="button" class="btn btn-xs" data-tp-step="-1" aria-label="Previous passive step" title="Step back 1 passive point">‹</button>
          <label for="${rangeId}" class="visually-hidden">Passive tree progression scrubber</label>
          <input type="range" id="${rangeId}" class="tp-scrubber-range" data-tp-scrubber min="0" max="${totalSteps}" step="1" value="${scrubVal}" aria-valuetext="${escapeHtml(scrubAria)}" style="--attr-min:0;--attr-max:${totalSteps};--control-value:${scrubVal};" />
          <button type="button" class="btn btn-xs" data-tp-step="1" aria-label="Next passive step" title="Advance 1 passive point">›</button>
        </div>
        <div class="tp-scrubber-meta">
          <span class="mono" data-tp-scrubber-readout>${escapeHtml(scrubLabel)}</span>
          ${scrubStepIndex != null ? '<button type="button" class="btn btn-xs" data-tp-clear-scrub>Reset to Act</button>' : `<span class="mono muted">${doneCount}/${totalSteps} checked</span>`}
        </div>
      </div>
    `
    : '';

  const bodyHtml =
    totalSteps === 0
      ? '<div class="panel-muted">No passive tree points allocated yet.</div>'
      : visibleCount === 0
        ? '<div class="panel-muted">All steps in this view are checked off. Uncheck "Hide checked" or enable "All acts" to review them.</div>'
        : `<div class="tp-acts">${actsHtml}</div>`;

  return `
    <div class="tp-root tp-variant-${escapeHtml(variant)}">
      <div class="tp-header">
        <div class="tp-header-top">
          <div class="inline-join">
            ${compact ? '<span class="tp-title">Tree Steps</span>' : '<h2 class="card-title">Passive Tree Progression</h2>'}
            <span class="badge badge-neutral mono">${progression?.total_points || 0} pts${progression?.total_ascendancy_points ? ` · ${progression.total_ascendancy_points} Asc` : ''}</span>
          </div>
          ${compact ? '<button type="button" class="btn btn-xs" data-tp-close-drawer aria-label="Collapse progression drawer" title="Close Tree Steps Drawer">⟨</button>' : ''}
        </div>
        <div class="tp-controls">
          <label class="roadmap-hide-toggle" for="${grpId}">
            <input type="checkbox" id="${grpId}" class="roadmap-check" data-tp-grouped ${grouped ? 'checked' : ''} />
            <span>Clusters</span>
          </label>
          <label class="roadmap-hide-toggle" for="${bdgId}">
            <input type="checkbox" id="${bdgId}" class="roadmap-check" data-tp-badges ${showBadges ? 'checked' : ''} />
            <span>Lv badges</span>
          </label>
          ${allActs.length > 1 ? `
            <label class="roadmap-hide-toggle" for="${actsId}">
              <input type="checkbox" id="${actsId}" class="roadmap-check" data-tp-all-acts ${showAllActs ? 'checked' : ''} />
              <span>All acts</span>
            </label>
          ` : ''}
          <label class="roadmap-hide-toggle" for="${hideId}">
            <input type="checkbox" id="${hideId}" class="roadmap-check" data-tp-hide-done ${hideDone ? 'checked' : ''} />
            <span>Hide checked</span>
          </label>
        </div>
        ${nextBarHtml}
        ${scrubberHtml}
      </div>
      <div class="tp-scroll">${bodyHtml}</div>
    </div>
  `;
}
