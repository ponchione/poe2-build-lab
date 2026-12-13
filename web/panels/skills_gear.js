/**
 * Skills, Supports Ranker, Affix Sensitivity, Gear Slots & Raw Item Tester Panel.
 */

import {
  escapeHtml,
  formatCompactNumber,
  formatSignedDelta,
  formatVerdictBadge,
  parseRawItemHeader,
} from '../core.js';

const SKILL_ROLE_LABELS = {
  CLEAR_PRIMARY: 'Clear',
  CLEAR: 'Clear',
  BOSS: 'Boss',
  SINGLE_TARGET: 'Boss',
  MAINTENANCE_BUFF: 'Buff',
  BUFF: 'Buff',
  DEBUFF: 'Debuff',
  UTILITY: 'Utility',
  MOVEMENT: 'Movement',
  PERSISTENT: 'Persistent',
  AURA: 'Aura',
  CURSE: 'Curse',
  GUARD: 'Guard',
};

const GEAR_HEADER_PREFIXES = [
  'Item Class:',
  'Rarity:',
  'Requires:',
  'LevelReq:',
  'Item Level:',
  'Quality:',
  'Implicits:',
  'Sockets:',
  'Unique ID:',
  'Variant:',
  'Selected Variant:',
  'Has Alt Variant:',
  'Prefix:',
  'Suffix:',
  'Crafted:',
  'League:',
  'ArmourData:',
];

export function formatSkillRole(role) {
  const raw = String(role || '').trim();
  if (!raw) return '';
  const base = raw.split(':')[0].trim().toUpperCase();
  if (SKILL_ROLE_LABELS[base]) return SKILL_ROLE_LABELS[base];
  return base
    .toLowerCase()
    .split('_')
    .filter(Boolean)
    .map((w) => w[0].toUpperCase() + w.slice(1))
    .join(' ');
}

export function formatWeaponSetsLabel(sets) {
  const list = Array.isArray(sets) && sets.length ? sets : [1];
  const unique = Array.from(new Set(list.map(Number).filter(Number.isFinite))).sort((a, b) => a - b);
  return `WS ${(unique.length ? unique : [1]).join('+')}`;
}

export function extractGearCardModLines(raw, parsed = parseRawItemHeader(raw), maxLines = 6) {
  return String(raw || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => {
      if (!l || l === '--------') return false;
      if (l === parsed.title || l === parsed.baseName) return false;
      return !GEAR_HEADER_PREFIXES.some((prefix) => l.startsWith(prefix));
    })
    .map((l) => l.replace(/^(?:\{[^}]+\}\s*)+/, '').trim())
    .filter(Boolean)
    .slice(0, maxLines);
}

function shortGemName(gem) {
  if (gem.name_spec) return gem.name_spec;
  if (gem.name) return gem.name;
  const raw = gem.id || gem.skill_id || 'Unknown Gem';
  const tail = raw.split('/').pop() || raw;
  return tail
    .replace(/^(SkillGem|SupportGem)/, '')
    .replace(/([a-z])([A-Z])/g, '$1 $2')
    .trim();
}

export function mountSkillsGearPanel(container, {
  isOffline = false,
  onRankSupports,
  onRunSensitivity,
  onEvalItem,
} = {}) {
  let currentOverview = null;
  let supportReport = null;
  let sensitivityReport = null;
  let itemEvalResult = null;
  let loadingAction = null;
  let actionError = null;
  let selectedGroupIndex = 1;
  let itemDraftText = '';
  let itemDraftSlot = '';
  let itemTesterOpen = false;

  function renderItemEvalResult() {
    if (!itemEvalResult) return '';
    const verdict = itemEvalResult.verdict || (itemEvalResult.has_unparsed_lines ? 'warning' : 'sidegrade');
    const report = itemEvalResult.report || itemEvalResult;
    const badge = formatVerdictBadge(verdict);
    const sets = report.weapon_sets || [];
    const unparsed = report.unparsed_lines || [];

    return `
      <div class="subcard eval-result-card">
        <div class="card-header-row">
          <div>
            <strong>${escapeHtml(report.item_name || 'Evaluated Item')}</strong>
            <span class="muted">→ ${escapeHtml(report.resolved_slot || 'Unknown Slot')}</span>
            ${report.replaced_item ? `<span class="muted">(vs ${escapeHtml(report.replaced_item)})</span>` : ''}
          </div>
          <span class="badge badge-${badge.tone}">${badge.text}</span>
        </div>
        ${sets
          .map(
            (ws) => `
          <div class="ws-delta-row mono">
            <span class="badge badge-neutral">WS ${ws.weapon_set}</span>
            <span>DPS: <strong class="${(ws.dps?.full_dps?.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(ws.dps?.full_dps?.delta, ws.dps?.full_dps?.pct)}</strong></span>
            <span>EHP: <strong class="${(ws.max_hits?.total_ehp?.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(ws.max_hits?.total_ehp?.delta, ws.max_hits?.total_ehp?.pct)}</strong></span>
            <span>Phys: <strong>${formatSignedDelta(ws.max_hits?.physical?.delta)}</strong></span>
            <span>Res F/C/L/Ch: <strong>${formatSignedDelta(ws.resists?.fire?.delta)}/${formatSignedDelta(ws.resists?.cold?.delta)}/${formatSignedDelta(ws.resists?.lightning?.delta)}/${formatSignedDelta(ws.resists?.chaos?.delta)}</strong></span>
            <span>Spirit: <strong>${formatSignedDelta(ws.spirit?.spirit_unreserved?.delta)}</strong></span>
            ${ws.attributes && !ws.attributes.requirements_met_after ? `<span class="badge badge-bad">Attr Deficit: ${escapeHtml((ws.attributes.deficits_after || []).join(', '))}</span>` : ''}
          </div>
        `
          )
          .join('')}
        ${unparsed.length ? `<div class="alert alert-warn"><strong>Unparsed lines (${unparsed.length}):</strong><ul>${unparsed.map((u) => `<li><code>${escapeHtml(u)}</code></li>`).join('')}</ul></div>` : ''}
      </div>
    `;
  }

  function renderSupportReport() {
    if (!supportReport) return '';
    const rows = supportReport.rankings || [];
    return `
      <div class="subcard">
        <div class="card-header-row">
          <h3 class="subhead">Support Rankings · Group #${supportReport.group_index} (${escapeHtml(supportReport.group_label || 'Active')})</h3>
          <span class="muted mono">${supportReport.evaluated_count}/${supportReport.compatible_count} compatible</span>
        </div>
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr><th scope="col">#</th><th scope="col">Support</th><th scope="col">Full DPS Δ</th><th scope="col">Spirit</th><th scope="col">Mana/s</th><th scope="col">Flags</th></tr>
            </thead>
            <tbody>
              ${rows
                .map((r) => {
                  const cov = formatVerdictBadge(r.coverage_status || 'full');
                  const d = r.full_dps || r.combined_dps || {};
                  return `
                    <tr>
                      <td class="mono">${r.rank}</td>
                      <td>
                        <strong>${escapeHtml(r.name)}</strong>
                        <span class="badge badge-${cov.tone}">${cov.text}</span>
                      </td>
                      <td class="mono ${(d.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${formatSignedDelta(d.delta, d.pct)}</td>
                      <td class="mono">${r.spirit_cost_delta > 0 ? `-${r.spirit_cost_delta}` : '0'}</td>
                      <td class="mono">${formatSignedDelta(r.mana_per_second_cost?.delta)}</td>
                      <td>
                        ${r.conditional_padding ? `<span class="badge badge-warn" title="${escapeHtml((r.conditional_lines || []).join('; '))}">CONDITIONAL</span>` : ''}
                        ${!r.attributes_met_after ? `<span class="badge badge-bad">ATTR</span>` : ''}
                        ${!r.spirit_non_negative_after ? `<span class="badge badge-bad">SPIRIT</span>` : ''}
                      </td>
                    </tr>
                  `;
                })
                .join('')}
            </tbody>
          </table>
        </div>
      </div>
    `;
  }

  function renderSensitivityReport() {
    if (!sensitivityReport) return '';
    const probes = sensitivityReport.probes || [];
    return `
      <div class="subcard">
        <div class="card-header-row">
          <h3 class="subhead">Affix Sensitivity Weights (WS ${sensitivityReport.weapon_set})</h3>
          <span class="muted mono">Base DPS ${formatCompactNumber(sensitivityReport.baseline_full_dps)} · EHP ${formatCompactNumber(sensitivityReport.baseline_total_ehp)}</span>
        </div>
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr><th scope="col">#</th><th scope="col">Probe Affix</th><th scope="col">Axis</th><th scope="col">DPS Δ%</th><th scope="col">EHP Δ%</th><th scope="col">Phys Max Δ%</th></tr>
            </thead>
            <tbody>
              ${probes
                .map(
                  (p) => `
                <tr>
                  <td class="mono">${p.rank}</td>
                  <td><strong>${escapeHtml(p.label)}</strong><div class="muted small-code">${escapeHtml(p.mod_line)}</div></td>
                  <td><span class="badge badge-neutral">${escapeHtml(p.category)}</span></td>
                  <td class="mono ${(p.dps_gain_pct || 0) > 0 ? 'tone-good' : ''}">${Number(p.dps_gain_pct || 0).toFixed(2)}%</td>
                  <td class="mono ${(p.ehp_gain_pct || 0) > 0 ? 'tone-good' : ''}">${Number(p.ehp_gain_pct || 0).toFixed(2)}%</td>
                  <td class="mono">${Number(p.phys_max_hit_gain_pct || 0).toFixed(2)}%</td>
                </tr>
              `
                )
                .join('')}
            </tbody>
          </table>
        </div>
      </div>
    `;
  }

  function render() {
    if (!currentOverview) {
      container.innerHTML = `<div class="panel-empty">Select a character to view skills, support ranking, and gear.</div>`;
      return;
    }

    const skills = currentOverview.spec?.skills || [];
    const items = currentOverview.spec?.items || [];

    const skillsHtml = skills.length
      ? skills
          .map((grp, idx) => {
            const gNum = idx + 1;
            const label = grp.label || shortGemName(grp.gems?.[0] || {}) || `Group ${gNum}`;
            const roleLabel = formatSkillRole(grp.role);
            return `
              <div class="skill-group-card ${gNum === selectedGroupIndex ? 'selected' : ''}">
                <div class="skill-group-head">
                  <div>
                    <strong>#${gNum} ${escapeHtml(label)}</strong>
                    ${roleLabel ? `<span class="badge badge-neutral">${escapeHtml(roleLabel)}</span>` : ''}
                    ${grp.full_dps ? `<span class="badge badge-gold">FullDPS</span>` : ''}
                  </div>
                  <span class="mono muted">${escapeHtml(formatWeaponSetsLabel(grp.sets))}</span>
                </div>
                <div class="gem-pills">
                  ${(grp.gems || [])
                    .map(
                      (g, gi) => `
                    <span class="gem-pill ${gi === 0 ? 'active-gem' : 'support-gem'} ${g.enabled === false ? 'disabled' : ''}">
                      ${escapeHtml(shortGemName(g))}
                      <small class="mono">L${g.level || 1}${g.quality ? `/Q${g.quality}` : ''}</small>
                    </span>
                  `
                    )
                    .join('')}
                </div>
              </div>
            `;
          })
          .join('')
      : `<div class="panel-muted">No skill groups configured in spec.</div>`;

    const gearHtml = items.length
      ? `<div class="gear-grid">
          ${items
            .map((it) => {
              const parsed = parseRawItemHeader(it.raw || '');
              const rarityClass = `rarity-${parsed.rarity.toLowerCase()}`;
              const bodyLines = extractGearCardModLines(it.raw || '', parsed, 6);
              return `
                <div class="gear-card ${rarityClass}">
                  <div class="gear-card-head">
                    <span class="gear-slot">${escapeHtml(it.slot || it.key)}</span>
                    <span class="badge badge-neutral">${escapeHtml(parsed.rarity)}</span>
                  </div>
                  <div class="gear-name">${escapeHtml(parsed.title || parsed.baseName)}</div>
                  ${parsed.title ? `<div class="gear-base">${escapeHtml(parsed.baseName)}</div>` : ''}
                  <ul class="gear-mods">
                    ${bodyLines.map((l) => `<li>${escapeHtml(l)}</li>`).join('')}
                  </ul>
                </div>
              `;
            })
            .join('')}
        </div>`
      : `<div class="panel-muted">No equipped items in spec (evaluated against starter-gear templates).</div>`;

    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const drawerOpen = itemTesterOpen || loadingAction === 'item' || Boolean(itemEvalResult);

    container.innerHTML = `
      <div class="panel-stack">
        ${actionError ? `<div class="alert alert-bad" role="alert">${escapeHtml(actionError)}</div>` : ''}

        <div class="card">
          <div class="card-header-row">
            <h2 class="card-title">Skill Groups &amp; Optimization</h2>
            <div class="inline-join">
              <select class="select select-sm" data-support-group-select aria-label="Socket group for support ranking">
                ${skills.map((g, i) => `<option value="${i + 1}" ${i + 1 === selectedGroupIndex ? 'selected' : ''}>Group #${i + 1}: ${escapeHtml(g.label || shortGemName(g.gems?.[0] || {}))}</option>`).join('')}
              </select>
              <button type="button" class="btn btn-sm btn-primary" data-action="rank-supports" ${disabledAttr} ${loadingAction === 'supports' ? 'disabled' : ''}>
                ${loadingAction === 'supports' ? 'Ranking...' : 'Rank Supports'}
              </button>
              <button type="button" class="btn btn-sm" data-action="run-sensitivity" ${disabledAttr} ${loadingAction === 'sensitivity' ? 'disabled' : ''}>
                ${loadingAction === 'sensitivity' ? 'Probing...' : 'Affix Sensitivity'}
              </button>
            </div>
          </div>
          <div class="skills-list">${skillsHtml}</div>
          ${renderSupportReport()}
          ${renderSensitivityReport()}
        </div>

        <details class="card drawer-card" data-item-tester-drawer${drawerOpen ? ' open' : ''}>
          <summary class="drawer-summary">
            <span class="card-title">Raw PoE 2 Item Tester (Ctrl+C)</span>
            <span class="muted small-code">${itemEvalResult ? 'Result ready' : 'Paste clipboard item'}</span>
          </summary>
          <div class="drawer-body">
            <form class="item-eval-form" data-item-eval-form>
              <textarea class="textarea mono" rows="6" name="raw_text" placeholder="Paste raw PoE 2 Ctrl+C item text here (Item Class: ... / Rarity: ...)" ${isOffline ? 'disabled' : ''}>${escapeHtml(itemDraftText)}</textarea>
              <div class="form-row-between">
                <label class="inline-field">
                  <span>Override Slot</span>
                  <select class="select select-sm" name="slot" ${isOffline ? 'disabled' : ''}>
                    <option value="">Auto-detect from Item Class</option>
                    ${['Weapon 1', 'Weapon 2', 'Weapon 1 Swap', 'Weapon 2 Swap', 'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Amulet', 'Ring 1', 'Ring 2', 'Belt', 'Charm 1', 'Charm 2', 'Charm 3']
                      .map((s) => `<option value="${s}" ${itemDraftSlot === s ? 'selected' : ''}>${s}</option>`)
                      .join('')}
                  </select>
                </label>
                <button type="submit" class="btn btn-sm btn-gold" ${disabledAttr} ${loadingAction === 'item' ? 'disabled' : ''}>
                  ${loadingAction === 'item' ? 'Evaluating...' : 'Evaluate vs Equipped'}
                </button>
              </div>
            </form>
            ${renderItemEvalResult()}
          </div>
        </details>

        <div class="card">
          <h2 class="card-title">Equipped Gear (${items.length})</h2>
          ${gearHtml}
        </div>
      </div>
    `;

    const drawerEl = container.querySelector('[data-item-tester-drawer]');
    drawerEl?.addEventListener('toggle', () => {
      itemTesterOpen = drawerEl.open;
    });

    const groupSelect = container.querySelector('[data-support-group-select]');
    groupSelect?.addEventListener('change', () => {
      selectedGroupIndex = Number(groupSelect.value || 1);
    });

    container.querySelector('[data-action="rank-supports"]')?.addEventListener('click', async () => {
      if (isOffline || !onRankSupports) return;
      loadingAction = 'supports';
      actionError = null;
      render();
      try {
        supportReport = await onRankSupports({ group_index: selectedGroupIndex, top: 15 });
      } catch (err) {
        actionError = err.message || 'Support ranking failed';
      } finally {
        loadingAction = null;
        render();
      }
    });

    container.querySelector('[data-action="run-sensitivity"]')?.addEventListener('click', async () => {
      if (isOffline || !onRunSensitivity) return;
      loadingAction = 'sensitivity';
      actionError = null;
      render();
      try {
        sensitivityReport = await onRunSensitivity();
      } catch (err) {
        actionError = err.message || 'Sensitivity probe failed';
      } finally {
        loadingAction = null;
        render();
      }
    });

    const itemForm = container.querySelector('[data-item-eval-form]');
    itemForm?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onEvalItem) return;
      const fd = new FormData(itemForm);
      itemDraftText = String(fd.get('raw_text') || '');
      itemDraftSlot = String(fd.get('slot') || '');
      itemTesterOpen = true;
      if (!itemDraftText.trim()) {
        actionError = 'Paste PoE 2 item text before running evaluation.';
        render();
        return;
      }
      loadingAction = 'item';
      actionError = null;
      render();
      try {
        itemEvalResult = await onEvalItem({
          raw_text: itemDraftText,
          slot: itemDraftSlot || undefined,
        });
      } catch (err) {
        actionError = err.message || 'Item evaluation failed';
      } finally {
        loadingAction = null;
        render();
      }
    });
  }

  return {
    update(overview) {
      const prevSlug = currentOverview?.character?.slug || null;
      const nextSlug = overview?.character?.slug || null;
      currentOverview = overview;
      supportReport = null;
      sensitivityReport = null;
      itemEvalResult = null;
      actionError = null;
      if (prevSlug !== nextSlug) itemTesterOpen = false;
      render();
    },
  };
}
