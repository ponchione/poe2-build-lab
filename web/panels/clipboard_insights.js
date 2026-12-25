import { escapeHtml, formatSignedDelta } from '../core.js';

const CI_KIND_META = Object.freeze({
  waystone: { label: 'Waystone', badgeClass: 'badge-warn', renderBody: ciRenderWaystoneBody },
  precursor_tablet: { label: 'Tablet', badgeClass: 'badge-info', renderBody: ciRenderTabletBody },
  gem: { label: 'Gem', badgeClass: 'badge-accent', renderBody: ciRenderGemBody },
  uncut_gem: { label: 'Uncut Gem', badgeClass: 'badge-gold', renderBody: ciRenderUncutGemBody },
  socketable: { label: 'Socketable', badgeClass: 'badge-info', renderBody: ciRenderSocketableBody },
});

const CI_SEVERITY_META = Object.freeze({
  danger: { label: 'DANGER', badgeClass: 'badge-bad', toastTone: 'bad' },
  caution: { label: 'CAUTION', badgeClass: 'badge-warn', toastTone: 'warn' },
  good: { label: 'GOOD', badgeClass: 'badge-good', toastTone: 'good' },
  info: { label: 'INFO', badgeClass: 'badge-info', toastTone: 'info' },
});

const CI_UNCUT_ACTION_META = Object.freeze({
  cut_new: { label: 'CUT NEW', badgeClass: 'badge-good' },
  upgrade_tier: { label: 'UPGRADE TIER', badgeClass: 'badge-gold' },
  upgrade_level: { label: 'UPGRADE LVL', badgeClass: 'badge-accent' },
});

const ciArray = (value) => (Array.isArray(value) ? value : []);

function ciFormatTime(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return String(iso);
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function ciFormatSignedNum(val, suffix = '') {
  if (val === null || val === undefined || !Number.isFinite(Number(val))) return '0' + suffix;
  const n = Number(val);
  if (Math.abs(n) < 0.05) return `0${suffix}`;
  const rounded = Math.abs(n) >= 10 || Number.isInteger(n) ? Math.round(n) : Number(n.toFixed(1));
  return `${rounded > 0 ? '+' : ''}${rounded}${suffix}`;
}

function ciFormatResDeltaGroup(sim) {
  const parts = [];
  const entries = [
    ['F', sim.fire_res_delta],
    ['C', sim.cold_res_delta],
    ['L', sim.lightning_res_delta],
    ['Ch', sim.chaos_res_delta],
  ];
  for (const [k, v] of entries) {
    if (Math.abs(Number(v || 0)) >= 0.5) parts.push(`${k} ${ciFormatSignedNum(v, '%')}`);
  }
  if (Math.abs(Number(sim.spirit_delta || 0)) >= 0.5) {
    parts.push(`Spirit ${ciFormatSignedNum(sim.spirit_delta)}`);
  }
  return parts.length ? parts.join(' · ') : '—';
}

function ciRenderMetaDl(pairs) {
  const valid = pairs.filter(([, v]) => v !== null && v !== undefined && String(v) !== '');
  if (!valid.length) return '';
  return `<dl class="insight-meta-dl">${valid.map(([k, v]) => `<div class="insight-meta-item"><dt>${escapeHtml(k)}</dt><dd class="mono">${escapeHtml(String(v))}</dd></div>`).join('')}</dl>`;
}

function ciRenderList(rows) {
  return `<ul class="compact-list">${rows.join('')}</ul>`;
}

const ciRenderItem = (text) => `<li>${escapeHtml(text)}</li>`;

function ciRenderDisclosure(label, rows) {
  return rows.length ? `<details class="insight-disclosure"><summary>${label} (${rows.length})</summary>${ciRenderList(rows)}</details>` : '';
}

function ciRenderTable(tableId, { className, caption, headers, rows }) {
  const captionId = escapeHtml(tableId);
  return `<div tabindex="0" role="region" aria-labelledby="${captionId}" class="table-wrap insight-table-wrap">
        <table class="data-table ${className}">
          <caption id="${captionId}" class="visually-hidden">${caption}</caption>
          <thead><tr>${headers.map((header) => `<th scope="col">${header}</th>`).join('')}</tr></thead>
          <tbody>${rows.join('')}</tbody>
        </table>
      </div>`;
}

function ciRenderDeltaCell(change) {
  const { delta, pct } = change || {};
  return `<td class="mono ${(delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${escapeHtml(formatSignedDelta(delta, pct))}</td>`;
}

function ciRenderWaystoneBody(detail) {
  const ws = detail.waystone || {};
  const def = detail.defenses || {};
  const flagged = ciArray(detail.flagged_mods);
  const metaHtml = ciRenderMetaDl([
    ['Tier', ws.tier != null ? `T${ws.tier}` : null],
    ['Area', ws.area_level != null ? `Lv ${ws.area_level}` : null],
    ['Drop', ws.waystone_drop_chance_pct != null ? ciFormatSignedNum(ws.waystone_drop_chance_pct, '%') : null],
    ['Quant / Rarity', ws.item_quantity_pct != null || ws.item_rarity_pct != null ? `${ws.item_quantity_pct ?? 0}% / ${ws.item_rarity_pct ?? 0}%` : null],
    ['Pack Size', ws.pack_size_pct != null ? `+${ws.pack_size_pct}%` : null],
    ['Revives', ws.revives_available],
    ['Overcaps F/C/L', def.fire_res != null ? `${Math.round(def.fire_overcap || 0)}/${Math.round(def.cold_overcap || 0)}/${Math.round(def.lightning_overcap || 0)}%` : null],
    ['Mods', `${detail.danger_count || 0} danger · ${detail.caution_count || 0} caution · ${detail.safe_mod_count || 0} safe`],
  ]);

  const compoundHtml = ciArray(detail.compound_warnings)
    .map((w) => `<div class="alert alert-bad" role="alert">${escapeHtml(w)}</div>`)
    .join('');

  const flaggedHtml = flagged.length
    ? `<ul class="insight-mod-list">${flagged.map((m) => {
        const sev = String(m.severity || 'caution').toLowerCase();
        const badgeClass = sev === 'danger' ? 'badge-bad' : 'badge-warn';
        const affix = m.modmap_affix ? ` <span class="muted small-code">[${escapeHtml(m.modmap_affix)}]</span>` : '';
        return `<li class="insight-mod-row insight-mod-${escapeHtml(sev)}"><div class="insight-mod-head"><span class="badge ${badgeClass}">${escapeHtml(sev.toUpperCase())}</span><strong>${escapeHtml(m.mod_line)}</strong>${affix}</div><p class="insight-mod-reason">${escapeHtml(m.explanation)}</p></li>`;
      }).join('')}</ul>`
    : `<p class="muted small-code">No build-breaking or cautionary modifiers detected against current PoB2 defenses.</p>`;

  const flaggedNorms = new Set(flagged.map((m) => String(m.mod_line || '').toLowerCase()));
  const otherModRows = ciArray(ws.mods)
    .filter((m) => !flaggedNorms.has(String(m.normalized || '').toLowerCase()))
    .map((m) => `<li>${escapeHtml(m.normalized)}${m.affix_name ? ` <span class="muted small-code">(${escapeHtml(m.affix_name)})</span>` : ''}</li>`);

  return `${metaHtml}${compoundHtml}${flaggedHtml}${ciRenderDisclosure('Safe / Unflagged Modifiers', otherModRows)}`;
}

function ciRenderTabletBody(detail) {
  const metaHtml = ciRenderMetaDl([
    ['Type', detail.tablet_type],
    ['Rarity', detail.rarity],
    ['Uses', detail.uses_remaining],
    ['Maps in Range', detail.maps_in_range],
    ['Item Level', detail.item_level],
    ['Corrupted', detail.corrupted ? 'Yes' : null],
  ]);
  const mods = [...ciArray(detail.implicit_mods).map((m) => `[implicit] ${m}`), ...ciArray(detail.explicit_mods)];
  const modsHtml = mods.length
    ? ciRenderList(mods.map(ciRenderItem))
    : `<p class="muted small-code">No explicit tablet modifiers parsed.</p>`;
  return `${metaHtml}${modsHtml}`;
}

function ciRenderGemBody(detail) {
  const p = detail.parsed || {};
  const matches = ciArray(detail.planned_matches);
  const probe = detail.support_probe;
  const tier = p.tier ?? (detail.db_match?.tier || null);
  const metaHtml = ciRenderMetaDl([
    ['Kind', p.gem_kind],
    ['Level / Quality', `Lv ${p.level || 1}${p.quality ? ` / ${p.quality}%` : ''}`],
    ['Sockets', p.sockets],
    ['Tier', tier != null ? `T${tier}` : null],
    ['Spirit', p.spirit_reservation],
    ['Status', String(detail.status || '').replace(/_/g, ' ')],
  ]);
  const matchesHtml = matches.length
    ? `<ul class="insight-mod-list">${matches.map((m) => {
        const liveStr = m.in_live
          ? `Live Lv ${m.live_level ?? 1}${m.live_quality ? `/${m.live_quality}%` : ''}`
          : 'Not equipped in live.toml';
        const fam = m.same_family_upgrade_from ? ` · upgrades ${m.same_family_upgrade_from}` : '';
        return `<li class="insight-mod-row"><div class="insight-mod-head"><span class="badge badge-info">#${m.group_index} ${escapeHtml(m.group_label)}</span><strong>${escapeHtml(m.active_name)}</strong></div><p class="insight-mod-reason">Planned Lv ${m.planned_level}/${m.planned_quality}% · ${escapeHtml(liveStr)}${escapeHtml(fam)}</p></li>`;
      }).join('')}</ul>`
    : '';
  const probeHtml = probe
    ? `<div class="alert ${probe.compatible && probe.coverage_verified && (probe.dps_delta_pct || 0) > 0 ? '' : 'alert-warn'}"><strong>PoB2 Support Probe (#${probe.group_index} ${escapeHtml(probe.active_name)}):</strong> ${escapeHtml(probe.note)}</div>`
    : '';
  return `${metaHtml}${matchesHtml}${probeHtml}`;
}

function ciRenderUncutGemBody(detail, tableId) {
  const p = detail.parsed || {};
  const recs = ciArray(detail.recommendations);
  const tierLabel = `${p.gem_kind === 'support' ? 'Tier' : 'Level'} ${p.level_or_tier || 1}`;
  const metaHtml = ciRenderMetaDl([
    ['Uncut Type', p.name || p.gem_kind],
    ['Cut Budget', tierLabel],
    ['Baseline', detail.has_live_spec ? 'Planned vs Live' : 'Planned Spec'],
    ['Matches', `${recs.length} actionable`],
  ]);
  const tableHtml = recs.length
    ? ciRenderTable(tableId, {
        className: 'insight-uncut-table',
        caption: 'Uncut gem recommendations',
        headers: ['Action', 'Gem', 'Group', 'Reason'],
        rows: recs.map((r) => {
          const act = CI_UNCUT_ACTION_META[r.action] || { label: String(r.action || 'CUT').toUpperCase(), badgeClass: 'badge-info' };
          const attrTag = r.attr ? ` <span class="muted small-code">(${escapeHtml(r.attr)} T${r.gem_tier || 0})</span>` : '';
          return `<tr><td><span class="badge ${act.badgeClass}">${escapeHtml(act.label)}</span></td><th scope="row"><strong>${escapeHtml(r.gem_name)}</strong>${attrTag}</th><td class="small-code">${r.group_index ? `#${r.group_index} ` : ''}${escapeHtml(r.group_label)}</td><td>${escapeHtml(r.reason)}</td></tr>`;
        }),
      })
    : `<p class="muted small-code">No planned gems need cutting or upgrading at ${escapeHtml(tierLabel)}.</p>`;
  const satisfiedHtml = ciRenderDisclosure('Already Satisfied', ciArray(detail.already_satisfied).map(ciRenderItem));
  const unlocksHtml = ciRenderDisclosure('Higher-Tier Planned Unlocks', ciArray(detail.future_unlocks).map(ciRenderItem));
  return `${metaHtml}${tableHtml}${satisfiedHtml}${unlocksHtml}`;
}

function ciRenderSocketableBody(detail, tableId) {
  const sims = ciArray(detail.slot_simulations);
  const metaHtml = ciRenderMetaDl([
    ['Socketable', detail.parsed?.name],
    ['Type', detail.db_rune?.mod_type || 'Socketable'],
    ['Weapon Set', detail.weapon_set ? `WS ${detail.weapon_set}` : null],
    ['Best Slot', detail.best_slot || 'None'],
  ]);
  const warnHtml = ciArray(detail.warnings).map((w) => `<div class="alert alert-warn">${escapeHtml(w)}</div>`).join('');
  const tableHtml = sims.length
    ? ciRenderTable(tableId, {
        className: 'insight-rune-table',
        caption: 'PoB2 rune socket slot simulations',
        headers: ['Slot', 'DPS Δ', 'EHP Δ', 'Phys Max Δ', 'Res / Spirit Δ'],
        rows: sims.map((s, idx) => {
          const modeTag = s.replaced_rune ? `replaces ${s.replaced_rune}` : s.socket_mode === 'fill_open' ? 'open socket' : 'add socket';
          const bestTag = idx === 0 && detail.best_slot === s.slot ? `<span class="badge badge-gold">BEST</span> ` : '';
          const unpTag = ciArray(s.unparsed_lines).length ? ` <span class="badge badge-warn">UNPARSED</span>` : '';
          return `<tr><th scope="row">${bestTag}<strong>${escapeHtml(s.slot)}</strong>${unpTag}<div class="muted small-code">${escapeHtml(s.item_name)} · ${escapeHtml(modeTag)}</div><div class="muted small-code">${escapeHtml((s.applied_lines || []).join(' · '))}</div></th>${ciRenderDeltaCell(s.dps_delta)}${ciRenderDeltaCell(s.ehp_delta)}${ciRenderDeltaCell(s.phys_max_hit_delta)}<td class="mono small-code">${escapeHtml(ciFormatResDeltaGroup(s))}</td></tr>`;
        }),
      })
    : `<p class="muted small-code">No eligible equipped items matched this socketable on WS ${escapeHtml(String(detail.weapon_set || 1))}.</p>`;
  return `${metaHtml}${warnHtml}${tableHtml}`;
}

export function formatClipboardInsightNotification(insight) {
  if (!insight || typeof insight !== 'object') {
    return { message: 'Clipboard insight ready', tone: 'info' };
  }
  const sev = CI_SEVERITY_META[String(insight.severity || 'info').toLowerCase()] || CI_SEVERITY_META.info;
  const headline = String(insight.headline || 'Clipboard Insight').trim();
  const summary = String(insight.summary || '').trim();
  const showSummary = summary && !headline.includes(summary) && summary.length <= 110;
  return {
    message: showSummary ? `${headline} · ${summary}` : headline,
    tone: sev.toastTone,
  };
}

export function renderClipboardInsightCardHtml(insight, { idPrefix = 'ci' } = {}) {
  if (!insight || typeof insight !== 'object') return '';
  const kind = String(insight.kind || insight.detail?.kind || 'info').toLowerCase();
  const sevKey = String(insight.severity || 'info').toLowerCase();
  const kindMeta = CI_KIND_META[kind] || { label: kind || 'Clipboard', badgeClass: 'badge-neutral' };
  const sevMeta = CI_SEVERITY_META[sevKey] || CI_SEVERITY_META.info;
  const safeId = String(insight.id || 'item').replace(/[^a-zA-Z0-9_-]/g, '');
  const tableId = `${idPrefix}-tbl-${safeId}`;
  const bodyHtml = kindMeta.renderBody?.(insight.detail || {}, tableId) ?? '';

  const timeStr = ciFormatTime(insight.timestamp);
  return `
    <article class="insight-card insight-sev-${escapeHtml(sevKey)}" data-insight-card="${escapeHtml(String(insight.id || ''))}" data-insight-kind="${escapeHtml(kind)}">
      <header class="insight-card-header">
        <div class="insight-card-title-row">
          <span class="badge ${sevMeta.badgeClass}">${escapeHtml(sevMeta.label)}</span>
          <span class="badge ${kindMeta.badgeClass}">${escapeHtml(kindMeta.label)}</span>
          <h3 class="insight-card-title">${escapeHtml(insight.headline || 'Clipboard Insight')}</h3>
        </div>
        ${timeStr ? `<time class="muted mono small-code" datetime="${escapeHtml(String(insight.timestamp || ''))}">${escapeHtml(timeStr)}</time>` : ''}
      </header>
      <div class="insight-card-content">
        ${insight.summary ? `<p class="insight-card-summary">${escapeHtml(insight.summary)}</p>` : ''}
        ${bodyHtml}
      </div>
    </article>
  `;
}
