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

function renderCoverageIssues(label, issues, nameOf) {
  if (!issues?.length) return '';
  return `<h3 class="subhead">${label} Coverage Issues (${issues.length})</h3><ul class="compact-list">${issues.map((x) => `<li>${escapeHtml(nameOf(x))}: ${escapeHtml(formatCoverageIssues(x))}</li>`).join('')}</ul>`;
}

function renderKvGrid(pairs) {
  return `<div class="kv-grid mono">${pairs.map(([label, value]) => `<div><span>${label}</span><strong>${value}</strong></div>`).join('')}</div>`;
}

function renderCheckChips(chips) {
  return `<div class="ailment-grid">${chips.map(({ ok, name, note }) => `<div class="ailment-chip ${ok ? 'ok' : 'fail'}"><strong>${escapeHtml(name)}</strong><span>${escapeHtml(note)}</span></div>`).join('')}</div>`;
}

const AUDIT_PASSES = [
  {
    num: 1,
    title: 'Pass 1 · Model Coverage',
    field: 'pass1_coverage',
    summary: (p) => `${formatCountLabel(p.total_passives, 'passive')} · ${formatCountLabel(p.total_items, 'item')} · ${formatCountLabel(p.total_gems, 'gem')}`,
    badge: (p) => (p.engine_unverified ? '<span class="badge badge-bad">UNVERIFIED</span>' : ''),
    details: (p) => [
      p.core_mechanics?.length ? renderCheckChips(p.core_mechanics.map((m) => ({ ok: m.verified, name: m.name || m.id, note: m.status || (m.verified ? 'Verified' : 'Unverified') }))) : '',
      renderCoverageIssues('Passive', p.passive_issues, (x) => x.name || `#${x.node_id}`) || '<div class="panel-muted">All allocated passives parsed cleanly.</div>',
      renderCoverageIssues('Item', p.item_issues, (x) => x.slot || x.name),
      renderCoverageIssues('Gem', p.gem_issues, (x) => x.name),
    ],
  },
  {
    num: 2,
    title: 'Pass 2 · Honest Config & Uptime',
    field: 'pass2_config',
    summary: (p) => `${formatCountLabel((p.claims || []).length, 'claim')} · min ${(p.headline_min_uptime * 100).toFixed(0)}%`,
    badge: (p) => (p.has_burst_separation ? '<span class="badge badge-warn">Burst Split</span>' : ''),
    details: (p) => [
      p.unclaimed_config_keys?.length ? `<div class="alert alert-bad">Unclaimed config vars: <code>${p.unclaimed_config_keys.map(escapeHtml).join(', ')}</code></div>` : '',
      (p.claims || []).length
        ? `<table class="mini-table"><thead><tr><th scope="col">Var</th><th scope="col">Source</th><th scope="col">Uptime</th><th scope="col">Scope</th></tr></thead><tbody>${p.claims.map((c) => `<tr><td><code>${escapeHtml(c.var)}</code></td><td>${escapeHtml(c.source_kind)}: ${escapeHtml(c.source_id)}</td><td class="mono">${(c.uptime * 100).toFixed(0)}%</td><td><span class="badge badge-${c.included_in_headline ? 'good' : 'warn'}">${c.included_in_headline ? 'Headline' : 'Burst Only'}</span></td></tr>`).join('')}</tbody></table>`
        : '<div class="panel-muted">Baseline config only (no conditional uptime claims).</div>',
      p.conditional_reviews?.length ? `<h3 class="subhead">Conditional Reviews (${p.conditional_reviews.length})</h3><ul class="compact-list">${p.conditional_reviews.map((r) => `<li><strong>${escapeHtml(r.entity_name || r.entity_id || 'Entity')}</strong>: ${escapeHtml((r.matched_lines || []).join('; '))}</li>`).join('')}</ul>` : '',
    ],
  },
  {
    num: 3,
    title: 'Pass 3 · Starter-Gear Gate',
    field: 'pass3_starter_gear',
    summary: (p) => `iLvl ${p.item_level} · ${formatCountLabel(p.affix_count, 'affix', 'affixes')} · ${p.kept_build_enabler || 'Rare only'}`,
    details: (p) => [
      p.metrics
        ? renderKvGrid([
            ['Starter DPS', formatCompactNumber(p.metrics.full_dps)],
            ['Starter EHP', formatCompactNumber(p.metrics.total_ehp)],
            ['Starter Phys Max', formatInteger(p.metrics.phys_max_hit)],
            ['Starter Chaos Max', isInfiniteValue(p.metrics.chaos_max_hit) ? 'IMMUNE (CI)' : formatInteger(p.metrics.chaos_max_hit)],
          ])
        : '',
      `<div class="panel-muted">Generated ${formatCountLabel((p.generated_items || []).length, 'deterministic milestone gear slot')} (${formatCountLabel(p.build_enablers_declared, 'build-enabler unique')} declared).</div>`,
    ],
  },
  {
    num: 4,
    title: 'Pass 4 · Survivability & Ailments',
    field: 'pass4_survivability',
    summary: (p) => {
      const answers = p.ailment_answers || [];
      return `Recovery ${p.recovery?.recovery_pct_of_pool?.toFixed(1) || '—'}%/s · ${answers.filter((a) => a.answered).length}/${answers.length} ${answers.length === 1 ? 'ailment' : 'ailments'}`;
    },
    badge: (p) => (p.chaos_inoculation ? '<span class="badge badge-good">CI</span>' : ''),
    details: ({ recovery, ailment_answers: answers }) => {
      const perSecond = (...rates) => `${formatCompactNumber(rates.reduce((sum, rate) => sum + (rate || 0), 0))}/s`;
      return [
        renderKvGrid([
          [`Life Regen${recovery?.life_recharge > 0 ? '/Rec' : ''}`, perSecond(recovery?.life_regen_recovery, recovery?.life_recharge)],
          ['ES Regen/Rec', perSecond(recovery?.es_regen_recovery, recovery?.es_recharge)],
          ['Leech (L/ES)', perSecond(recovery?.life_leech_rate, recovery?.es_leech_rate)],
          ['Net Pool %/s', `${(recovery?.recovery_pct_of_pool || 0).toFixed(1)}%`],
        ]),
        answers?.length ? renderCheckChips(answers.map((a) => ({ ok: a.answered, name: a.ailment, note: a.answered ? a.source || 'Covered' : 'Missing answer' }))) : '',
      ];
    },
  },
  {
    num: 5,
    title: 'Pass 5 · Weapon-Set Swap & Resources',
    field: 'pass5_resources',
    summary: (p) => `WS ${(p.weapon_sets_checked || [1]).join('+')} · Max swap drop ${(p.max_ehp_swap_drop_pct || 0).toFixed(1)}%`,
    details: (p) => (p.weapon_sets || []).map((ws) => {
      const costsLife = ws.life_per_second_cost > 0;
      const grid = renderKvGrid([
        ['Spirit Free', `${formatInteger(ws.spirit_unreserved)} / ${formatInteger(ws.spirit)}`],
        ['Mana Free', formatInteger(ws.mana_unreserved)],
        [`Mana/s${costsLife ? ' · Life/s' : ''}`, `${ws.mana_per_second_cost?.toFixed(1)} vs ${ws.mana_regen_recovery?.toFixed(1)}${costsLife ? ` · ${ws.life_per_second_cost.toFixed(1)}L` : ''}`],
        ['Swap EHP · Attrs', `${formatCompactNumber(ws.total_ehp)} · ${ws.attributes_met === false ? 'DEFICIT' : 'OK'}`],
      ]);
      return `<div class="ws-row"><div class="ws-row-head"><strong>Weapon Set ${ws.weapon_set}</strong><span class="badge badge-${ws.passed ? 'good' : 'bad'}">${ws.passed ? 'OK' : 'ISSUE'}</span></div>${grid}</div>`;
    }),
  },
  {
    num: 6,
    title: 'Pass 6 · Playability & Clunk Budget',
    field: 'pass6_playability',
    summary: (p) => `${p.clear_buttons}/${p.max_clear_buttons} clear · ${p.active_combat_buttons}/${p.max_active_combat_buttons} active`,
    details: (p) => [`<ul class="compact-list">${(p.skills || []).map((s) => `<li><strong>${escapeHtml(s.label)}</strong> <span class="badge badge-neutral">${escapeHtml(formatSkillRole(s.declared_role || s.classification))}</span>${s.is_persistent_gem ? ' <em>(Persistent)</em>' : ''}</li>`).join('')}</ul>`],
  },
];

const PASS_STATUS = {
  passed: { tone: 'good', glyph: '✓', statusText: 'PASS' },
  failed: { tone: 'bad', glyph: '✕', statusText: 'FAIL' },
  blocked: { tone: 'warn', glyph: '–', statusText: 'BLOCKED' },
  missing: { tone: 'neutral', glyph: '·', statusText: 'N/A' },
};

function buildAuditPassEntries(audit, treeLegalityFailed) {
  const findings = audit.findings || [];
  return AUDIT_PASSES.map(({ num, title, field, summary, badge, details }) => {
    const data = audit[field];
    const passed = data ? Boolean(data.passed) : null;
    const status = treeLegalityFailed ? 'blocked' : !data ? 'missing' : passed ? 'passed' : 'failed';
    return {
      num,
      title,
      summary: data ? summary(data) : '',
      extraBadge: data && badge ? badge(data) : '',
      detailsHtml: data ? details(data).join('') : '',
      key: `p${num}`,
      shortCode: `P${num}`,
      blocked: treeLegalityFailed || !data,
      passed,
      ...PASS_STATUS[status],
      findings: findings.filter((f) => Number(f.pass) === num),
    };
  });
}

function isTreeLegalityFailed(audit) {
  const ranAnyPass = AUDIT_PASSES.some(({ field }) => audit[field]);
  const hasPass0Findings = (audit.findings || []).some((f) => Number(f.pass) === 0);
  return audit.tree_legality?.legal === false || (!ranAnyPass && hasPass0Findings);
}

function renderTreeLegalityBannerHtml(audit) {
  const treeViolations = audit.tree_legality?.violations || [];
  const violations = treeViolations.length ? treeViolations : (audit.findings || []).filter((f) => Number(f.pass) === 0);
  return `<div class="alert alert-bad" data-tree-legality-banner><strong>Pass 0 · Tree Legality Failed (${escapeHtml(formatCountLabel(violations.length, 'violation'))}):</strong><div>Passes 1–6 are skipped until tree legality passes. Fix the listed passives in Tree Steps, or pick another act.</div>${violations.length ? `<ul>${violations.map((v) => `<li><code>${escapeHtml(v.code || 'TREE_ILLEGAL')}</code> ${escapeHtml(v.message || '')}</li>`).join('')}</ul>` : ''}</div>`;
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

  const headerBadgeTone = treeLegalityFailed || audit.engine_unverified || !audit.passed ? 'bad' : 'good';
  const headerBadgeText = treeLegalityFailed
    ? 'PASS 0 FAILED'
    : audit.engine_unverified
      ? 'UNVERIFIED'
      : `${passedCount}/${evaluatedCount} PASSED`;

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
