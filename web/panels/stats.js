/**
 * Stats & 6-Pass Guardrail Audit Inspector Panel.
 */

import {
  escapeHtml,
  formatCompactNumber,
  formatInteger,
  getFallbackFloors,
} from '../core.js';

function renderBarRow(label, current, floor, ratioStr = '', passedOverride = null, colorClass = '') {
  const val = Number(current || 0);
  const fl = Number(floor || 0);
  const ratio = fl > 0 ? Math.min(100, (val / fl) * 100) : 100;
  const passed = passedOverride !== null ? passedOverride : val >= fl;
  const statusTone = passed ? 'good' : val >= fl * 0.8 ? 'warn' : 'bad';

  return `
    <div class="bar-row">
      <div class="bar-head">
        <span class="bar-label">${escapeHtml(label)}</span>
        <span class="bar-values mono">
          <strong class="tone-${statusTone}">${formatInteger(val)}</strong>
          <span class="muted">/ ${formatInteger(fl)}</span>
          ${ratioStr ? `<span class="ratio-tag">${escapeHtml(ratioStr)}</span>` : ''}
        </span>
      </div>
      <div class="bar-track">
        <div class="bar-fill tone-${statusTone} ${colorClass}" style="width:${ratio.toFixed(1)}%"></div>
      </div>
    </div>
  `;
}

function renderPassAccordion(title, passed, summaryHtml, detailsHtml, extraBadge = '') {
  const badgeTone = passed === null ? 'neutral' : passed ? 'good' : 'bad';
  const badgeText = passed === null ? 'N/A' : passed ? 'PASS' : 'FAIL';
  return `
    <details class="audit-pass" ${passed === false ? 'open' : ''}>
      <summary class="audit-pass-summary">
        <span class="badge badge-${badgeTone}">${badgeText}</span>
        <span class="audit-pass-title">${escapeHtml(title)}</span>
        ${extraBadge}
        <span class="audit-pass-meta">${summaryHtml}</span>
      </summary>
      <div class="audit-pass-body">${detailsHtml}</div>
    </details>
  `;
}

export function mountStatsPanel(container) {
  function render(overview) {
    if (!overview) {
      container.innerHTML = `<div class="panel-empty">Select or create a character to inspect stats and guardrail passes.</div>`;
      return;
    }

    const h = overview.eval?.headline || {};
    const audit = overview.audit || null;
    const profile = overview.character?.guardrail_profile || audit?.profile || 'balanced';
    const milestone = overview.milestone || audit?.milestone || 'endgame';
    const floors = getFallbackFloors(profile, milestone);
    const warnings = overview.eval?.warnings || [];

    // Resolve Max Hit checks from Pass 4 audit or fallback headline + floors
    const pass4 = audit?.pass4_survivability || null;
    const maxHitList = pass4?.max_hits?.length
      ? pass4.max_hits
      : [
          { damage_type: 'physical', max_hit: h.phys_max_hit, floor: floors.phys, passed: h.phys_max_hit >= floors.phys },
          { damage_type: 'fire', max_hit: h.fire_max_hit, floor: floors.elem, passed: h.fire_max_hit >= floors.elem },
          { damage_type: 'cold', max_hit: h.cold_max_hit, floor: floors.elem, passed: h.cold_max_hit >= floors.elem },
          { damage_type: 'lightning', max_hit: h.lightning_max_hit, floor: floors.elem, passed: h.lightning_max_hit >= floors.elem },
          { damage_type: 'chaos', max_hit: h.chaos_max_hit, floor: floors.chaos, passed: h.chaos_max_hit >= floors.chaos },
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

    let auditHtml = '';
    if (!audit) {
      auditHtml = `
        <div class="card">
          <div class="card-title">6-Pass Anti-PoB-Warrior Audit</div>
          <div class="panel-muted">Audit report not available (<code>audit: null</code>). Showing headline PoB2 evaluation &amp; ${escapeHtml(profile)}/${escapeHtml(milestone)} floor targets.</div>
        </div>
      `;
    } else {
      const p1 = audit.pass1_coverage;
      const p2 = audit.pass2_config;
      const p3 = audit.pass3_starter_gear;
      const p5 = audit.pass5_resources;
      const p6 = audit.pass6_playability;

      const pass1Html = p1
        ? renderPassAccordion(
            'Pass 1 · Model Coverage',
            p1.passed,
            `${p1.total_passives} passives · ${p1.total_items} items · ${p1.total_gems} gems`,
            `
              ${p1.passive_issues?.length ? `<div class="subhead">Passive Coverage Issues (${p1.passive_issues.length})</div><ul class="compact-list">${p1.passive_issues.map((x) => `<li>${escapeHtml(x.name || `#${x.node_id}`)}: ${escapeHtml([...(x.unparsed_lines || x.unparsed || []), ...(x.partial_lines || x.partial || [])].join(', '))}</li>`).join('')}</ul>` : '<div class="panel-muted">All allocated passives parsed cleanly.</div>'}
              ${p1.item_issues?.length ? `<div class="subhead">Item Coverage Issues (${p1.item_issues.length})</div><ul class="compact-list">${p1.item_issues.map((x) => `<li>${escapeHtml(x.slot || x.name)}: ${escapeHtml([...(x.unparsed_lines || x.unparsed || []), ...(x.partial_lines || x.partial || [])].join(', '))}</li>`).join('')}</ul>` : ''}
              ${p1.gem_issues?.length ? `<div class="subhead">Gem Coverage Issues (${p1.gem_issues.length})</div><ul class="compact-list">${p1.gem_issues.map((x) => `<li>${escapeHtml(x.name)}: ${escapeHtml((x.unsupported_lines || []).map((u) => (typeof u === 'string' ? u : (u?.line || u?.stat || ''))).filter(Boolean).join(', '))}</li>`).join('')}</ul>` : ''}
            `,
            p1.engine_unverified ? `<span class="badge badge-bad">UNVERIFIED</span>` : ''
          )
        : '';

      const pass2Html = p2
        ? renderPassAccordion(
            'Pass 2 · Honest Config & Uptime',
            p2.passed,
            `${(p2.claims || []).length} claims · min ${(p2.headline_min_uptime * 100).toFixed(0)}%`,
            `
              ${p2.unclaimed_config_keys?.length ? `<div class="alert alert-bad">Unclaimed config vars: <code>${p2.unclaimed_config_keys.map(escapeHtml).join(', ')}</code></div>` : ''}
              ${(p2.claims || []).length ? `<table class="mini-table"><thead><tr><th>Var</th><th>Source</th><th>Uptime</th><th>Scope</th></tr></thead><tbody>${p2.claims.map((c) => `<tr><td><code>${escapeHtml(c.var)}</code></td><td>${escapeHtml(c.source_kind)}: ${escapeHtml(c.source_id)}</td><td class="mono">${(c.uptime * 100).toFixed(0)}%</td><td><span class="badge badge-${c.included_in_headline ? 'good' : 'warn'}">${c.included_in_headline ? 'Headline' : 'Burst Only'}</span></td></tr>`).join('')}</tbody></table>` : '<div class="panel-muted">Baseline config only (no conditional uptime claims).</div>'}
            `,
            p2.has_burst_separation ? `<span class="badge badge-warn">Burst Split</span>` : ''
          )
        : '';

      const pass3Html = p3
        ? renderPassAccordion(
            'Pass 3 · Starter-Gear Gate',
            p3.passed,
            `iLvl ${p3.item_level} · ${p3.affix_count} affixes · ${p3.kept_build_enabler || 'Rare only'}`,
            `
              ${p3.metrics ? `<div class="kv-grid mono"><div><span>Starter DPS</span><strong>${formatCompactNumber(p3.metrics.full_dps)}</strong></div><div><span>Starter EHP</span><strong>${formatCompactNumber(p3.metrics.total_ehp)}</strong></div><div><span>Starter Phys Max</span><strong>${formatInteger(p3.metrics.phys_max_hit)}</strong></div><div><span>Starter Chaos Max</span><strong>${formatInteger(p3.metrics.chaos_max_hit)}</strong></div></div>` : ''}
              <div class="panel-muted">Generated ${(p3.generated_items || []).length} deterministic milestone gear slots (${p3.build_enablers_declared} build-enabler unique declared).</div>
            `
          )
        : '';

      const pass4Html = pass4
        ? renderPassAccordion(
            'Pass 4 · Survivability & Ailments',
            pass4.passed,
            `Recovery ${pass4.recovery?.recovery_pct_of_pool?.toFixed(1) || '—'}%/s · ${(pass4.ailment_answers || []).filter((a) => a.answered).length}/${(pass4.ailment_answers || []).length} ailments`,
            `
              <div class="kv-grid mono">
                <div><span>Life Regen</span><strong>${formatCompactNumber(pass4.recovery?.life_regen_recovery)}/s</strong></div>
                <div><span>ES Regen/Rec</span><strong>${formatCompactNumber((pass4.recovery?.es_regen_recovery || 0) + (pass4.recovery?.es_recharge || 0))}/s</strong></div>
                <div><span>Life Leech</span><strong>${formatCompactNumber(pass4.recovery?.life_leech_rate)}/s</strong></div>
                <div><span>Net Pool %/s</span><strong>${(pass4.recovery?.recovery_pct_of_pool || 0).toFixed(1)}%</strong></div>
              </div>
              ${(pass4.ailment_answers || []).length ? `<div class="ailment-grid">${pass4.ailment_answers.map((a) => `<div class="ailment-chip ${a.answered ? 'ok' : 'fail'}"><strong>${escapeHtml(a.ailment)}</strong><span>${a.answered ? escapeHtml(a.source || 'Covered') : 'Missing answer'}</span></div>`).join('')}</div>` : ''}
            `
          )
        : '';

      const pass5Html = p5
        ? renderPassAccordion(
            'Pass 5 · Weapon-Set Swap & Resources',
            p5.passed,
            `Sets [${(p5.weapon_sets_checked || []).join(', ')}] · Max swap drop ${(p5.max_ehp_swap_drop_pct || 0).toFixed(1)}%`,
            `
              ${(p5.weapon_sets || []).map((ws) => `
                <div class="ws-row">
                  <div class="ws-row-head">
                    <strong>Weapon Set ${ws.weapon_set}</strong>
                    <span class="badge badge-${ws.passed ? 'good' : 'bad'}">${ws.passed ? 'OK' : 'ISSUE'}</span>
                  </div>
                  <div class="kv-grid mono">
                    <div><span>Spirit Free</span><strong>${formatInteger(ws.spirit_unreserved)} / ${formatInteger(ws.spirit)}</strong></div>
                    <div><span>Mana Free</span><strong>${formatInteger(ws.mana_unreserved)}</strong></div>
                    <div><span>Mana/s</span><strong>${ws.mana_per_second_cost?.toFixed(1)} vs ${ws.mana_regen_recovery?.toFixed(1)}</strong></div>
                    <div><span>Swap EHP</span><strong>${formatCompactNumber(ws.total_ehp)}</strong></div>
                  </div>
                </div>
              `).join('')}
            `
          )
        : '';

      const pass6Html = p6
        ? renderPassAccordion(
            'Pass 6 · Playability & Clunk Budget',
            p6.passed,
            `${p6.clear_buttons}/${p6.max_clear_buttons} clear · ${p6.active_combat_buttons}/${p6.max_active_combat_buttons} active`,
            `
              <ul class="compact-list">
                ${(p6.skills || []).map((s) => `<li><strong>${escapeHtml(s.label)}</strong> <span class="badge badge-neutral">${escapeHtml(s.declared_role || s.classification)}</span>${s.is_persistent_gem ? ' <em>(Persistent)</em>' : ''}</li>`).join('')}
              </ul>
            `
          )
        : '';

      const findingsHtml = (audit.findings || []).length
        ? `
          <div class="subhead">Audit Findings (${audit.findings.length})</div>
          <ul class="findings-list">
            ${audit.findings
              .map((f) => {
                const tone = f.severity === 'error' ? 'bad' : f.severity === 'warning' ? 'warn' : 'neutral';
                return `<li class="finding-item"><span class="badge badge-${tone}">P${f.pass} ${escapeHtml(f.severity)}</span> <code>${escapeHtml(f.code)}</code> ${escapeHtml(f.message)}</li>`;
              })
              .join('')}
          </ul>
        `
        : '';

      auditHtml = `
        <div class="card">
          <div class="card-header-row">
            <div class="card-title">6-Pass Anti-PoB-Warrior Audit</div>
            <span class="badge badge-${audit.passed ? 'good' : 'bad'}">${audit.passed ? 'AUDIT PASSED' : 'AUDIT FAILED'}</span>
          </div>
          <div class="audit-passes">
            ${pass1Html}
            ${pass2Html}
            ${pass3Html}
            ${pass4Html}
            ${pass5Html}
            ${pass6Html}
          </div>
          ${findingsHtml}
        </div>
      `;
    }

    container.innerHTML = `
      <div class="panel-stack">
        ${engineUnverifiedBanner}
        ${coverageWarningsHtml}

        <div class="headline-grid">
          <div class="stat-card stat-gold">
            <div class="stat-label">Full DPS</div>
            <div class="stat-value mono">${formatCompactNumber(h.full_dps)}</div>
            <div class="stat-sub mono">Combined ${formatCompactNumber(h.combined_dps)}</div>
          </div>
          <div class="stat-card stat-cyan">
            <div class="stat-label">Total EHP</div>
            <div class="stat-value mono">${formatCompactNumber(h.total_ehp)}</div>
            <div class="stat-sub mono">Crit ${Number(h.crit_chance || 0).toFixed(1)}% / ${Number(h.crit_multi || 0).toFixed(0)}%</div>
          </div>
          <div class="stat-card stat-crimson">
            <div class="stat-label">Life</div>
            <div class="stat-value mono">${formatInteger(h.life)}</div>
            <div class="stat-sub mono">+${Number(h.life_regen || 0).toFixed(0)}/s regen</div>
          </div>
          <div class="stat-card stat-sky">
            <div class="stat-label">Energy Shield</div>
            <div class="stat-value mono">${formatInteger(h.energy_shield)}</div>
            <div class="stat-sub mono">Mana ${formatInteger(h.mana)} (+${Number(h.mana_regen || 0).toFixed(0)}/s)</div>
          </div>
        </div>

        <div class="card">
          <div class="card-header-row">
            <div class="card-title">Pass 4 Max Hit vs Floors</div>
            <span class="badge badge-neutral">${escapeHtml(profile)} · ${escapeHtml(milestone)}</span>
          </div>
          <div class="bars-stack">
            ${maxHitList
              .map((m) => {
                const ratioStr = m.max_hit_to_enemy_damage_ratio ? `${Number(m.max_hit_to_enemy_damage_ratio).toFixed(2)}x` : '';
                return renderBarRow(
                  m.damage_type[0].toUpperCase() + m.damage_type.slice(1),
                  m.max_hit,
                  m.floor,
                  ratioStr,
                  m.passed
                );
              })
              .join('')}
          </div>
        </div>

        <div class="card">
          <div class="card-title">Resistances &amp; Resources</div>
          <div class="resist-grid">
            ${resistList
              .map((r) => {
                const tone = r.capped ? 'good' : Number(r.resist) >= Number(r.cap || 75) - 10 ? 'warn' : 'bad';
                return `
                  <div class="resist-chip tone-${tone}">
                    <span class="res-name">${escapeHtml(r.damage_type.toUpperCase())}</span>
                    <strong class="mono">${Math.round(r.resist ?? 0)}%</strong>
                    <span class="res-over mono">+${Math.max(0, Math.round(r.overcap ?? 0))}% over</span>
                  </div>
                `;
              })
              .join('')}
          </div>
          <div class="gauges-row mono">
            <div class="gauge-pill ${(h.spirit_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}">
              <span>Spirit Free</span>
              <strong>${formatInteger(h.spirit_unreserved)}</strong>
            </div>
            <div class="gauge-pill ${(h.mana_unreserved ?? 0) >= 0 ? 'ok' : 'bad'}">
              <span>Mana Free</span>
              <strong>${formatInteger(h.mana_unreserved)}</strong>
            </div>
            <div class="gauge-pill">
              <span>Attributes (S/D/I)</span>
              <strong>${formatInteger(h.str)} / ${formatInteger(h.dex)} / ${formatInteger(h.int)}</strong>
            </div>
          </div>
        </div>

        ${auditHtml}
      </div>
    `;
  }

  return { render };
}
