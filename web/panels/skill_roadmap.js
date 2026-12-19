import { escapeHtml } from '../core.js';
import { MILESTONE_LABELS } from '../milestones.js';

const ROADMAP_STORAGE_PREFIX = 'poe2lab.roadmapChecks.';

function roadmapShortName(gem) {
  if (!gem) return 'Unknown Gem';
  if (gem.name_spec) return gem.name_spec;
  if (gem.name) return gem.name;
  const raw = String(gem.id || gem.skill_id || 'Unknown Gem');
  const tail = raw.split('/').pop() || raw;
  return tail
    .replace(/^(SkillGem|SupportGem)/, '')
    .replace(/([a-z])([A-Z])/g, '$1 $2')
    .trim() || 'Unknown Gem';
}

function roadmapIsSupport(gem, idx, mainIdx) {
  if (typeof gem.is_support === 'boolean') return gem.is_support;
  const raw = String(gem.id || gem.skill_id || '');
  if (/SupportGem|Support$/i.test(raw)) return true;
  if (/SkillGem/i.test(raw) || (gem.skill_id && !gem.id)) return false;
  return idx !== mainIdx;
}

function roadmapKindClass(kind) {
  const k = String(kind || '').toLowerCase();
  if (k === 'swap') return 'kind-swap';
  if (k === 'spirit') return 'kind-spirit';
  if (k.includes('link')) return 'kind-link';
  if (k === 'rank') return 'kind-rank';
  return 'kind-skill';
}

function roadmapAttrDot(attr) {
  const clean = attr === 'str' || attr === 'dex' || attr === 'int' ? attr : 'neutral';
  return `<span class="gem-attr-dot attr-${clean}" aria-hidden="true"></span>`;
}

export function loadSavedRoadmapChecks(slug, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return {};
  try {
    const raw = storage.getItem(`${ROADMAP_STORAGE_PREFIX}${slug}`);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

export function saveRoadmapChecks(slug, overrides, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return;
  try {
    storage.setItem(`${ROADMAP_STORAGE_PREFIX}${slug}`, JSON.stringify(overrides || {}));
  } catch {}
}

export function isRoadmapStepChecked(step, overrides = {}) {
  if (!step) return false;
  if (overrides && Object.hasOwn(overrides, step.id)) {
    return Boolean(overrides[step.id]);
  }
  return Boolean(step.live_done);
}

export function resolveSkillRoadmap(overview) {
  if (overview?.skill_roadmap && Array.isArray(overview.skill_roadmap.acts)) {
    return overview.skill_roadmap;
  }
  const milestone = overview?.milestone || overview?.character?.current_milestone || 'endgame';
  const level = overview?.character?.current_level || overview?.spec?.character?.level || 1;
  const skills = Array.isArray(overview?.spec?.skills) ? overview.spec.skills : [];
  const rankOrder = [];
  const groupOptions = [];
  const steps = [];

  skills.forEach((grp, idx) => {
    const gNum = idx + 1;
    const gems = Array.isArray(grp.gems) ? grp.gems : [];
    const mainIdx = Math.max(0, Number(grp.main_active_skill || 1) - 1);
    const active = gems[mainIdx] || gems[0] || {};
    const activeName = roadmapShortName(active);
    const label = grp.label || activeName || `Group ${gNum}`;
    groupOptions.push({ group_index: gNum, label, active_name: activeName });
    if (grp.enabled === false) return;

    const supports = gems
      .filter((g, gi) => g.enabled !== false && gi !== mainIdx && roadmapIsSupport(g, gi, mainIdx))
      .map((g) => roadmapShortName(g));
    const roleLower = String(grp.role || '').toLowerCase();
    const isSpirit = /aura|herald|persistent|spirit/.test(roleLower);
    const park = /movement|travel|utility/.test(roleLower);
    const sets = Array.isArray(grp.sets) && grp.sets.length ? grp.sets : [1];
    const wsTag = sets.length < 3 ? `WS ${sets.join('+')}` : '';

    rankOrder.push({
      name: activeName,
      gem_id: String(active.id || active.skill_id || activeName),
      attr: 'neutral',
      is_spirit: isSpirit,
      park,
      note: park ? `Park @ L${active.level || 1}` : grp.full_dps ? 'Always max first' : 'Rank up',
      target_level: active.level || 1,
      group_index: gNum,
    });

    steps.push({
      id: `${milestone}:cut:${active.id || active.skill_id || gNum}`,
      kind: isSpirit ? 'Spirit' : 'Skill',
      attr: 'neutral',
      main: activeName,
      meta: wsTag,
      detail: supports.length
        ? `Link: ${supports.map((s, si) => `${si + 1}. ${s}`).join(' → ')}`
        : `Target L${active.level || 1}`,
      live_done: false,
      group_index: gNum,
    });
  });

  const label = MILESTONE_LABELS[milestone] || milestone;
  return {
    current_milestone: milestone,
    current_level: level,
    has_live_spec: Boolean(overview?.live_tree_diff),
    rank_order: rankOrder,
    jeweller_order: [],
    quality_order: rankOrder.filter((r) => !r.park).slice(0, 3).map((r) => r.name),
    group_options: groupOptions,
    acts: steps.length
      ? [
          {
            milestone,
            label,
            sub: `Lv ${level}`,
            level,
            max_gem_level: 20,
            max_support_gems: 5,
            is_current: true,
            steps,
          },
        ]
      : [],
  };
}

export function renderSkillRoadmapHtml(
  roadmap,
  {
    instanceId = 1,
    overrides = {},
    hideDone = false,
    selectedGroupIndex = 1,
    isOffline = false,
    loadingAction = null,
    supportsHas = true,
  } = {}
) {
  const rankOrder = Array.isArray(roadmap?.rank_order) ? roadmap.rank_order : [];
  const jewellerOrder = Array.isArray(roadmap?.jeweller_order) ? roadmap.jeweller_order : [];
  const qualityOrder = Array.isArray(roadmap?.quality_order) ? roadmap.quality_order : [];
  const groupOptions = Array.isArray(roadmap?.group_options) ? roadmap.group_options : [];
  const acts = Array.isArray(roadmap?.acts) ? roadmap.acts : [];
  const msLabel = MILESTONE_LABELS[roadmap?.current_milestone] || roadmap?.current_milestone || '';
  const levelTag = roadmap?.current_level ? `${msLabel} · Lv ${roadmap.current_level}` : msLabel;
  const hideCheckId = `roadmap-hide-${instanceId}`;
  const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';

  const nonParked = rankOrder.filter((r) => !r.park);
  const parked = rankOrder.filter((r) => r.park);
  const rankItemsHtml = [
    ...nonParked.map(
      (r, i) =>
        `<span class="roadmap-order-item">${i > 0 ? '<span class="roadmap-arrow" aria-hidden="true">→</span>' : ''}${roadmapAttrDot(r.attr)}<strong>${i + 1}. ${escapeHtml(r.name)}</strong></span>`
    ),
    ...parked.map(
      (r, i) =>
        `<span class="roadmap-order-item muted">${nonParked.length > 0 || i > 0 ? '<span class="roadmap-arrow" aria-hidden="true">·</span>' : ''}${roadmapAttrDot(r.attr)}<span>${escapeHtml(r.name)} (${escapeHtml(r.note)})</span></span>`
    ),
  ].join('');

  const secondRowParts = [];
  if (jewellerOrder.length) {
    secondRowParts.push(
      `<span><strong>Jeweller’s:</strong> ${jewellerOrder.map(escapeHtml).join(' → ')}</span>`
    );
  }
  if (qualityOrder.length) {
    secondRowParts.push(
      `<span><strong>Quality:</strong> ${qualityOrder.map(escapeHtml).join(' → ')}</span>`
    );
  }

  const summaryHtml =
    rankOrder.length || secondRowParts.length
      ? `
        <div class="roadmap-summary">
          ${rankOrder.length ? `<div class="roadmap-order-line"><span class="roadmap-order-label">Rank-Up Order:</span>${rankItemsHtml}</div>` : ''}
          ${secondRowParts.length ? `<div class="roadmap-order-sub">${secondRowParts.join('')}</div>` : ''}
        </div>
      `
      : '';

  let stepSeq = 0;
  let totalSteps = 0;
  let visibleStepsCount = 0;
  const actsHtml = acts
    .map((act) => {
      const steps = Array.isArray(act.steps) ? act.steps : [];
      totalSteps += steps.length;
      const rowsHtml = steps
        .map((step) => {
          const checked = isRoadmapStepChecked(step, overrides);
          if (hideDone && checked) return '';
          visibleStepsCount += 1;
          const inputId = `rm-step-${instanceId}-${++stepSeq}`;
          const detailId = step.detail ? `${inputId}-desc` : '';
          const fallbackClass = !supportsHas && checked ? ' is-checked' : '';
          return `
            <div class="roadmap-step${fallbackClass}" data-roadmap-step-row>
              <input type="checkbox" id="${inputId}" class="roadmap-step-check" data-roadmap-check="${escapeHtml(step.id)}" ${detailId ? `aria-describedby="${detailId}"` : ''} ${checked ? 'checked' : ''} />
              <div class="roadmap-step-content">
                <label class="roadmap-step-label" for="${inputId}">
                  <span class="roadmap-step-left">
                    <span class="roadmap-kind ${roadmapKindClass(step.kind)}">${escapeHtml(step.kind)}</span>
                    ${roadmapAttrDot(step.attr)}
                    <span class="roadmap-step-main">${escapeHtml(step.main)}</span>
                  </span>
                  ${step.meta ? `<span class="roadmap-step-meta mono">${escapeHtml(step.meta)}</span>` : ''}
                </label>
                ${step.detail ? `<div id="${detailId}" class="roadmap-step-detail">${escapeHtml(step.detail)}</div>` : ''}
              </div>
            </div>
          `;
        })
        .filter(Boolean)
        .join('');

      if (!rowsHtml) return '';
      return `
        <section class="roadmap-act${act.is_current ? ' is-current' : ''}">
          <div class="roadmap-act-head">
            <div class="inline-join">
              <h3 class="roadmap-act-title">${escapeHtml(act.label)}</h3>
              ${act.is_current ? `<span class="badge badge-good">You are here</span>` : ''}
            </div>
            <span class="roadmap-act-sub mono">${escapeHtml(act.sub || '')}</span>
          </div>
          <div class="roadmap-steps">${rowsHtml}</div>
        </section>
      `;
    })
    .filter(Boolean)
    .join('');

  const bodyHtml =
    totalSteps === 0
      ? `<div class="panel-muted">No skill groups configured in spec.</div>`
      : visibleStepsCount === 0
        ? `<div class="panel-muted">All ${totalSteps} roadmap steps checked off. Uncheck "Hide checked" to review them.</div>`
        : `<div class="roadmap-acts">${actsHtml}</div>`;

  return `
    <div class="card roadmap-card">
      <div class="card-header-row roadmap-head">
        <div class="inline-join">
          <h2 class="card-title">Skill Gem Roadmap</h2>
          ${levelTag ? `<span class="muted small-code mono">${escapeHtml(levelTag)}</span>` : ''}
        </div>
        <div class="inline-join">
          <label class="roadmap-hide-toggle" for="${hideCheckId}">
            <input type="checkbox" id="${hideCheckId}" class="roadmap-check" data-roadmap-hide-done ${hideDone ? 'checked' : ''} />
            <span>Hide checked</span>
          </label>
          ${groupOptions.length ? `
            <select class="select select-sm" data-support-group-select aria-label="Socket group for support ranking">
              ${groupOptions.map((opt) => `<option value="${opt.group_index}" ${opt.group_index === selectedGroupIndex ? 'selected' : ''}>#${opt.group_index} ${escapeHtml(opt.label)}</option>`).join('')}
            </select>
            <button type="button" class="btn btn-sm btn-primary" data-action="rank-supports" ${disabledAttr} ${loadingAction === 'supports' ? 'disabled' : ''}>
              ${loadingAction === 'supports' ? 'Ranking...' : 'Rank Supports'}
            </button>
          ` : ''}
        </div>
      </div>
      ${summaryHtml}
      ${bodyHtml}
    </div>
  `;
}
