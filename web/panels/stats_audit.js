/**
 * Guardrail audit rendering for the Stats panel: the fix list and the 6-pass drawer.
 */

import { escapeHtml, formatCompactNumber, formatInteger, formatSkillRole, isInfiniteValue } from '../core.js';

export function formatCountLabel(count, singular, plural = `${singular}s`) {
  const n = Number(count || 0);
  return `${n} ${n === 1 ? singular : plural}`;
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

function isTreeLegalityFailed(audit) {
  const ranAnyPass = Boolean(
    audit.pass1_coverage ||
      audit.pass2_config ||
      audit.pass3_starter_gear ||
      audit.pass4_survivability ||
      audit.pass5_resources ||
      audit.pass6_playability
  );
  const hasPass0Findings = (audit.findings || []).some((f) => Number(f.pass) === 0);
  return Boolean((audit.tree_legality && audit.tree_legality.legal === false) || (!ranAnyPass && hasPass0Findings));
}

function renderTreeLegalityBannerHtml(audit) {
  const treeViolations = audit.tree_legality?.violations || [];
  const violations = treeViolations.length ? treeViolations : (audit.findings || []).filter((f) => Number(f.pass) === 0);
  return `<div class="alert alert-bad" data-tree-legality-banner><strong>Pass 0 · Tree Legality Failed (${escapeHtml(formatCountLabel(violations.length, 'violation'))}):</strong><div>Passes 1–6 are skipped until tree legality passes. Use <strong>What-If Preview</strong> or adjust the target <strong>Milestone</strong>, then save.</div>${violations.length ? `<ul>${violations.map((v) => `<li><code>${escapeHtml(v.code || 'TREE_ILLEGAL')}</code> ${escapeHtml(v.message || '')}</li>`).join('')}</ul>` : ''}</div>`;
}

const FIX_GROUPS = [
  {
    codes: ['PRIMARY_SKILL_DISABLED_OR_ZERO_DPS'],
    title: 'Main skill deals no damage',
    lines: () => ['It may be disabled, or your weapon can’t use it'],
  },
  {
    codes: ['BELOW_ELEMENTAL_RESIST_FLOOR', 'UNCAPPED_ELEMENTAL_RESIST', 'BELOW_CHAOS_RESIST_FLOOR', 'UNCAPPED_CHAOS_RESIST'],
    title: 'Raise resistances',
    lines: (audit) =>
      (audit.pass4_survivability?.resists || [])
        .filter((r) => Math.round(r.resist) < Math.round(r.floor))
        .map((r) => `${r.damage_type} ${Math.round(r.resist)}%, needs ${Math.round(r.floor)}%`),
  },
  {
    codes: ['BELOW_ELEMENTAL_OVERCAP_FLOOR'],
    title: 'Raise resistances',
    lines: (_audit, finding) => [finding.message],
  },
  {
    codes: ['BELOW_PHYS_MAX_HIT_FLOOR', 'BELOW_ELEM_MAX_HIT_FLOOR', 'BELOW_CHAOS_MAX_HIT_FLOOR'],
    title: 'Survive bigger hits',
    lines: (audit) =>
      (audit.pass4_survivability?.max_hits || [])
        .filter((m) => m.passed === false)
        .map((m) => `${m.damage_type} ${formatInteger(m.max_hit)}, needs ${formatInteger(m.floor)}`),
  },
  {
    codes: ['INSUFFICIENT_MANA_SUSTAIN'],
    title: 'Fix mana sustain',
    lines: (audit) => {
      const sets = audit.pass5_resources?.weapon_sets || [];
      return sets
        .filter((ws) => ws.mana_sustain_covered === false)
        .map((ws) => {
          const sources = [
            ['regen', ws.mana_regen_recovery],
            ['leech', ws.mana_leech_rate],
            ['flask', ws.claimed_mana_rate],
          ].filter(([name, rate]) => name === 'regen' || Number(rate) > 0);
          return `${sets.length > 1 ? `Weapon set ${ws.weapon_set}: ` : ''}Skills cost ${Number(ws.mana_per_second_cost).toFixed(1)}/s, ${sources.map(([name, rate]) => `${name} ${Number(rate || 0).toFixed(1)}/s`).join(' + ')}`;
        });
    },
  },
  {
    codes: ['MISSING_AILMENT_ANSWER'],
    title: 'Answer ailments',
    lines: (audit) => (audit.pass4_survivability?.ailment_answers || []).filter((a) => !a.answered).map((a) => a.ailment),
  },
  {
    codes: ['STARTER_GEAR_SURVIVABILITY_FAILED'],
    title: 'Starter gear is too weak',
    lines: () => ['Basic gear for this act misses the survivability minimums'],
  },
  {
    codes: ['STARTER_GEAR_RESOURCES_FAILED'],
    title: 'Starter gear is too weak',
    lines: () => ['Basic gear for this act fails the resource and weapon-set checks'],
  },
];

export function buildAuditFixes(audit) {
  if (!audit || isTreeLegalityFailed(audit)) return [];
  const errors = (audit.findings || []).filter((f) => f.severity === 'error');
  const passes = [{ num: 0, title: 'Pass 0 · Build Setup' }, ...buildAuditPassEntries(audit, false)];
  const fixes = new Map();
  for (const entry of passes) {
    const passTitle = entry.title.split(' · ')[1];
    const passErrors = errors.filter((f) => Number(f.pass) === entry.num);
    for (const finding of passErrors) {
      const group = FIX_GROUPS.find((g) => g.codes.includes(finding.code));
      const lines = group?.lines(audit, finding) || [];
      const title = lines.length ? group.title : passTitle;
      const fix = fixes.get(title) || { pass: entry.num, title, lines: [] };
      for (const line of lines.length ? lines : [finding.message]) {
        if (!fix.lines.includes(line)) fix.lines.push(line);
      }
      fixes.set(title, fix);
    }
    if (entry.passed === false && passErrors.length === 0) {
      fixes.set(passTitle, { pass: entry.num, title: passTitle, lines: [entry.summary || 'See Guardrail Audit below'] });
    }
  }
  return [...fixes.values()].sort((a, b) => Number(a.pass === 3) - Number(b.pass === 3));
}

export function renderAuditFixesHtml(audit) {
  if (!audit) return '';
  if (isTreeLegalityFailed(audit)) return renderTreeLegalityBannerHtml(audit);
  const fixes = buildAuditFixes(audit);
  if (!fixes.length) return '';
  return `
    <div class="card" data-audit-fixes>
      <h2 class="card-title">What to Fix</h2>
      <ul class="fix-list">${fixes.map((fix) => `<li class="fix-item"><strong>${escapeHtml(fix.title)}</strong><div class="fix-lines">${fix.lines.map((line) => `<span>${escapeHtml(line)}</span>`).join('')}</div></li>`).join('')}</ul>
    </div>
  `;
}

export function renderAuditCard(audit, instanceId, activePassKey, open) {
  if (!audit) {
    return `<div class="card audit-card"><h2 class="card-title">Guardrail Audit</h2><div class="panel-muted">Audit report not available.</div></div>`;
  }

  const pass0Findings = (audit.findings || []).filter((f) => Number(f.pass) === 0);
  const treeLegalityFailed = isTreeLegalityFailed(audit);
  const entries = buildAuditPassEntries(audit, treeLegalityFailed);

  const evaluatedCount = entries.filter((e) => !e.blocked).length || 6;
  const passedCount = entries.filter((e) => e.passed === true).length;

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
  }

  const pass0NoticeHtml =
    !treeLegalityFailed && pass0Findings.length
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
    <details class="card drawer-card audit-card" data-audit-card data-audit-drawer${open ? ' open' : ''}>
      <summary>
        <span class="card-title">Guardrail Audit</span>
        <span class="badge badge-${headerBadgeTone}">${escapeHtml(headerBadgeText)}</span>
      </summary>
      <div class="drawer-body">
        ${pass0NoticeHtml}
        <div class="audit-chip-bar" data-audit-chip-bar>${chipsHtml}</div>
        ${detailPanelsHtml}
      </div>
    </details>
  `;
}
