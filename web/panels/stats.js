/**
 * Stats & 6-Pass Guardrail Audit Inspector Panel.
 */

import {
  escapeHtml,
  formatCompactNumber,
  formatInteger,
  isInfiniteValue,
  resolveRovingIndex,
} from '../core.js';
import { MILESTONE_LABELS, getFallbackFloors } from '../milestones.js';
import { renderAuditCard, renderAuditFixesHtml } from './stats_audit.js';

let statsPanelInstanceSeq = 0;

export function formatMaxHitRatioMeta(entry) {
  const ratio = Number(entry?.max_hit_to_enemy_damage_ratio);
  if (!Number.isFinite(ratio) || ratio <= 0) return { label: '', title: '' };
  const dmg = entry?.damage_type ? String(entry.damage_type) : 'enemy';
  const enemyDmg = Number(entry?.enemy_damage);
  const ratioText = `${ratio.toFixed(2)}×`;
  const title =
    Number.isFinite(enemyDmg) && enemyDmg > 0
      ? `Max Hit is ${ratioText} the benchmark ${dmg} enemy hit (${formatInteger(enemyDmg)} dmg)`
      : `Ratio of build Max Hit to benchmark ${dmg} enemy hit damage`;
  return { label: `${ratioText} vs hit`, title };
}

function renderBarRow(label, current, floor, ratioMeta = null, passedOverride = null, isImmune = false) {
  const fl = Number(floor || 0);
  if (isImmune || isInfiniteValue(current)) {
    return `
      <div class="bar-row">
        <div class="bar-head">
          <span class="bar-label">${escapeHtml(label)}</span>
          <span class="bar-values mono">
            <strong class="tone-good">IMMUNE (CI)</strong>
            <span class="badge badge-good">CI</span>
          </span>
        </div>
        <div class="bar-track"><div class="bar-fill tone-good" style="width:100.0%"></div></div>
      </div>
    `;
  }
  const val = Number(current || 0);
  const ratio = fl > 0 ? Math.min(100, (val / fl) * 100) : 100;
  const passed = passedOverride !== null ? passedOverride : val >= fl;
  const statusTone = passed ? 'good' : val >= fl * 0.8 ? 'warn' : 'bad';
  const ratioLabel = typeof ratioMeta === 'string' ? ratioMeta : ratioMeta?.label || '';
  const ratioTitle = typeof ratioMeta === 'object' && ratioMeta?.title ? ` title="${escapeHtml(ratioMeta.title)}"` : '';
  return `
    <div class="bar-row">
      <div class="bar-head">
        <span class="bar-label">${escapeHtml(label)}</span>
        <span class="bar-values mono">
          <strong class="tone-${statusTone}">${formatInteger(val)}</strong>
          <span class="muted">/ ${formatInteger(fl)}</span>
          ${ratioLabel ? `<span class="ratio-tag"${ratioTitle}>${escapeHtml(ratioLabel)}</span>` : ''}
        </span>
      </div>
      <div class="bar-track"><div class="bar-fill tone-${statusTone}" style="width:${ratio.toFixed(1)}%"></div></div>
    </div>
  `;
}

export function mountStatsPanel(container) {
  const instanceId = ++statsPanelInstanceSeq;
  let activePassKey = null;
  let auditOpen = false;
  let lastScopeKey = null;

  function syncActivePass() {
    if (typeof container?.querySelectorAll !== 'function') return;
    container.querySelectorAll('[data-audit-pass]').forEach((chip) => {
      const open = chip.getAttribute('aria-disabled') !== 'true' && chip.dataset?.auditPass === activePassKey;
      chip.setAttribute('aria-expanded', String(open));
    });
    container.querySelectorAll('[data-audit-panel]').forEach((panel) => {
      if (panel.dataset?.auditPanel === activePassKey) {
        panel.hidden = false;
        panel.removeAttribute('hidden');
      } else {
        panel.hidden = 'until-found';
      }
    });
  }

  function setActivePass(nextKey, focusChipKey = null) {
    activePassKey = nextKey;
    syncActivePass();
    if (focusChipKey && typeof container?.querySelector === 'function') {
      container.querySelector(`[data-audit-pass="${focusChipKey}"]`)?.focus?.();
    }
  }

  if (typeof container?.addEventListener === 'function') {
    container.addEventListener('click', (e) => {
      const closeBtn = e.target?.closest?.('[data-audit-detail-close]');
      if (closeBtn) {
        setActivePass(null, closeBtn.dataset?.auditDetailClose || activePassKey);
        return;
      }
      const chip = e.target?.closest?.('[data-audit-pass]');
      if (!chip || chip.getAttribute('aria-disabled') === 'true') return;
      const key = chip.dataset?.auditPass;
      if (key) setActivePass(activePassKey === key ? null : key);
    });

    container.addEventListener('keydown', (e) => {
      const chip = e.target?.closest?.('[data-audit-pass]');
      const bar = chip?.closest?.('[data-audit-chip-bar]');
      if (chip && bar && typeof bar.querySelectorAll === 'function') {
        const chips = Array.from(bar.querySelectorAll('[data-audit-pass]'));
        const idx = chips.indexOf(chip);
        const rtl = typeof getComputedStyle === 'function' ? getComputedStyle(bar).direction === 'rtl' : false;
        const next = idx >= 0 ? resolveRovingIndex(idx, chips.length, e.key, { rtl, wrap: true }) : -1;
        if (next >= 0) {
          e.preventDefault();
          chips[next].focus?.();
          return;
        }
      }
      if (e.key === 'Escape' && activePassKey && e.target?.closest?.('[data-audit-card]')) {
        e.preventDefault();
        setActivePass(null, activePassKey);
      }
    });

    container.addEventListener(
      'toggle',
      (e) => {
        if (e.target?.matches?.('[data-audit-drawer]')) auditOpen = e.target.open;
      },
      true
    );

    container.addEventListener('beforematch', (e) => {
      const key = e.target?.closest?.('[data-audit-panel]')?.dataset?.auditPanel;
      if (key) setActivePass(key);
    });
  }

  function render(overview) {
    if (!overview) {
      activePassKey = null;
      lastScopeKey = null;
      container.innerHTML = `<div class="panel-empty">Select or create a character to inspect stats and guardrail passes.</div>`;
      return;
    }

    const h = overview.eval?.headline || {};
    const audit = overview.audit || null;
    const profile = overview.character?.guardrail_profile || audit?.profile || 'balanced';
    const milestone = audit?.milestone || overview.character?.current_milestone || 'endgame';
    const scopeKey = `${overview.character?.slug || ''}|${milestone}`;
    if (scopeKey !== lastScopeKey) {
      activePassKey = null;
      lastScopeKey = scopeKey;
    }
    if (!audit || audit.tree_legality?.legal === false) activePassKey = null;

    const floors = getFallbackFloors(profile, milestone);
    const warnings = overview.eval?.warnings || [];
    const pass4 = audit?.pass4_survivability || null;
    const isCiBuild = Boolean(
      pass4?.chaos_inoculation || (h.chaos_max_hit == null && Number(h.life) <= 1 && Number(h.energy_shield) > 0)
    );
    const maxHitList = pass4?.max_hits?.length
      ? pass4.max_hits
      : [
          { damage_type: 'physical', max_hit: h.phys_max_hit, floor: floors.phys, passed: h.phys_max_hit >= floors.phys },
          { damage_type: 'fire', max_hit: h.fire_max_hit, floor: floors.elem, passed: h.fire_max_hit >= floors.elem },
          { damage_type: 'cold', max_hit: h.cold_max_hit, floor: floors.elem, passed: h.cold_max_hit >= floors.elem },
          { damage_type: 'lightning', max_hit: h.lightning_max_hit, floor: floors.elem, passed: h.lightning_max_hit >= floors.elem },
          { damage_type: 'chaos', max_hit: isCiBuild ? Infinity : h.chaos_max_hit, floor: floors.chaos, passed: isCiBuild || h.chaos_max_hit >= floors.chaos },
        ];
    const resistList = pass4?.resists?.length
      ? pass4.resists
      : ['fire', 'cold', 'lightning', 'chaos'].map((dt) => {
          const val = Number(h[`${dt}_res`] || 0);
          const floor = dt === 'chaos' ? floors.chaos_res : floors.elem_res;
          const overcap = Math.max(0, val - 75);
          const passed = (dt === 'chaos' && isCiBuild) || (val >= floor && (dt === 'chaos' || overcap >= floors.overcap));
          return { damage_type: dt, resist: val, overcap, floor, passed };
        });

    const engineUnverifiedBanner = audit?.engine_unverified
      ? `<div class="alert alert-bad"><strong>ENGINE UNVERIFIED:</strong> Core mechanics hit unparsed/unsupported PoB2 lines or engine limits. Do not rely on rankings for this build.</div>`
      : '';
    const coverageWarningsHtml = warnings.length
      ? `<div class="alert alert-warn"><strong>PoB2 Warnings (${warnings.length}):</strong><ul>${warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul></div>`
      : '';

    const msLabel = MILESTONE_LABELS[milestone] || milestone;
    const splitLevel = overview.spec?.character?.level || overview.character?.current_level || 1;
    const splitBannerHtml = `<div class="split-context-bar" data-stats-split-context><div class="inline-join"><strong>${escapeHtml(msLabel)}</strong><span class="muted mono">Lv ${formatInteger(splitLevel)}</span></div><span class="muted" title="Guardrail profile">${escapeHtml(profile[0].toUpperCase() + profile.slice(1))} guardrails</span></div>`;

    const fullDps = formatCompactNumber(h.full_dps);
    const combinedDps = formatCompactNumber(h.combined_dps);

    container.innerHTML = `
      <div class="panel-stack">
        ${splitBannerHtml}
        ${engineUnverifiedBanner}
        ${renderAuditFixesHtml(audit)}
        ${coverageWarningsHtml}
        <div class="headline-grid">
          <div class="stat-card stat-gold"><div class="stat-label">Full DPS</div><div class="stat-value mono">${fullDps}</div><div class="stat-sub mono">${combinedDps === fullDps ? '' : `Combined ${combinedDps} · `}Crit ${Number(h.crit_chance || 0).toFixed(1)}% / ${Number(h.crit_multi || 0).toFixed(0)}%</div></div>
          <div class="stat-card stat-cyan"><div class="stat-label">Total EHP</div><div class="stat-value mono">${formatCompactNumber(h.total_ehp)}</div></div>
          <div class="stat-card stat-crimson"><div class="stat-label">Life</div><div class="stat-value mono">${formatInteger(h.life)}</div><div class="stat-sub mono">+${Number(h.life_regen || 0).toFixed(0)}/s regen</div></div>
          <div class="stat-card stat-sky"><div class="stat-label">Energy Shield</div><div class="stat-value mono">${formatInteger(h.energy_shield)}</div><div class="stat-sub mono">Mana ${formatInteger(h.mana)} (+${Number(h.mana_regen || 0).toFixed(0)}/s)</div></div>
        </div>
        <div class="card">
          <h2 class="card-title">Max Hit vs Minimum</h2>
          <div class="bars-stack">${maxHitList.map((m) => renderBarRow(m.damage_type[0].toUpperCase() + m.damage_type.slice(1), m.max_hit, m.floor, formatMaxHitRatioMeta(m), m.passed, m.damage_type === 'chaos' && (isCiBuild || isInfiniteValue(m.max_hit)))).join('')}</div>
        </div>
        <div class="card">
          <h2 class="card-title">Resistances &amp; Resources</h2>
          <div class="resist-grid">${resistList.map((r) => {
            const overcap = Math.round(r.overcap ?? 0);
            const belowFloor = Math.round(r.resist) < Math.round(r.floor);
            const note = belowFloor ? `needs ${Math.round(r.floor)}%` : !r.passed ? `+${overcap}/${floors.overcap}% over` : overcap > 0 ? `+${overcap}% over` : '';
            return `<div class="resist-chip tone-${r.passed ? 'good' : 'bad'}"><span class="res-name">${escapeHtml(r.damage_type.toUpperCase())}</span><strong class="mono">${Math.round(r.resist ?? 0)}%</strong>${note ? `<span class="res-over mono">${note}</span>` : ''}</div>`;
          }).join('')}</div>
          <div class="gauges-row mono">
            <div class="gauge-pill ${(h.spirit_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}"><span>Spirit Free</span><strong>${formatInteger(h.spirit_unreserved)}</strong></div>
            <div class="gauge-pill ${(h.mana_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}"><span>Mana Free</span><strong>${formatInteger(h.mana_unreserved)}</strong></div>
            <div class="gauge-pill"><span>Attributes (S/D/I)</span><strong>${formatInteger(h.str)} / ${formatInteger(h.dex)} / ${formatInteger(h.int)}</strong></div>
          </div>
        </div>
        ${renderAuditCard(audit, instanceId, activePassKey, auditOpen)}
      </div>
    `;
  }

  return { render };
}
