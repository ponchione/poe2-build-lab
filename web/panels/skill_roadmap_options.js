import { escapeHtml } from '../core.js';
import { renderGemIconHtml } from '../game_assets.js';

function roadmapOptionCatClass(category) {
  const k = String(category || '').toLowerCase();
  if (k === 'spirit') return 'opt-cat-spirit';
  if (k === 'combo') return 'opt-cat-combo';
  if (k === 'utility') return 'opt-cat-utility';
  if (k === 'empower') return 'opt-cat-empower';
  if (k === 'curse' || k === 'mark') return 'opt-cat-curse';
  return 'opt-cat-default';
}

function renderRoadmapOptionCardHtml(opt, { isOffline = false, loadingGemId = null } = {}) {
  const tierMeta = opt.is_spirit
    ? `Spirit T${opt.tier}${opt.spirit_cost > 0 ? ` · ${opt.spirit_cost} Spirit` : ''}`
    : `Skill T${opt.tier}`;
  const covClass = opt.pob_verified ? 'opt-cov-verified' : 'opt-cov-partial';
  const covLabel = opt.pob_verified
    ? 'PoB2 Verified'
    : `Partial PoB2 (${opt.unparsed_count || 1} unparsed)`;
  const iconHtml = renderGemIconHtml(
    { id: opt.gem_id || '', name: opt.name || '' },
    { isSupport: false, attr: opt.attr || 'neutral', size: 'sm' }
  );
  const isBusy = Boolean(loadingGemId && loadingGemId === opt.gem_id);
  const btnDisabled = isOffline
    ? 'disabled title="Disabled in Offline Snapshot mode"'
    : loadingGemId
      ? 'disabled'
      : '';
  return `
    <article class="roadmap-option-card">
      <header class="roadmap-option-head">
        <span class="roadmap-option-title">
          ${iconHtml}
          <span class="roadmap-option-name">${escapeHtml(opt.name)}</span>
          <span class="roadmap-option-cat ${roadmapOptionCatClass(opt.category)}">${escapeHtml(opt.category)}</span>
          ${opt.live_equipped ? `<span class="badge badge-good">Equipped</span>` : ''}
        </span>
        <span class="roadmap-option-tier mono">${escapeHtml(tierMeta)}</span>
      </header>
      <p class="roadmap-option-why">
        <strong>${escapeHtml(opt.why)}</strong>${opt.description ? ` — ${escapeHtml(opt.description)}` : ''}
      </p>
      <footer class="roadmap-option-foot">
        <span class="roadmap-option-foot-meta">
          <span class="roadmap-option-req mono">${escapeHtml(opt.req_label || '')}</span>
          <span class="roadmap-option-cov ${covClass}">${escapeHtml(covLabel)}</span>
        </span>
        <button type="button" class="btn btn-xs roadmap-opt-rank-btn" data-action="rank-optional-supports" data-opt-gem-id="${escapeHtml(opt.gem_id || '')}" data-opt-gem-name="${escapeHtml(opt.name || '')}" data-opt-unparsed="${Number(opt.unparsed_count || 0)}" aria-label="Rank supports for ${escapeHtml(opt.name || 'optional skill')}" ${btnDisabled}>
          ${isBusy ? 'Ranking...' : 'Rank Supports'}
        </button>
      </footer>
    </article>
  `;
}

export function renderSkillRoadmapOptionsHtml(
  optionalActs,
  {
    activeMilestone = 'endgame',
    msLabel = '',
    showAllActs = false,
    optionsOpen = false,
    isOffline = false,
    loadingGemId = null,
  } = {}
) {
  const all = Array.isArray(optionalActs)
    ? optionalActs.filter((a) => Array.isArray(a?.options) && a.options.length > 0)
    : [];
  if (!all.length) return '';

  const scoped = showAllActs
    ? all.filter((a) => !a.from_earlier)
    : all.filter((a) => a.milestone === activeMilestone);
  const visible = scoped.length ? scoped : showAllActs ? all : [];
  if (!visible.length) return '';

  const totalOptions = visible.reduce((sum, a) => sum + a.options.length, 0);
  const flatPreview = visible
    .flatMap((a) => a.options.map((o) => o.name))
    .slice(0, 4);
  const previewText = flatPreview.length
    ? `${flatPreview.join(', ')}${totalOptions > flatPreview.length ? '…' : ''}`
    : '';
  const scopeTitle = showAllActs
    ? 'Optional skills by act'
    : `Optional skills in ${msLabel || visible[0].label}`;
  const scopeSub = !showAllActs && visible[0].sub ? ` · ${visible[0].sub}` : '';

  const cardOpts = { isOffline, loadingGemId };
  const bodyHtml = showAllActs
    ? visible
        .map(
          (act) => `
            <section class="roadmap-options-act">
              <div class="roadmap-options-act-head">
                <h3 class="roadmap-options-act-title">${escapeHtml(act.label)}</h3>
                <span class="roadmap-act-sub mono">${escapeHtml(act.sub || '')}</span>
              </div>
              <div class="roadmap-options-grid">
                ${act.options.map((opt) => renderRoadmapOptionCardHtml(opt, cardOpts)).join('')}
              </div>
            </section>
          `
        )
        .join('')
    : `
        <div class="roadmap-options-grid">
          ${visible[0].options.map((opt) => renderRoadmapOptionCardHtml(opt, cardOpts)).join('')}
        </div>
      `;

  return `
    <details class="roadmap-options-drawer" data-roadmap-options-drawer${optionsOpen ? ' open' : ''}>
      <summary class="roadmap-options-summary">
        <span class="roadmap-options-summary-main">
          <span class="roadmap-options-label">${escapeHtml(scopeTitle)}${escapeHtml(scopeSub)}</span>
          <span class="roadmap-options-count mono">${totalOptions} ${totalOptions === 1 ? 'option' : 'options'}</span>
        </span>
        ${previewText ? `<span class="roadmap-options-preview muted">${escapeHtml(previewText)}</span>` : ''}
      </summary>
      <div class="roadmap-options-body">
        <p class="roadmap-options-hint muted">In case you want extra utility, combos, or Spirit alternatives while leveling — your core baseline above stays untouched unless added to spec.toml.</p>
        ${bodyHtml}
      </div>
    </details>
  `;
}

export function wireSupportRankControls(container, {
  getSelectedGroupIndex,
  getSelectedStatSet,
  setSelectedStatSet,
  getSelectedReplaceGemIndex,
  getSupportTarget,
  onKeepOptionsOpen,
  runSupportRankRequest,
}) {
  container.querySelector('[data-action="rank-supports"]')?.addEventListener('click', () => {
    const groupIndex = getSelectedGroupIndex();
    const replaceGemIndex = getSelectedReplaceGemIndex();
    const statSet = getSelectedStatSet();
    const req = { group_index: groupIndex, top: 15 };
    if (replaceGemIndex) req.replace_gem_index = replaceGemIndex;
    if (statSet) req.stat_set = statSet;
    runSupportRankRequest(req, { optional: false, group_index: groupIndex, replace_gem_index: replaceGemIndex });
  });

  container.querySelectorAll('[data-action="rank-optional-supports"]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const gemId = btn.dataset.optGemId || '';
      if (!gemId) return;
      onKeepOptionsOpen?.();
      runSupportRankRequest(
        { gem_id: gemId, top: 15 },
        { optional: true, gem_id: gemId, name: btn.dataset.optGemName || '', unparsed_count: Number(btn.dataset.optUnparsed || 0) }
      );
    });
  });

  container.querySelectorAll('[data-report-stat-set]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const nextSet = Number(btn.dataset.reportStatSet || 0);
      const target = getSupportTarget();
      if (!nextSet || !target) return;
      if (target.optional) {
        runSupportRankRequest({ gem_id: target.gem_id, stat_set: nextSet, top: 15 }, target);
        return;
      }
      setSelectedStatSet(nextSet);
      const req = { group_index: target.group_index || getSelectedGroupIndex(), stat_set: nextSet, top: 15 };
      if (target.replace_gem_index) req.replace_gem_index = target.replace_gem_index;
      runSupportRankRequest(req, target);
    });
  });
}
