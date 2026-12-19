import { cleanStatText, escapeHtml, formatVerdictBadge, resolveRovingIndex } from '../core.js';
import { onGameAssetsReady, resolveEntityIcon } from '../game_assets.js';
import { MILESTONE_LABELS, formatMilestoneFilterSummary, normalizeMilestone } from '../milestones.js';

const ENTITY_KINDS = ['', 'gem', 'support', 'unique', 'passive', 'ascendancy', 'mod', 'base'];

const SAVED_MECHANIC_CHIPS = [
  'bleed', 'poison', 'ignite', 'freeze', 'shock', 'electrocute', 'pin', 'critical',
  'armour-break', 'wither', 'exposure', 'remnant', 'minion', 'charm', 'weapon-set',
  'deflection', 'ward', 'glory', 'combo', 'shapeshift', 'mark', 'recoup', 'command',
];

export function mountExplorerPanel(container, {
  isOffline = false,
  onSearch,
  onSynergy,
  onFocusNode,
} = {}) {
  let subTab = 'search';
  let searchQuery = '';
  let searchKind = '';
  let searchResp = null;
  let synergyTerm = isOffline ? '' : 'bleed';
  let synergyAutoRan = false;
  let includeUnverified = false;
  let synergyResp = null;
  let loading = false;
  let errorMsg = null;
  let activeMilestone = 'endgame';
  let filterByAct = true;
  let querySeq = 0;

  onGameAssetsReady(() => {
    if ((searchResp || synergyResp) && !container?.hidden) render();
  });

  function renderEntityIconBadge(entity) {
    const icon = resolveEntityIcon(entity);
    if (!icon?.url) return '';
    return `<span class="entity-icon-wrap frame-${escapeHtml(icon.frame)}" aria-hidden="true"><img class="entity-icon-img" src="${escapeHtml(icon.url)}" alt="" loading="lazy" decoding="async" /></span>`;
  }

  function renderSearchResults() {
    if (loading && subTab === 'search') {
      return `<div class="panel-muted">Searching index for "${escapeHtml(searchQuery)}"...</div>`;
    }
    if (!searchResp) {
      return `<div class="panel-muted">Search PoE 2 gems, supports, uniques, mods, passives, and ascendancies.</div>`;
    }
    const hits = searchResp.hits || [];
    if (hits.length === 0) {
      return `<div class="panel-muted">No entities matched <code>${escapeHtml(searchResp.query || searchQuery)}</code>.</div>`;
    }
    return `
      <div class="explorer-results">
        ${hits
          .map((hit) => {
            const cov = formatVerdictBadge(hit.coverage_status || 'full');
            const isPassive = hit.kind === 'passive' && /^\d+$/.test(String(hit.id));
            return `
              <div class="entity-card">
                <div class="entity-head">
                  <div class="inline-join">
                    ${renderEntityIconBadge(hit)}
                    <span class="badge badge-neutral">${escapeHtml(hit.kind)}</span>
                    <strong>${escapeHtml(hit.name)}</strong>
                    ${hit.scope ? `<span class="muted">(${escapeHtml(hit.scope)})</span>` : ''}
                  </div>
                  <span class="badge badge-${cov.tone}">PoB2: ${cov.text}</span>
                </div>
                <div class="entity-id small-code muted">${escapeHtml(hit.id)}</div>
                ${(hit.tags || []).length ? `<div class="tag-row">${hit.tags.slice(0, 6).map((t) => `<span class="tag-chip">${escapeHtml(t)}</span>`).join('')}</div>` : ''}
                ${(hit.stats || []).length ? `<ul class="entity-stats">${hit.stats.slice(0, 5).map((s) => `<li>${escapeHtml(cleanStatText(s))}</li>`).join('')}</ul>` : ''}
                ${isPassive && onFocusNode ? `<div class="entity-actions"><button type="button" class="btn btn-xs" data-focus-node="${escapeHtml(hit.id)}">Locate on Tree</button></div>` : ''}
              </div>
            `;
          })
          .join('')}
      </div>
    `;
  }

  function renderSynergyResults() {
    if (loading && subTab === 'synergy') {
      return `<div class="panel-muted">Loading verified synergy pairings for "${escapeHtml(synergyTerm)}"...</div>`;
    }
    if (!synergyResp) {
      return `<div class="panel-muted">Pick a mechanic chip or type a keyword to find verified enabler + payoff pairings.</div>`;
    }
    const pairs = synergyResp.pairs || [];
    const excluded = synergyResp.filtered_unverified?.total_filtered || 0;
    const summaryBar = `
      <div class="synergy-meta-bar">
        <span>Showing <strong>${pairs.length}</strong> ${pairs.length === 1 ? 'pair' : 'pairs'} (${synergyResp.verified_returned ?? pairs.length} verified)</span>
        ${excluded > 0 ? `<span class="muted">${excluded} unverified hidden</span>` : ''}
      </div>
    `;
    if (pairs.length === 0) {
      return `${summaryBar}<div class="panel-muted">No synergy pairs found for "${escapeHtml(synergyTerm)}". Try enabling "Include Unverified" or a broader mechanic term.</div>`;
    }
    return `
      ${summaryBar}
      <div class="explorer-results">
        ${pairs
          .map((pair) => {
            const en = pair.enabler || {};
            const py = pair.payoff || {};
            return `
              <div class="synergy-card">
                <div class="synergy-head">
                  <div>
                    <span class="badge badge-accent">#${pair.rank}</span>
                    <span class="badge badge-${pair.verified ? 'good' : 'warn'}">${pair.verified ? 'VERIFIED' : 'UNVERIFIED'}</span>
                    <span class="muted mono">score ${Number(pair.score || 0).toFixed(1)}</span>
                  </div>
                  ${pair.direct_support_compatible ? `<span class="badge badge-cyan">Direct Support Match</span>` : ''}
                </div>
                <div class="synergy-pair-row">
                  <div class="pair-side">
                    <div class="pair-role">ENABLER · ${escapeHtml(en.kind || '')}</div>
                    <div class="inline-join">${renderEntityIconBadge(en)}<strong>${escapeHtml(en.name || '')}</strong></div>
                    ${(en.matched_lines || []).slice(0, 2).map((l) => `<div class="small-code muted">${escapeHtml(cleanStatText(l))}</div>`).join('')}
                  </div>
                  <div class="pair-arrow" aria-hidden="true">→</div>
                  <div class="pair-side">
                    <div class="pair-role">PAYOFF · ${escapeHtml(py.kind || '')}</div>
                    <div class="inline-join">${renderEntityIconBadge(py)}<strong>${escapeHtml(py.name || '')}</strong></div>
                    ${(py.matched_lines || []).slice(0, 2).map((l) => `<div class="small-code muted">${escapeHtml(cleanStatText(l))}</div>`).join('')}
                  </div>
                </div>
                ${(pair.shared_tags || []).length ? `<div class="tag-row">${pair.shared_tags.map((t) => `<span class="tag-chip">${escapeHtml(t)}</span>`).join('')}</div>` : ''}
                ${pair.rationale ? `<div class="synergy-rationale">${escapeHtml(pair.rationale)}</div>` : ''}
                ${pair.coverage_warning ? `<div class="tone-warn small-code">${escapeHtml(pair.coverage_warning)}</div>` : ''}
              </div>
            `;
          })
          .join('')}
      </div>
    `;
  }

  function render() {
    const offlineBanner = isOffline
      ? `<div class="alert alert-warn">Offline Snapshot mode: Live index search &amp; synergy queries require a running <code>poe2lab ui</code> server. Use the tree search bar to filter loaded passives.</div>`
      : '';

    const disabledAttr = isOffline ? 'disabled' : '';
    const activeChipTerm = !isOffline && (synergyResp || loading) ? synergyTerm : '';
    const msLabel = MILESTONE_LABELS[activeMilestone] || activeMilestone;
    const actSummary = formatMilestoneFilterSummary(activeMilestone);
    const actFilterBarHtml = `
      <div class="filter-bar-row" data-explorer-act-filter>
        <label class="checkbox-inline">
          <input type="checkbox" data-exp-act-toggle ${filterByAct ? 'checked' : ''} ${disabledAttr} />
          <span>Filter to <strong>${escapeHtml(msLabel)}</strong></span>
        </label>
        <span class="muted small-code mono">${escapeHtml(filterByAct ? actSummary : 'Showing all acts & endgame')}</span>
      </div>
    `;

    container.innerHTML = `
      <div class="panel-stack">
        ${offlineBanner}
        ${errorMsg ? `<div class="alert alert-bad" role="alert">${escapeHtml(errorMsg)}</div>` : ''}

        <div class="segmented segmented-wide" role="tablist" focusgroup="tablist nomemory" aria-label="Explorer Views" data-exp-tablist>
          <button type="button" id="exp-tab-search" class="seg-btn ${subTab === 'search' ? 'active' : ''}" data-exp-tab="search" role="tab" aria-selected="${subTab === 'search'}" tabindex="${subTab === 'search' ? '0' : '-1'}"${subTab === 'search' ? ' focusgroupstart' : ''}>Index Search</button>
          <button type="button" id="exp-tab-synergy" class="seg-btn ${subTab === 'synergy' ? 'active' : ''}" data-exp-tab="synergy" role="tab" aria-selected="${subTab === 'synergy'}" tabindex="${subTab === 'synergy' ? '0' : '-1'}"${subTab === 'synergy' ? ' focusgroupstart' : ''}>Synergy Explorer</button>
        </div>

        ${actFilterBarHtml}

        ${
          subTab === 'search'
            ? `
          <div class="card" role="tabpanel" aria-labelledby="exp-tab-search">
            <form class="explorer-form" data-search-form>
              <div class="inline-join">
                <input type="search" name="q" class="input input-sm" value="${escapeHtml(searchQuery)}" placeholder="Search gems, uniques, notables..." aria-label="Search PoE 2 index" ${disabledAttr} />
                <select name="kind" class="select select-sm" ${disabledAttr} aria-label="Filter entity kind">
                  ${ENTITY_KINDS.map((k) => `<option value="${k}" ${k === searchKind ? 'selected' : ''}>${k ? k : 'All kinds'}</option>`).join('')}
                </select>
                <button type="submit" class="btn btn-sm btn-primary" ${disabledAttr} ${loading ? 'disabled' : ''}>${loading ? '...' : 'Search'}</button>
              </div>
            </form>
            ${renderSearchResults()}
          </div>
        `
            : `
          <div class="card" role="tabpanel" aria-labelledby="exp-tab-synergy">
            <form class="explorer-form" data-synergy-form>
              <div class="inline-join">
                <input type="search" name="mechanic" class="input input-sm" value="${escapeHtml(synergyTerm)}" placeholder="Mechanic (bleed, poison, remnant...)" aria-label="Synergy mechanic keyword" ${disabledAttr} />
                <button type="submit" class="btn btn-sm btn-primary" ${disabledAttr} ${loading ? 'disabled' : ''}>${loading ? '...' : 'Query'}</button>
              </div>
              <label class="checkbox-inline">
                <input type="checkbox" name="include_unverified" ${includeUnverified ? 'checked' : ''} ${disabledAttr} />
                <span>Include unverified / partial PoB2 mechanics</span>
              </label>
            </form>
            <div class="chip-wrap">
              ${SAVED_MECHANIC_CHIPS.map((m) => `<button type="button" class="chip-btn ${activeChipTerm === m ? 'active' : ''}" data-mech-chip="${m}" ${disabledAttr}>${escapeHtml(m)}</button>`).join('')}
            </div>
            ${renderSynergyResults()}
          </div>
        `
        }
      </div>
    `;

    const expTablist = container.querySelector('[data-exp-tablist]');
    const expTabBtns = Array.from(container.querySelectorAll('[data-exp-tab]'));
    expTabBtns.forEach((btn) => {
      btn.addEventListener('click', () => {
        const nextTab = btn.dataset.expTab;
        subTab = nextTab;
        errorMsg = null;
        if (nextTab === 'synergy' && !isOffline && onSynergy && !synergyAutoRan && !synergyResp) {
          synergyAutoRan = true;
          synergyTerm = synergyTerm || 'bleed';
          runSynergyQuery();
          return;
        }
        render();
      });
    });
    if (expTablist && !('focusGroup' in HTMLElement.prototype)) {
      expTablist.addEventListener('keydown', (e) => {
        const idx = expTabBtns.indexOf(document.activeElement);
        if (idx < 0) return;
        const rtl = getComputedStyle(expTablist).direction === 'rtl';
        const next = resolveRovingIndex(idx, expTabBtns.length, e.key, { rtl, wrap: true });
        if (next < 0) return;
        e.preventDefault();
        expTabBtns.forEach((b, i) => { b.tabIndex = i === next ? 0 : -1; });
        expTabBtns[next].focus();
      });
    }

    const actToggle = container.querySelector('[data-exp-act-toggle]');
    actToggle?.addEventListener('change', () => {
      filterByAct = Boolean(actToggle.checked);
      refreshActiveQuery();
    });

    const searchForm = container.querySelector('[data-search-form]');
    searchForm?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onSearch) return;
      const fd = new FormData(searchForm);
      searchQuery = String(fd.get('q') || '').trim();
      searchKind = String(fd.get('kind') || '');
      if (!searchQuery) return;
      await runSearchQuery();
    });

    const synForm = container.querySelector('[data-synergy-form]');
    synForm?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onSynergy) return;
      const fd = new FormData(synForm);
      synergyTerm = String(fd.get('mechanic') || '').trim();
      includeUnverified = Boolean(fd.get('include_unverified'));
      if (!synergyTerm) return;
      synergyAutoRan = true;
      await runSynergyQuery();
    });

    container.querySelectorAll('[data-mech-chip]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        if (isOffline || !onSynergy) return;
        synergyTerm = btn.dataset.mechChip;
        synergyAutoRan = true;
        await runSynergyQuery();
      });
    });

    container.querySelectorAll('[data-focus-node]').forEach((btn) => {
      btn.addEventListener('click', () => {
        if (onFocusNode) onFocusNode(Number(btn.dataset.focusNode));
      });
    });
  }

  async function runSearchQuery() {
    if (isOffline || !onSearch || !searchQuery) { render(); return; }
    const seq = ++querySeq;
    loading = true;
    errorMsg = null;
    render();
    try {
      const resp = await onSearch({ q: searchQuery, kind: searchKind, limit: 20, milestone: filterByAct ? activeMilestone : '' });
      if (seq !== querySeq) return;
      searchResp = resp;
    } catch (err) {
      if (seq !== querySeq) return;
      errorMsg = err.message || 'Search failed';
    } finally {
      if (seq === querySeq) { loading = false; render(); }
    }
  }

  async function runSynergyQuery() {
    if (isOffline || !onSynergy || !synergyTerm) { render(); return; }
    const seq = ++querySeq;
    loading = true;
    errorMsg = null;
    render();
    try {
      const resp = await onSynergy({
        mechanic: synergyTerm,
        include_unverified: includeUnverified,
        limit: 20,
        milestone: filterByAct ? activeMilestone : '',
      });
      if (seq !== querySeq) return;
      synergyResp = resp;
    } catch (err) {
      if (seq !== querySeq) return;
      errorMsg = err.message || 'Synergy query failed';
    } finally {
      if (seq === querySeq) { loading = false; render(); }
    }
  }

  function refreshActiveQuery() {
    if (subTab === 'search' && searchQuery && searchResp) runSearchQuery();
    else if (subTab === 'synergy' && synergyTerm && synergyResp) runSynergyQuery();
    else render();
  }

  render();
  return {
    render,
    setMilestone(milestone) {
      const next = normalizeMilestone(milestone, activeMilestone);
      if (next === activeMilestone) return;
      activeMilestone = next;
      if (filterByAct) refreshActiveQuery();
      else render();
    },
  };
}
