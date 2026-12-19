/**
 * Stats & 6-Pass Guardrail Audit Inspector Panel.
 */

import {
  escapeHtml,
  formatCompactNumber,
  formatInteger,
  formatSkillRole,
  isInfiniteValue,
  resolveRovingIndex,
} from '../core.js';
import { MILESTONE_LABELS, formatMilestoneSourceBadge, getFallbackFloors } from '../milestones.js';

let statsPanelInstanceSeq = 0;

export function formatCountLabel(count, singular, plural = `${singular}s`) {
  const n = Number(count || 0);
  return `${n} ${n === 1 ? singular : plural}`;
}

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

function formatCoverageLine(entry) {
  if (typeof entry === 'string') return entry;
  if (!entry || typeof entry !== 'object') return '';
  const base = entry.line || entry.stat || '';
  return base && entry.extra ? `${base} (extra: ${entry.extra})` : base;
}

function formatCoverageIssues(item) {
  return [
    ...(item.unparsed_lines || item.unparsed || []),
    ...(item.partial_lines || item.partial || []),
    ...(item.unsupported_lines || []),
  ]
    .map(formatCoverageLine)
    .filter(Boolean)
    .join(', ');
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

function renderFindingsList(findings, heading = '') {
  if (!findings.length) return '';
  const items = findings
    .map((f) => {
      const tone = f.severity === 'error' ? 'bad' : f.severity === 'warning' ? 'warn' : 'neutral';
      return `<li class="finding-item"><span class="badge badge-${tone}">${escapeHtml(f.severity)}</span> <code>${escapeHtml(f.code)}</code> ${escapeHtml(f.message)}</li>`;
    })
    .join('');
  return `${heading ? `<h3 class="subhead">${escapeHtml(heading)}</h3>` : ''}<ul class="findings-list">${items}</ul>`;
}

function buildAuditPassEntries(audit, treeLegalityFailed) {
  const p1 = audit.pass1_coverage;
  const p2 = audit.pass2_config;
  const p3 = audit.pass3_starter_gear;
  const p4 = audit.pass4_survivability;
  const p5 = audit.pass5_resources;
  const p6 = audit.pass6_playability;

  const rawDefs = [
    {
      num: 1,
      title: 'Pass 1 · Model Coverage',
      data: p1,
      summary: p1 ? `${formatCountLabel(p1.total_passives, 'passive')} · ${formatCountLabel(p1.total_items, 'item')} · ${formatCountLabel(p1.total_gems, 'gem')}` : '',
      extraBadge: p1?.engine_unverified ? `<span class="badge badge-bad">UNVERIFIED</span>` : '',
      detailsHtml: p1
        ? `${p1.core_mechanics?.length ? `<div class="ailment-grid">${p1.core_mechanics.map((m) => `<div class="ailment-chip ${m.verified ? 'ok' : 'fail'}"><strong>${escapeHtml(m.name || m.id)}</strong><span>${escapeHtml(m.status || (m.verified ? 'Verified' : 'Unverified'))}</span></div>`).join('')}</div>` : ''}${p1.passive_issues?.length ? `<h3 class="subhead">Passive Coverage Issues (${p1.passive_issues.length})</h3><ul class="compact-list">${p1.passive_issues.map((x) => `<li>${escapeHtml(x.name || `#${x.node_id}`)}: ${escapeHtml(formatCoverageIssues(x))}</li>`).join('')}</ul>` : '<div class="panel-muted">All allocated passives parsed cleanly.</div>'}${p1.item_issues?.length ? `<h3 class="subhead">Item Coverage Issues (${p1.item_issues.length})</h3><ul class="compact-list">${p1.item_issues.map((x) => `<li>${escapeHtml(x.slot || x.name)}: ${escapeHtml(formatCoverageIssues(x))}</li>`).join('')}</ul>` : ''}${p1.gem_issues?.length ? `<h3 class="subhead">Gem Coverage Issues (${p1.gem_issues.length})</h3><ul class="compact-list">${p1.gem_issues.map((x) => `<li>${escapeHtml(x.name)}: ${escapeHtml(formatCoverageIssues(x))}</li>`).join('')}</ul>` : ''}`
        : '',
    },
    {
      num: 2,
      title: 'Pass 2 · Honest Config & Uptime',
      data: p2,
      summary: p2 ? `${formatCountLabel((p2.claims || []).length, 'claim')} · min ${(p2.headline_min_uptime * 100).toFixed(0)}%` : '',
      extraBadge: p2?.has_burst_separation ? `<span class="badge badge-warn">Burst Split</span>` : '',
      detailsHtml: p2
        ? `${p2.unclaimed_config_keys?.length ? `<div class="alert alert-bad">Unclaimed config vars: <code>${p2.unclaimed_config_keys.map(escapeHtml).join(', ')}</code></div>` : ''}${(p2.claims || []).length ? `<table class="mini-table"><thead><tr><th scope="col">Var</th><th scope="col">Source</th><th scope="col">Uptime</th><th scope="col">Scope</th></tr></thead><tbody>${p2.claims.map((c) => `<tr><td><code>${escapeHtml(c.var)}</code></td><td>${escapeHtml(c.source_kind)}: ${escapeHtml(c.source_id)}</td><td class="mono">${(c.uptime * 100).toFixed(0)}%</td><td><span class="badge badge-${c.included_in_headline ? 'good' : 'warn'}">${c.included_in_headline ? 'Headline' : 'Burst Only'}</span></td></tr>`).join('')}</tbody></table>` : '<div class="panel-muted">Baseline config only (no conditional uptime claims).</div>'}${p2.conditional_reviews?.length ? `<h3 class="subhead">Conditional Reviews (${p2.conditional_reviews.length})</h3><ul class="compact-list">${p2.conditional_reviews.map((r) => `<li><strong>${escapeHtml(r.entity_name || r.entity_id || 'Entity')}</strong>: ${escapeHtml((r.matched_lines || []).join('; '))}</li>`).join('')}</ul>` : ''}`
        : '',
    },
    {
      num: 3,
      title: 'Pass 3 · Starter-Gear Gate',
      data: p3,
      summary: p3 ? `iLvl ${p3.item_level} · ${formatCountLabel(p3.affix_count, 'affix', 'affixes')} · ${p3.kept_build_enabler || 'Rare only'}` : '',
      extraBadge: '',
      detailsHtml: p3
        ? `${p3.metrics ? `<div class="kv-grid mono"><div><span>Starter DPS</span><strong>${formatCompactNumber(p3.metrics.full_dps)}</strong></div><div><span>Starter EHP</span><strong>${formatCompactNumber(p3.metrics.total_ehp)}</strong></div><div><span>Starter Phys Max</span><strong>${formatInteger(p3.metrics.phys_max_hit)}</strong></div><div><span>Starter Chaos Max</span><strong>${isInfiniteValue(p3.metrics.chaos_max_hit) ? 'IMMUNE (CI)' : formatInteger(p3.metrics.chaos_max_hit)}</strong></div></div>` : ''}<div class="panel-muted">Generated ${formatCountLabel((p3.generated_items || []).length, 'deterministic milestone gear slot')} (${formatCountLabel(p3.build_enablers_declared, 'build-enabler unique')} declared).</div>`
        : '',
    },
    {
      num: 4,
      title: 'Pass 4 · Survivability & Ailments',
      data: p4,
      summary: p4 ? `Recovery ${p4.recovery?.recovery_pct_of_pool?.toFixed(1) || '—'}%/s · ${(p4.ailment_answers || []).filter((a) => a.answered).length}/${(p4.ailment_answers || []).length} ${(p4.ailment_answers || []).length === 1 ? 'ailment' : 'ailments'}` : '',
      extraBadge: p4?.chaos_inoculation ? `<span class="badge badge-good">CI</span>` : '',
      detailsHtml: p4
        ? `<div class="kv-grid mono"><div><span>Life Regen${p4.recovery?.life_recharge > 0 ? '/Rec' : ''}</span><strong>${formatCompactNumber((p4.recovery?.life_regen_recovery || 0) + (p4.recovery?.life_recharge || 0))}/s</strong></div><div><span>ES Regen/Rec</span><strong>${formatCompactNumber((p4.recovery?.es_regen_recovery || 0) + (p4.recovery?.es_recharge || 0))}/s</strong></div><div><span>Leech (L/ES)</span><strong>${formatCompactNumber((p4.recovery?.life_leech_rate || 0) + (p4.recovery?.es_leech_rate || 0))}/s</strong></div><div><span>Net Pool %/s</span><strong>${(p4.recovery?.recovery_pct_of_pool || 0).toFixed(1)}%</strong></div></div>${(p4.ailment_answers || []).length ? `<div class="ailment-grid">${p4.ailment_answers.map((a) => `<div class="ailment-chip ${a.answered ? 'ok' : 'fail'}"><strong>${escapeHtml(a.ailment)}</strong><span>${a.answered ? escapeHtml(a.source || 'Covered') : 'Missing answer'}</span></div>`).join('')}</div>` : ''}`
        : '',
    },
    {
      num: 5,
      title: 'Pass 5 · Weapon-Set Swap & Resources',
      data: p5,
      summary: p5 ? `WS ${(p5.weapon_sets_checked || [1]).join('+')} · Max swap drop ${(p5.max_ehp_swap_drop_pct || 0).toFixed(1)}%` : '',
      extraBadge: '',
      detailsHtml: p5
        ? (p5.weapon_sets || [])
            .map(
              (ws) => `<div class="ws-row"><div class="ws-row-head"><strong>Weapon Set ${ws.weapon_set}</strong><span class="badge badge-${ws.passed ? 'good' : 'bad'}">${ws.passed ? 'OK' : 'ISSUE'}</span></div><div class="kv-grid mono"><div><span>Spirit Free</span><strong>${formatInteger(ws.spirit_unreserved)} / ${formatInteger(ws.spirit)}</strong></div><div><span>Mana Free</span><strong>${formatInteger(ws.mana_unreserved)}</strong></div><div><span>Mana/s${ws.life_per_second_cost > 0 ? ' · Life/s' : ''}</span><strong>${ws.mana_per_second_cost?.toFixed(1)} vs ${ws.mana_regen_recovery?.toFixed(1)}${ws.life_per_second_cost > 0 ? ` · ${ws.life_per_second_cost.toFixed(1)}L` : ''}</strong></div><div><span>Swap EHP · Attrs</span><strong>${formatCompactNumber(ws.total_ehp)} · ${ws.attributes_met === false ? 'DEFICIT' : 'OK'}</strong></div></div></div>`
            )
            .join('')
        : '',
    },
    {
      num: 6,
      title: 'Pass 6 · Playability & Clunk Budget',
      data: p6,
      summary: p6 ? `${p6.clear_buttons}/${p6.max_clear_buttons} clear · ${p6.active_combat_buttons}/${p6.max_active_combat_buttons} active` : '',
      extraBadge: '',
      detailsHtml: p6
        ? `<ul class="compact-list">${(p6.skills || []).map((s) => `<li><strong>${escapeHtml(s.label)}</strong> <span class="badge badge-neutral">${escapeHtml(formatSkillRole(s.declared_role || s.classification))}</span>${s.is_persistent_gem ? ' <em>(Persistent)</em>' : ''}</li>`).join('')}</ul>`
        : '',
    },
  ];

  const findings = audit.findings || [];
  return rawDefs.map((def) => {
    const blocked = treeLegalityFailed || !def.data;
    const passed = def.data ? Boolean(def.data.passed) : null;
    const tone = blocked ? (treeLegalityFailed ? 'warn' : 'neutral') : passed ? 'good' : 'bad';
    const glyph = blocked ? (treeLegalityFailed ? '–' : '·') : passed ? '✓' : '✕';
    const statusText = blocked ? (treeLegalityFailed ? 'BLOCKED' : 'N/A') : passed ? 'PASS' : 'FAIL';
    return {
      ...def,
      key: `p${def.num}`,
      shortCode: `P${def.num}`,
      blocked,
      passed,
      tone,
      glyph,
      statusText,
      findings: findings.filter((f) => Number(f.pass) === def.num),
    };
  });
}

function renderAuditCard(audit, instanceId, activePassKey) {
  if (!audit) {
    return `<div class="card audit-card"><h2 class="card-title">Guardrail Audit</h2><div class="panel-muted">Audit report not available.</div></div>`;
  }

  const treeViolations = audit.tree_legality?.violations || [];
  const findings = audit.findings || [];
  const pass0Findings = findings.filter((f) => Number(f.pass) === 0);
  const hasAnyPass = Boolean(
    audit.pass1_coverage ||
      audit.pass2_config ||
      audit.pass3_starter_gear ||
      audit.pass4_survivability ||
      audit.pass5_resources ||
      audit.pass6_playability
  );
  const treeLegalityFailed = Boolean(
    (audit.tree_legality && audit.tree_legality.legal === false) || (!hasAnyPass && pass0Findings.length > 0)
  );
  const bannerViolations = treeViolations.length ? treeViolations : pass0Findings;
  const entries = buildAuditPassEntries(audit, treeLegalityFailed);

  const evaluatedCount = entries.filter((e) => !e.blocked).length || 6;
  const passedCount = entries.filter((e) => e.passed === true).length;
  const failedCodes = entries.filter((e) => e.passed === false).map((e) => e.shortCode);

  let headerBadgeTone = 'good';
  let headerBadgeText = `${passedCount}/${evaluatedCount} PASSED`;
  if (treeLegalityFailed) {
    headerBadgeTone = 'bad';
    headerBadgeText = 'PASS 0 FAILED';
  } else if (audit.engine_unverified) {
    headerBadgeTone = 'bad';
    headerBadgeText = 'UNVERIFIED';
  } else if (!audit.passed) {
    headerBadgeTone = 'bad';
    headerBadgeText = failedCodes.length ? `FAIL · ${failedCodes.join(', ')}` : `${passedCount}/${evaluatedCount} PASSED`;
  }

  const pass0BannerHtml = treeLegalityFailed
    ? `<div class="alert alert-bad audit-pass0-alert" data-tree-legality-banner><strong>Pass 0 · Tree Legality Failed (${escapeHtml(formatCountLabel(bannerViolations.length, 'violation'))}):</strong><div>Passes 1–6 are skipped until tree legality passes. Use <strong>What-If Preview</strong> or adjust the target <strong>Milestone</strong>, then save.</div>${bannerViolations.length ? `<ul>${bannerViolations.map((v) => `<li><code>${escapeHtml(v.code || 'TREE_ILLEGAL')}</code> ${escapeHtml(v.message || '')}</li>`).join('')}</ul>` : ''}</div>`
    : pass0Findings.length
      ? `<div class="alert alert-warn audit-pass0-alert"><strong>Pass 0 Findings (${pass0Findings.length}):</strong>${renderFindingsList(pass0Findings)}</div>`
      : '';

  const chipsHtml = entries
    .map((entry) => {
      const chipId = `audit-chip-${instanceId}-${entry.key}`;
      const panelId = `audit-panel-${instanceId}-${entry.key}`;
      const isOpen = !entry.blocked && activePassKey === entry.key;
      const tip = entry.blocked
        ? `${entry.title} — ${treeLegalityFailed ? 'Blocked by Pass 0 · Tree Legality' : 'Not evaluated'}`
        : `${entry.title} — ${entry.statusText}${entry.summary ? ` (${entry.summary})` : ''}`;
      const stateAttr = entry.blocked
        ? `aria-disabled="true" aria-expanded="false"`
        : `aria-expanded="${isOpen ? 'true' : 'false'}" aria-controls="${panelId}"`;
      return `<button type="button" id="${chipId}" class="audit-chip tone-${entry.tone}" data-audit-pass="${entry.key}" ${stateAttr} title="${escapeHtml(tip)}"><span class="audit-chip-glyph" aria-hidden="true">${entry.glyph}</span><span class="audit-chip-code">${entry.shortCode}</span><span class="visually-hidden"> · ${escapeHtml(entry.title)} (${entry.statusText})</span></button>`;
    })
    .join('');

  const detailPanelsHtml = treeLegalityFailed
    ? ''
    : `<div class="audit-detail-host">${entries
        .filter((entry) => !entry.blocked)
        .map((entry) => {
          const panelId = `audit-panel-${instanceId}-${entry.key}`;
          const hiddenAttr = activePassKey === entry.key ? '' : 'hidden="until-found"';
          const passFindingsHtml = renderFindingsList(
            entry.findings,
            entry.findings.length ? `Findings (${entry.findings.length})` : ''
          );
          return `<div id="${panelId}" class="audit-detail-panel" data-audit-panel="${entry.key}" ${hiddenAttr}><div class="audit-detail-card"><div class="audit-detail-head"><span class="badge badge-${entry.tone}">${entry.statusText}</span><strong class="audit-detail-title">${escapeHtml(entry.title)}</strong>${entry.extraBadge}<button type="button" class="audit-detail-close" data-audit-detail-close="${entry.key}" aria-label="Close ${escapeHtml(entry.title)} details">×</button></div>${entry.summary ? `<div class="audit-detail-meta">${escapeHtml(entry.summary)}</div>` : ''}<div class="audit-detail-body">${entry.detailsHtml}${passFindingsHtml}</div></div></div>`;
        })
        .join('')}</div>`;

  return `
    <div class="card audit-card" data-audit-card>
      <div class="card-header-row">
        <h2 class="card-title">Guardrail Audit</h2>
        <span class="badge badge-${headerBadgeTone}">${escapeHtml(headerBadgeText)}</span>
      </div>
      ${pass0BannerHtml}
      <div class="audit-chip-bar" data-audit-chip-bar>${chipsHtml}</div>
      ${detailPanelsHtml}
    </div>
  `;
}

export function mountStatsPanel(container) {
  const instanceId = ++statsPanelInstanceSeq;
  let activePassKey = null;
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
    const milestone = overview.milestone || audit?.milestone || 'endgame';
    const scopeKey = `${overview.character?.slug || ''}|${overview.spec_source || ''}|${milestone}`;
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
      : [
          { damage_type: 'fire', resist: h.fire_res, cap: 75, overcap: Math.max(0, (h.fire_res || 0) - 75), capped: h.fire_res >= 75 },
          { damage_type: 'cold', resist: h.cold_res, cap: 75, overcap: Math.max(0, (h.cold_res || 0) - 75), capped: h.cold_res >= 75 },
          { damage_type: 'lightning', resist: h.lightning_res, cap: 75, overcap: Math.max(0, (h.lightning_res || 0) - 75), capped: h.lightning_res >= 75 },
          { damage_type: 'chaos', resist: h.chaos_res, cap: 75, overcap: Math.max(0, (h.chaos_res || 0) - 75), capped: h.chaos_res >= 75 },
        ];

    const engineUnverifiedBanner = audit?.engine_unverified
      ? `<div class="alert alert-bad"><strong>ENGINE UNVERIFIED:</strong> Core mechanics hit unparsed/unsupported PoB2 lines or engine limits. Do not rely on rankings for this build.</div>`
      : '';
    const coverageWarningsHtml = warnings.length
      ? `<div class="alert alert-warn"><strong>PoB2 Warnings (${warnings.length}):</strong><ul>${warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul></div>`
      : '';

    const msLabel = MILESTONE_LABELS[milestone] || milestone;
    const splitLevel = overview.spec?.character?.level || overview.character?.current_level || 1;
    const srcBadge = formatMilestoneSourceBadge(overview.milestone_source, overview.spec_source);
    const splitBannerHtml = `<div class="split-context-bar" data-stats-split-context><div class="inline-join"><strong>${escapeHtml(msLabel)}</strong><span class="muted mono">Lv ${formatInteger(splitLevel)}</span></div><div class="inline-join"><span class="badge badge-${srcBadge.tone}">${escapeHtml(srcBadge.label)}</span><span class="badge badge-neutral">${escapeHtml(profile)}</span></div></div>`;

    container.innerHTML = `
      <div class="panel-stack">
        ${splitBannerHtml}
        ${engineUnverifiedBanner}
        ${coverageWarningsHtml}
        <div class="headline-grid">
          <div class="stat-card stat-gold"><div class="stat-label">Full DPS</div><div class="stat-value mono">${formatCompactNumber(h.full_dps)}</div><div class="stat-sub mono">Combined ${formatCompactNumber(h.combined_dps)}</div></div>
          <div class="stat-card stat-cyan"><div class="stat-label">Total EHP</div><div class="stat-value mono">${formatCompactNumber(h.total_ehp)}</div><div class="stat-sub mono">Crit ${Number(h.crit_chance || 0).toFixed(1)}% / ${Number(h.crit_multi || 0).toFixed(0)}%</div></div>
          <div class="stat-card stat-crimson"><div class="stat-label">Life</div><div class="stat-value mono">${formatInteger(h.life)}</div><div class="stat-sub mono">+${Number(h.life_regen || 0).toFixed(0)}/s regen</div></div>
          <div class="stat-card stat-sky"><div class="stat-label">Energy Shield</div><div class="stat-value mono">${formatInteger(h.energy_shield)}</div><div class="stat-sub mono">Mana ${formatInteger(h.mana)} (+${Number(h.mana_regen || 0).toFixed(0)}/s)</div></div>
        </div>
        <div class="card">
          <div class="card-header-row"><h2 class="card-title">Pass 4 Max Hit vs Floors</h2><span class="badge badge-neutral">${escapeHtml(profile)} · ${escapeHtml(msLabel)}</span></div>
          <div class="bars-stack">${maxHitList.map((m) => renderBarRow(m.damage_type[0].toUpperCase() + m.damage_type.slice(1), m.max_hit, m.floor, formatMaxHitRatioMeta(m), m.passed, m.damage_type === 'chaos' && (isCiBuild || isInfiniteValue(m.max_hit)))).join('')}</div>
        </div>
        <div class="card">
          <h2 class="card-title">Resistances &amp; Resources</h2>
          <div class="resist-grid">${resistList.map((r) => {
            const tone = r.capped ? 'good' : Number(r.resist) >= Number(r.cap || 75) - 10 ? 'warn' : 'bad';
            return `<div class="resist-chip tone-${tone}"><span class="res-name">${escapeHtml(r.damage_type.toUpperCase())}</span><strong class="mono">${Math.round(r.resist ?? 0)}%</strong><span class="res-over mono">+${Math.max(0, Math.round(r.overcap ?? 0))}% over</span></div>`;
          }).join('')}</div>
          <div class="gauges-row mono">
            <div class="gauge-pill ${(h.spirit_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}"><span>Spirit Free</span><strong>${formatInteger(h.spirit_unreserved)}</strong></div>
            <div class="gauge-pill ${(h.mana_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}"><span>Mana Free</span><strong>${formatInteger(h.mana_unreserved)}</strong></div>
            <div class="gauge-pill"><span>Attributes (S/D/I)</span><strong>${formatInteger(h.str)} / ${formatInteger(h.dex)} / ${formatInteger(h.int)}</strong></div>
          </div>
        </div>
        ${renderAuditCard(audit, instanceId, activePassKey)}
      </div>
    `;
  }

  return { render };
}
