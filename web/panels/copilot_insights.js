import { escapeHtml, formatSignedDelta } from '../core.js';

const CI_KIND_META = Object.freeze({
  waystone: { label: 'Waystone', badgeClass: 'badge-warn' },
  precursor_tablet: { label: 'Tablet', badgeClass: 'badge-info' },
  gem: { label: 'Gem', badgeClass: 'badge-accent' },
  uncut_gem: { label: 'Uncut Gem', badgeClass: 'badge-gold' },
  socketable: { label: 'Socketable', badgeClass: 'badge-info' },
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

function ciRenderWaystoneBody(detail) {
  const ws = detail?.waystone || {};
  const def = detail?.defenses || {};
  const flagged = Array.isArray(detail?.flagged_mods) ? detail.flagged_mods : [];
  const compounds = Array.isArray(detail?.compound_warnings) ? detail.compound_warnings : [];
  const allMods = Array.isArray(ws.mods) ? ws.mods : [];
  const metaHtml = ciRenderMetaDl([
    ['Tier', ws.tier != null ? `T${ws.tier}` : null],
    ['Area', ws.area_level != null ? `Lv ${ws.area_level}` : null],
    ['Drop', ws.waystone_drop_chance_pct != null ? `${ciFormatSignedNum(ws.waystone_drop_chance_pct, '%')}` : null],
    ['Quant / Rarity', ws.item_quantity_pct != null || ws.item_rarity_pct != null ? `${ws.item_quantity_pct ?? 0}% / ${ws.item_rarity_pct ?? 0}%` : null],
    ['Pack Size', ws.pack_size_pct != null ? `+${ws.pack_size_pct}%` : null],
    ['Revives', ws.revives_available != null ? `${ws.revives_available}` : null],
    ['Overcaps F/C/L', def.fire_res != null ? `${Math.round(def.fire_overcap || 0)}/${Math.round(def.cold_overcap || 0)}/${Math.round(def.lightning_overcap || 0)}%` : null],
    ['Mods', `${detail.danger_count || 0} danger · ${detail.caution_count || 0} caution · ${detail.safe_mod_count || 0} safe`],
  ]);

  const compoundHtml = compounds.length
    ? compounds.map((w) => `<div class="alert alert-bad" role="alert">${escapeHtml(w)}</div>`).join('')
    : '';

  const flaggedHtml = flagged.length
    ? `<ul class="insight-mod-list">${flagged.map((m) => {
        const sev = String(m.severity || 'caution').toLowerCase();
        const badgeClass = sev === 'danger' ? 'badge-bad' : 'badge-warn';
        const affix = m.modmap_affix ? ` <span class="muted small-code">[${escapeHtml(m.modmap_affix)}]</span>` : '';
        return `<li class="insight-mod-row insight-mod-${escapeHtml(sev)}"><div class="insight-mod-head"><span class="badge ${badgeClass}">${escapeHtml(sev.toUpperCase())}</span><strong>${escapeHtml(m.mod_line)}</strong>${affix}</div><p class="insight-mod-reason">${escapeHtml(m.explanation)}</p></li>`;
      }).join('')}</ul>`
    : `<p class="muted small-code">No build-breaking or cautionary modifiers detected against current PoB2 defenses.</p>`;

  const flaggedNorms = new Set(flagged.map((m) => String(m.mod_line || '').toLowerCase()));
  const otherMods = allMods.filter((m) => !flaggedNorms.has(String(m.normalized || '').toLowerCase()));
  const otherModsHtml = otherMods.length
    ? `<details class="insight-disclosure"><summary>Safe / Unflagged Modifiers (${otherMods.length})</summary><ul class="compact-list">${otherMods.map((m) => `<li>${escapeHtml(m.normalized)}${m.affix_name ? ` <span class="muted small-code">(${escapeHtml(m.affix_name)})</span>` : ''}</li>`).join('')}</ul></details>`
    : '';

  return `${metaHtml}${compoundHtml}${flaggedHtml}${otherModsHtml}`;
}

function ciRenderTabletBody(detail) {
  const imp = Array.isArray(detail?.implicit_mods) ? detail.implicit_mods : [];
  const exp = Array.isArray(detail?.explicit_mods) ? detail.explicit_mods : [];
  const metaHtml = ciRenderMetaDl([
    ['Type', detail?.tablet_type],
    ['Rarity', detail?.rarity],
    ['Uses', detail?.uses_remaining != null ? `${detail.uses_remaining}` : null],
    ['Maps in Range', detail?.maps_in_range != null ? `${detail.maps_in_range}` : null],
    ['Item Level', detail?.item_level != null ? `${detail.item_level}` : null],
    ['Corrupted', detail?.corrupted ? 'Yes' : null],
  ]);
  const all = [...imp.map((m) => `[implicit] ${m}`), ...exp];
  const modsHtml = all.length
    ? `<ul class="compact-list">${all.map((m) => `<li>${escapeHtml(m)}</li>`).join('')}</ul>`
    : `<p class="muted small-code">No explicit tablet modifiers parsed.</p>`;
  return `${metaHtml}${modsHtml}`;
}

function ciRenderGemBody(detail) {
  const p = detail?.parsed || {};
  const matches = Array.isArray(detail?.planned_matches) ? detail.planned_matches : [];
  const probe = detail?.support_probe || null;
  const metaHtml = ciRenderMetaDl([
    ['Kind', p.gem_kind],
    ['Level / Quality', `Lv ${p.level || 1}${p.quality ? ` / ${p.quality}%` : ''}`],
    ['Sockets', p.sockets != null ? `${p.sockets}` : null],
    ['Tier', p.tier != null ? `T${p.tier}` : detail?.db_match?.tier ? `T${detail.db_match.tier}` : null],
    ['Spirit', p.spirit_reservation != null ? `${p.spirit_reservation}` : null],
    ['Status', String(detail?.status || '').replace(/_/g, ' ')],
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
  const p = detail?.parsed || {};
  const recs = Array.isArray(detail?.recommendations) ? detail.recommendations : [];
  const sat = Array.isArray(detail?.already_satisfied) ? detail.already_satisfied : [];
  const fut = Array.isArray(detail?.future_unlocks) ? detail.future_unlocks : [];
  const tierLabel = p.gem_kind === 'support' ? `Tier ${p.level_or_tier || 1}` : `Level ${p.level_or_tier || 1}`;
  const metaHtml = ciRenderMetaDl([
    ['Uncut Type', p.name || p.gem_kind],
    ['Cut Budget', tierLabel],
    ['Baseline', detail?.has_live_spec ? 'Planned vs Live' : 'Planned Spec'],
    ['Matches', `${recs.length} actionable`],
  ]);
  const tableHtml = recs.length
    ? `<div tabindex="0" role="region" aria-labelledby="${escapeHtml(tableId)}" class="table-wrap insight-table-wrap">
        <table class="data-table insight-uncut-table">
          <caption id="${escapeHtml(tableId)}" class="visually-hidden">Uncut gem recommendations</caption>
          <thead><tr><th scope="col">Action</th><th scope="col">Gem</th><th scope="col">Group</th><th scope="col">Reason</th></tr></thead>
          <tbody>${recs.map((r) => {
            const act = CI_UNCUT_ACTION_META[r.action] || { label: String(r.action || 'CUT').toUpperCase(), badgeClass: 'badge-info' };
            const attrTag = r.attr ? ` <span class="muted small-code">(${escapeHtml(r.attr)} T${r.gem_tier || 0})</span>` : '';
            return `<tr><td><span class="badge ${act.badgeClass}">${escapeHtml(act.label)}</span></td><th scope="row"><strong>${escapeHtml(r.gem_name)}</strong>${attrTag}</th><td class="small-code">${r.group_index ? `#${r.group_index} ` : ''}${escapeHtml(r.group_label)}</td><td>${escapeHtml(r.reason)}</td></tr>`;
          }).join('')}</tbody>
        </table>
      </div>`
    : `<p class="muted small-code">No planned gems need cutting or upgrading at ${escapeHtml(tierLabel)}.</p>`;
  const extraParts = [];
  if (sat.length) {
    extraParts.push(`<details class="insight-disclosure"><summary>Already Satisfied (${sat.length})</summary><ul class="compact-list">${sat.map((s) => `<li>${escapeHtml(s)}</li>`).join('')}</ul></details>`);
  }
  if (fut.length) {
    extraParts.push(`<details class="insight-disclosure"><summary>Higher-Tier Planned Unlocks (${fut.length})</summary><ul class="compact-list">${fut.map((s) => `<li>${escapeHtml(s)}</li>`).join('')}</ul></details>`);
  }
  return `${metaHtml}${tableHtml}${extraParts.join('')}`;
}

function ciRenderSocketableBody(detail, tableId) {
  const p = detail?.parsed || {};
  const sims = Array.isArray(detail?.slot_simulations) ? detail.slot_simulations : [];
  const warns = Array.isArray(detail?.warnings) ? detail.warnings : [];
  const metaHtml = ciRenderMetaDl([
    ['Socketable', p.name],
    ['Type', detail?.db_rune?.mod_type || 'Socketable'],
    ['Weapon Set', detail?.weapon_set ? `WS ${detail.weapon_set}` : null],
    ['Best Slot', detail?.best_slot || 'None'],
  ]);
  const warnHtml = warns.map((w) => `<div class="alert alert-warn">${escapeHtml(w)}</div>`).join('');
  const tableHtml = sims.length
    ? `<div tabindex="0" role="region" aria-labelledby="${escapeHtml(tableId)}" class="table-wrap insight-table-wrap">
        <table class="data-table insight-rune-table">
          <caption id="${escapeHtml(tableId)}" class="visually-hidden">PoB2 rune socket slot simulations</caption>
          <thead><tr><th scope="col">Slot</th><th scope="col">DPS Δ</th><th scope="col">EHP Δ</th><th scope="col">Phys Max Δ</th><th scope="col">Res / Spirit Δ</th></tr></thead>
          <tbody>${sims.map((s, idx) => {
            const dps = s.dps_delta || {};
            const ehp = s.ehp_delta || {};
            const phys = s.phys_max_hit_delta || {};
            const modeTag = s.replaced_rune ? `replaces ${s.replaced_rune}` : s.socket_mode === 'fill_open' ? 'open socket' : 'add socket';
            const bestTag = idx === 0 && detail?.best_slot === s.slot ? `<span class="badge badge-gold">BEST</span> ` : '';
            const unpTag = Array.isArray(s.unparsed_lines) && s.unparsed_lines.length ? ` <span class="badge badge-warn">UNPARSED</span>` : '';
            return `<tr><th scope="row">${bestTag}<strong>${escapeHtml(s.slot)}</strong>${unpTag}<div class="muted small-code">${escapeHtml(s.item_name)} · ${escapeHtml(modeTag)}</div><div class="muted small-code">${escapeHtml((s.applied_lines || []).join(' · '))}</div></th><td class="mono ${(dps.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${escapeHtml(formatSignedDelta(dps.delta, dps.pct))}</td><td class="mono ${(ehp.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${escapeHtml(formatSignedDelta(ehp.delta, ehp.pct))}</td><td class="mono ${(phys.delta || 0) >= 0 ? 'tone-good' : 'tone-bad'}">${escapeHtml(formatSignedDelta(phys.delta, phys.pct))}</td><td class="mono small-code">${escapeHtml(ciFormatResDeltaGroup(s))}</td></tr>`;
          }).join('')}</tbody>
        </table>
      </div>`
    : `<p class="muted small-code">No eligible equipped items matched this socketable on WS ${escapeHtml(String(detail?.weapon_set || 1))}.</p>`;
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

export function mergeClipboardInsight(list, insight, maxItems = 20) {
  const prev = Array.isArray(list) ? list : [];
  if (!insight || typeof insight !== 'object') return prev.slice(0, maxItems);
  const id = String(insight.id || '');
  const filtered = id ? prev.filter((item) => String(item?.id || '') !== id) : prev;
  return [insight, ...filtered].slice(0, maxItems);
}

export function renderClipboardInsightCardHtml(insight, { idPrefix = 'ci' } = {}) {
  if (!insight || typeof insight !== 'object') return '';
  const kind = String(insight.kind || insight.detail?.kind || 'info').toLowerCase();
  const sevKey = String(insight.severity || 'info').toLowerCase();
  const kindMeta = CI_KIND_META[kind] || { label: kind || 'Clipboard', badgeClass: 'badge-neutral' };
  const sevMeta = CI_SEVERITY_META[sevKey] || CI_SEVERITY_META.info;
  const safeId = String(insight.id || 'item').replace(/[^a-zA-Z0-9_-]/g, '');
  const tableId = `${idPrefix}-tbl-${safeId}`;
  const detail = insight.detail || {};

  let bodyHtml = '';
  if (kind === 'waystone') bodyHtml = ciRenderWaystoneBody(detail);
  else if (kind === 'precursor_tablet') bodyHtml = ciRenderTabletBody(detail);
  else if (kind === 'gem') bodyHtml = ciRenderGemBody(detail);
  else if (kind === 'uncut_gem') bodyHtml = ciRenderUncutGemBody(detail, tableId);
  else if (kind === 'socketable') bodyHtml = ciRenderSocketableBody(detail, tableId);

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

export function createClipboardInsightsController({
  isOffline = false,
  onInspectClipboard = null,
  onRender = null,
} = {}) {
  let insights = [];
  let inspectDrawerOpen = false;
  let inspectDraft = '';
  let inspecting = false;
  let inspectError = null;
  let lastItemBanner = null;

  function renderSectionHtml({ activeSlug = null, msLabel = 'Endgame' } = {}) {
    const visible = insights.filter((it) => !it?.slug || !activeSlug || it.slug === activeSlug);
    const disabledAttr = isOffline ? 'disabled title="Disabled in Offline Snapshot mode"' : '';
    const openAttr = inspectDrawerOpen || Boolean(inspectError) || inspecting ? ' open' : '';
    const feedHtml = visible.length
      ? `<div class="insight-list">${visible.map((it) => renderClipboardInsightCardHtml(it)).join('')}</div>`
      : `<div class="panel-muted">Copy any Waystone, Precursor Tablet, Skill/Support Gem, Uncut Gem, or Rune/Soul Core in PoE 2 (<code>Ctrl+C</code> / <code>Ctrl+Alt+C</code>) for live character-aware analysis — or paste below.</div>`;

    return `
      <section class="card" aria-labelledby="clipboard-insights-heading" data-clipboard-insights-card>
        <div class="card-header-row">
          <h2 id="clipboard-insights-heading" class="card-title">Clipboard Intelligence (${visible.length})</h2>
          <div class="inline-join">
            ${visible.length > 0 ? `<button type="button" class="btn btn-xs" data-clear-insights>Clear Feed</button>` : ''}
            <span class="muted small-code">Waystones · Gems · Runes</span>
          </div>
        </div>
        ${lastItemBanner ? `<div class="alert" role="status">${escapeHtml(lastItemBanner)}</div>` : ''}
        ${feedHtml}
        <details class="insight-paste-drawer" data-clipboard-inspect-drawer${openAttr}>
          <summary class="drawer-summary">
            <span>Paste &amp; Inspect Clipboard (Ctrl+C / Ctrl+Alt+C)</span>
            <span class="muted small-code">${escapeHtml(msLabel)} · Waystone, Gem, Uncut Gem, Rune, Tablet, or Gear</span>
          </summary>
          <div class="drawer-body">
            ${inspectError ? `<div class="alert alert-bad" role="alert">${escapeHtml(inspectError)}</div>` : ''}
            <form class="item-eval-form" data-clipboard-inspect-form>
              <label class="field">
                <span>Raw PoE 2 Clipboard Text</span>
                <textarea class="textarea mono" rows="5" name="raw_text" placeholder="Paste PoE 2 Ctrl+C / Ctrl+Alt+C text for a Waystone, Precursor Tablet, Skill/Support Gem, Uncut Gem, Rune/Soul Core, or equippable item..." ${isOffline ? 'disabled' : ''}>${escapeHtml(inspectDraft)}</textarea>
              </label>
              <div class="form-row-end">
                <button type="submit" class="btn btn-sm btn-gold" ${disabledAttr} ${inspecting ? 'disabled' : ''}>
                  ${inspecting ? 'Inspecting...' : 'Inspect Clipboard'}
                </button>
              </div>
            </form>
          </div>
        </details>
      </section>
    `;
  }

  function bindEvents(container) {
    if (!container) return;
    const drawer = container.querySelector('[data-clipboard-inspect-drawer]');
    drawer?.addEventListener('toggle', () => {
      inspectDrawerOpen = drawer.open;
    });
    container.querySelector('[data-clear-insights]')?.addEventListener('click', () => {
      insights = [];
      lastItemBanner = null;
      onRender?.();
    });
    const form = container.querySelector('[data-clipboard-inspect-form]');
    form?.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (isOffline || !onInspectClipboard || inspecting) return;
      const fd = new FormData(form);
      inspectDraft = String(fd.get('raw_text') || '');
      if (!inspectDraft.trim()) {
        inspectError = 'Paste PoE 2 clipboard text before inspecting.';
        inspectDrawerOpen = true;
        onRender?.();
        return;
      }
      inspecting = true;
      inspectError = null;
      lastItemBanner = null;
      inspectDrawerOpen = true;
      onRender?.();
      try {
        const resp = await onInspectClipboard({ raw_text: inspectDraft });
        if (resp?.result_kind === 'insight' && resp.insight) {
          insights = mergeClipboardInsight(insights, resp.insight);
          inspectDraft = '';
          inspectDrawerOpen = false;
        } else if (resp?.result_kind === 'item' && resp.item_eval) {
          const itemName = resp.item_eval.report?.item_name || resp.item_eval.record?.item_name || 'Item';
          const verdict = String(resp.item_eval.verdict || 'evaluated').toUpperCase();
          lastItemBanner = `Gear evaluated (${verdict}): ${itemName} — logged in Loot Evaluation History below.`;
          inspectDraft = '';
          inspectDrawerOpen = false;
        }
      } catch (err) {
        inspectError = err?.message || 'Clipboard inspection failed';
      } finally {
        inspecting = false;
        onRender?.();
      }
    });
  }

  return {
    setInsights(nextList) {
      insights = Array.isArray(nextList) ? nextList.slice(0, 20) : [];
    },
    addInsight(insight) {
      insights = mergeClipboardInsight(insights, insight);
    },
    getInsights: () => insights,
    renderSectionHtml,
    bindEvents,
  };
}
