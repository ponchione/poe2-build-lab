import { ApiError, fetchJson } from './api.js';
import { getActiveClientLogger } from './client_log.js';
import { escapeHtml, formatAscendancyName, formatCompactNumber, formatVerdictBadge } from './core.js';
import { formatBaselineProvenance } from './live_state.js';

export const COMPANION_SSE_EVENTS = Object.freeze([
  'companion_state', 'loot_eval', 'clipboard_insight', 'live_updated', 'share_code_detected',
  'zone_entered', 'quest_zone', 'level_up', 'player_slain',
  'death_updated', 'upstream_status', 'build_auto_installed', 'hot_reload',
]);

function createDefaultUpstreamStatus() {
  return {
    checking: false, applying: false, update_available: false,
    current_pob2_rev: '', remote_pob2_rev: null,
    current_skilltree_rev: '', remote_skilltree_rev: null,
    checked_at: null, qualification_report: null, last_error: null,
  };
}

export function createDefaultCompanionState() {
  return {
    companion_mode: false, watch_enabled: false, clipboard_mode: 'evaluate',
    auto_install_build: false, client_log_enabled: false,
    hud_overlay_enabled: false, audio_cues_enabled: false,
    hud_corner: 'top_right', hud_backend_available: false, poe2_display: null,
    client_txt_path: null, client_log_attached: false,
    current_zone: null, active_quest_zone: null,
    pending_share_code: null, pending_death: null, pending_new_character: null,
    last_auto_install: null, last_error: null, recent_insights: [],
    upstream: createDefaultUpstreamStatus(),
  };
}

function parseCompanionSseJson(raw) {
  if (raw === undefined || raw === null || raw === '') return null;
  if (typeof raw !== 'string') return raw;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export function applyCompanionSseEvent(prevState, eventName, payload) {
  const base = prevState
    ? {
        ...createDefaultCompanionState(),
        ...prevState,
        upstream: { ...createDefaultUpstreamStatus(), ...(prevState.upstream || {}) },
      }
    : createDefaultCompanionState();

  if (!payload || typeof payload !== 'object') return base;

  switch (eventName) {
    case 'companion_state':
      return { ...base, ...payload, upstream: { ...base.upstream, ...(payload.upstream || {}) } };
    case 'share_code_detected':
      return { ...base, pending_share_code: payload };
    case 'zone_entered': {
      const keepQuest = base.active_quest_zone?.area_id === payload.area_id ? base.active_quest_zone : null;
      return { ...base, current_zone: payload, active_quest_zone: keepQuest };
    }
    case 'quest_zone':
      return { ...base, active_quest_zone: payload };
    case 'player_slain':
      return { ...base, pending_death: payload };
    case 'death_updated': {
      const updatedId = payload?.entry?.id || payload?.entry?.timestamp_utc || null;
      const matchesPending = updatedId && base.pending_death?.death_id === updatedId;
      return matchesPending ? { ...base, pending_death: null } : base;
    }
    case 'upstream_status':
      return { ...base, upstream: { ...base.upstream, ...payload } };
    case 'build_auto_installed':
      return { ...base, last_auto_install: payload };
    case 'clipboard_insight': {
      const prev = Array.isArray(base.recent_insights) ? base.recent_insights : [];
      const id = String(payload.id || '');
      const next = [payload, ...(id ? prev.filter((item) => String(item?.id || '') !== id) : prev)].slice(0, 20);
      return { ...base, recent_insights: next, last_error: null };
    }
    case 'loot_eval':
    case 'live_updated':
      return { ...base, last_error: null };
    case 'level_up':
    default:
      return base;
  }
}

function formatCompanionSignedPct(val) {
  if (val === null || val === undefined || Number.isNaN(Number(val))) return null;
  const n = Number(val);
  return `${n >= 0 ? '+' : ''}${n.toFixed(1)}%`;
}

export function hasCompanionAlert(status) {
  if (!status) return false;
  return Boolean(
    status.upstream?.update_available ||
      status.pending_share_code ||
      status.pending_death || status.pending_new_character ||
      status.last_error
  );
}

export function getCompanionIndicator(status, connectionState = 'connecting', mode = 'live') {
  if (mode === 'offline') return { dotClass: 'status-offline', label: 'Offline', tone: 'warn' };
  if (connectionState === 'stopped') return { dotClass: 'status-bad', label: 'Stopped', tone: 'bad' };
  if (connectionState === 'reconnecting' || connectionState === 'closed') {
    return { dotClass: 'status-warn', label: 'Reconnecting', tone: 'warn' };
  }
  if (status?.watch_enabled || status?.client_log_attached) {
    return { dotClass: 'status-live', label: 'Live', tone: 'good' };
  }
  return { dotClass: 'status-idle', label: 'Idle', tone: 'neutral' };
}

export const ZONE_TAG_BADGES = Object.freeze({
  pinnacle: 'Pinnacle', trial_sekhemas: 'Sekhemas', trial_chaos: 'Chaos',
  conqueror: 'Conqueror', map: 'Map', hideout: 'Hideout',
});

export function formatCompanionZone(zone) {
  if (!zone) return null;
  const label = String(zone.area_name || zone.area_id || '').trim();
  if (!label) return null;
  const tag = ZONE_TAG_BADGES[String(zone.zone_tag || '').toLowerCase()] || '';
  const base = zone.area_level != null ? `${label} · Lv ${zone.area_level}` : label;
  return tag ? `${base} · ${tag}` : base;
}

export function formatShareCodeBanner(pending) {
  const preview = pending?.preview;
  if (!preview) return 'Detected PoB2 Share Code';
  const level = preview.level != null ? preview.level : '?';
  const cls = String(preview.class || 'Unknown').trim();
  const asc = formatAscendancyName(preview.ascendancy, cls);
  const classLabel = asc && asc !== cls ? `${cls}/${asc}` : cls || 'Unknown';
  const count = Number(preview.passive_count || 0);
  return `Detected PoB2 Share Code: Lv${level} ${classLabel} (${count} ${count === 1 ? 'passive' : 'passives'})`;
}

export function renderShareBannerHtml(pending, savingSnapshot = false) {
  const sourceBadge = pending?.source_app ? `<span class="badge badge-neutral">${escapeHtml(pending.source_app)}</span>` : '';
  return `<div class="companion-banner-copy"><span class="badge badge-gold">PoB2 Share Code</span><strong>${escapeHtml(formatShareCodeBanner(pending))}</strong>${sourceBadge}</div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-gold" data-banner-save ${savingSnapshot ? 'disabled' : ''}>${savingSnapshot ? 'Saving...' : 'Save Live Snapshot'}</button><button type="button" class="btn btn-sm" data-banner-dismiss ${savingSnapshot ? 'disabled' : ''}>Dismiss</button></div>`;
}

export function formatLootEvalNotification(payload) {
  const rec = payload?.record || {};
  const badge = formatVerdictBadge(payload?.verdict || rec.verdict || 'sidegrade');
  const item = rec.item_name || rec.base_type || 'Evaluated Item';
  const parts = [badge.text, item];
  const dps = formatCompanionSignedPct(rec.dps_delta_pct);
  const maxHit = formatCompanionSignedPct(rec.phys_max_hit_delta_pct);
  if (dps) parts.push(`DPS ${dps}`);
  if (maxHit) parts.push(`Max Hit ${maxHit}`);
  const prov = formatBaselineProvenance({
    baselineSource: rec.baseline_source || rec.report?.baseline_source,
    baselineLevel: rec.baseline_level ?? rec.report?.baseline_level,
  });
  if (prov) parts.push(prov.label);
  const warning = (rec.report?.warnings || [])[0];
  if (warning) parts.push(warning);
  return { message: parts.join(' · '), tone: badge.tone === 'neutral' ? 'info' : badge.tone };
}

export function formatPendingDeathToast(pendingDeath) {
  if (!pendingDeath) return '';
  const areaLabel = String(pendingDeath.area_name || pendingDeath.area_id || '').trim();
  const isAutoLogged = Boolean(pendingDeath.entry || pendingDeath.death_id);
  const actionSuffix = isAutoLogged ? 'Tag damage type?' : 'Pre-fill Death Recap';
  const verb = isAutoLogged ? 'Death logged' : 'Slain';
  if (areaLabel && pendingDeath.area_level != null) {
    return `${verb} in ${areaLabel} (Lv ${pendingDeath.area_level}) — ${actionSuffix}`;
  }
  if (areaLabel) return `${verb} in ${areaLabel} — ${actionSuffix}`;
  const name = pendingDeath.character_name ? ` (${pendingDeath.character_name})` : '';
  return `${verb}${name} — ${actionSuffix}`;
}

export function summarizeUpstreamQualification(report, activeSlug = '') {
  if (!report || typeof report !== 'object') return null;
  const coverageChanges = [];
  const cov = report.coverage_delta || {};
  for (const kind of Object.keys(cov).sort()) {
    const statuses = cov[kind] || {};
    for (const status of ['full', 'partial', 'none']) {
      const entry = statuses[status];
      if (!entry || typeof entry !== 'object') continue;
      const delta = Number(entry.delta || 0);
      const sign = delta >= 0 ? `+${delta}` : String(delta);
      coverageChanges.push(`${kind} ${status} ${sign} (${entry.before ?? '?'}→${entry.after ?? '?'})`);
    }
  }
  const rawChars = Array.isArray(report.live_characters) ? report.live_characters : [];
  const orderedChars = [...rawChars].sort((a, b) => {
    if (activeSlug && a?.slug === activeSlug && b?.slug !== activeSlug) return -1;
    if (activeSlug && b?.slug === activeSlug && a?.slug !== activeSlug) return 1;
    return String(a?.slug || '').localeCompare(String(b?.slug || ''));
  });
  const characters = orderedChars.map((item) => {
    const b = item?.before || {};
    const a = item?.after || {};
    return {
      slug: item?.slug || 'unknown',
      milestone: item?.milestone || '',
      error: a.error || b.error || null,
      dpsBefore: b.full_dps ?? b.combined_dps ?? null,
      dpsAfter: a.full_dps ?? a.combined_dps ?? null,
      ehpBefore: b.total_ehp ?? null,
      ehpAfter: a.total_ehp ?? null,
      unparsedBefore: b.unparsed_lines ?? null,
      unparsedAfter: a.unparsed_lines ?? null,
    };
  });
  return {
    doctorOk: Boolean(report.doctor_ok),
    ingestOk: Boolean(report.ingest_ok),
    regressOk: Boolean(report.regress_ok),
    regressPassed: report.regress?.passed ?? null,
    regressFailed: report.regress?.failed ?? null,
    coverageChanges,
    supersededCount: Array.isArray(report.superseded_overlays) ? report.superseded_overlays.length : 0,
    characters,
  };
}

export function formatShortSha(sha) {
  const s = String(sha || '').trim();
  return s ? s.slice(0, 7) : '—';
}

export function upstreamUpdateKey(upstream) {
  if (!upstream?.update_available) return '';
  return `${upstream.remote_pob2_rev || ''}|${upstream.remote_skilltree_rev || ''}`;
}

export function formatUpstreamUpdateToast(upstream) {
  if (!upstream?.update_available) return '';
  const parts = [];
  const curPob = String(upstream.current_pob2_rev || '').toLowerCase();
  const remPob = String(upstream.remote_pob2_rev || '').toLowerCase();
  if (remPob && remPob !== curPob) {
    parts.push(`PoB2 ${formatShortSha(upstream.current_pob2_rev)}→${formatShortSha(upstream.remote_pob2_rev)}`);
  }
  const curTree = String(upstream.current_skilltree_rev || '').toLowerCase();
  const remTree = String(upstream.remote_skilltree_rev || '').toLowerCase();
  if (remTree && remTree !== curTree) {
    parts.push(`Tree ${formatShortSha(upstream.current_skilltree_rev)}→${formatShortSha(upstream.remote_skilltree_rev)}`);
  }
  return parts.length ? `PoB2 upstream update available (${parts.join(', ')})` : 'PoB2 upstream update available';
}

export function formatAutoInstallSummary(last) {
  if (last?.ok) {
    const count = (last.installed_paths || []).length;
    return `Last install (${last.slug}): ${count} ${count === 1 ? 'file' : 'files'} synced`;
  }
  if (last?.error) return `Last install warning: ${last.error}`;
  return 'Exports to Windows BuildPlanner on tree save';
}

export function renderUpstreamQualificationHtml(report, activeSlug = '') {
  const sum = summarizeUpstreamQualification(report, activeSlug);
  if (!sum) return '';
  const gate = (label, ok) => `<span class="badge badge-${ok ? 'good' : 'bad'}">${label}: ${ok ? 'OK' : 'FAIL'}</span>`;
  const covHtml = sum.coverageChanges.length
    ? `<ul class="companion-qual-list">${sum.coverageChanges.slice(0, 8).map((c) => `<li><code>${escapeHtml(c)}</code></li>`).join('')}</ul>`
    : `<div class="companion-sub">Coverage delta: none</div>`;
  const charsHtml = sum.characters
    .map((c) => {
      if (c.error) return `<div class="companion-char-diff"><strong class="mono">${escapeHtml(c.slug)}</strong> <span class="tone-bad">${escapeHtml(c.error)}</span></div>`;
      const dps = `${formatCompactNumber(c.dpsBefore)}→${formatCompactNumber(c.dpsAfter)}`;
      const ehp = `${formatCompactNumber(c.ehpBefore)}→${formatCompactNumber(c.ehpAfter)}`;
      const unp = `${c.unparsedBefore ?? '—'}→${c.unparsedAfter ?? '—'}`;
      return `<div class="companion-char-diff"><strong class="mono">${escapeHtml(c.slug)}</strong>${c.milestone ? ` <span class="muted">(${escapeHtml(c.milestone)})</span>` : ''}<div class="mono small-code">DPS ${escapeHtml(dps)} · EHP ${escapeHtml(ehp)} · Unparsed ${escapeHtml(unp)}</div></div>`;
    })
    .join('');
  return `<div class="companion-qual-box"><div class="companion-qual-gates">${gate('Doctor', sum.doctorOk)}${gate('Ingest', sum.ingestOk)}${gate('Regress', sum.regressOk)}</div>${covHtml}${charsHtml}</div>`;
}

export function renderUpstreamCardHtml(up = {}, { activeSlug = '', isLive = true } = {}) {
  const busy = Boolean(up.checking || up.applying);
  const badgeHtml = up.applying ? `<span class="badge badge-warn">Applying...</span>`
    : up.checking ? `<span class="badge badge-accent">Checking...</span>`
      : up.update_available ? `<span class="badge badge-gold">Update Available</span>`
        : `<span class="badge badge-good">Up to Date</span>`;
  const pobLine = `PoB2 ${formatShortSha(up.current_pob2_rev)}${up.remote_pob2_rev ? ` → ${formatShortSha(up.remote_pob2_rev)}` : ''}`;
  const treeLine = `Tree ${formatShortSha(up.current_skilltree_rev)}${up.remote_skilltree_rev ? ` → ${formatShortSha(up.remote_skilltree_rev)}` : ''}`;
  return `<div class="card-header-row"><span class="companion-row-title">PoB2 Upstream Updates</span>${badgeHtml}</div><div class="companion-upstream-revs mono small-code"><span>${escapeHtml(pobLine)}</span><span>${escapeHtml(treeLine)}</span></div>${up.last_error ? `<div class="alert alert-bad">${escapeHtml(up.last_error)}</div>` : ''}${renderUpstreamQualificationHtml(up.qualification_report, activeSlug)}<div class="companion-upstream-actions"><button type="button" class="btn btn-sm" data-upstream-check ${busy || !isLive ? 'disabled' : ''}>${up.checking ? 'Checking...' : 'Check Impact'}</button><button type="button" class="btn btn-sm ${up.update_available ? 'btn-gold' : 'btn-primary'}" data-upstream-apply ${busy || !isLive ? 'disabled' : ''}>${up.applying ? 'Applying...' : 'Apply & Reload'}</button></div>`;
}

export function createCompanionClient({
  mode = 'live',
  fetchFn = globalThis.fetch?.bind(globalThis),
  EventSourceCtor = globalThis.EventSource,
  windowObj = globalThis.window,
} = {}) {
  const isLive = mode === 'live';

  async function companionRequestJson(url, options = {}) {
    if (!isLive) {
      throw new ApiError('Live Companion actions require `poe2lab ui` live mode.', {
        status: 403,
        code: 'COMPANION_LIVE_ONLY',
      });
    }
    return fetchJson(fetchFn, url, options);
  }

  return {
    mode,
    isLive,

    async getStatus() {
      if (!isLive) return createDefaultCompanionState();
      return companionRequestJson('/api/companion', { method: 'GET' });
    },

    async updateCompanion(body = {}) {
      return companionRequestJson('/api/companion', { method: 'POST', body });
    },

    async trackNewCharacter(characterName) { return companionRequestJson('/api/companion/new-character', { method: 'POST', body: { character_name: characterName } }); },

    async testHud(body = {}) {
      return companionRequestJson('/api/companion/hud-test', { method: 'POST', body });
    },

    async snapshotClipboard(slug, body = {}) {
      return companionRequestJson(`/api/characters/${encodeURIComponent(slug)}/snapshot-clipboard`, {
        method: 'POST',
        body,
      });
    },

    async getUpstreamStatus() {
      if (!isLive) return createDefaultUpstreamStatus();
      return companionRequestJson('/api/upstream/status', { method: 'GET' });
    },

    async checkUpstream() {
      return companionRequestJson('/api/upstream/check', { method: 'POST', body: {} });
    },

    async applyUpstream() {
      return companionRequestJson('/api/upstream/apply', { method: 'POST', body: {} });
    },

    async shutdownSession() {
      return companionRequestJson('/api/session/shutdown', { method: 'POST', body: {} });
    },

    subscribe({ onEvent, onConnectionChange, onServerBootDetected } = {}) {
      if (!isLive || typeof EventSourceCtor !== 'function') return { close() {} };
      let closed = false, source = null, listeners = [], reconnectTimer = null, backoffMs = 300, state = 'connecting';

      const detach = () => {
        if (!source) return;
        source.removeEventListener('open', onOpen);
        source.removeEventListener('error', onError);
        for (const [ev, fn] of listeners) source.removeEventListener(ev, fn);
        source.close();
        source = null;
        listeners = [];
      };

      const scheduleReconnect = () => {
        if (closed || reconnectTimer !== null) return;
        const delay = backoffMs;
        backoffMs = Math.min(2000, Math.round(backoffMs * 1.6));
        reconnectTimer = setTimeout(async () => {
          reconnectTimer = null;
          if (closed) return;
          if (typeof fetchFn === 'function') {
            try {
              const res = await fetchFn('/api/health', { method: 'GET', cache: 'no-store', headers: { Accept: 'application/json' } });
              if (!res.ok) { scheduleReconnect(); return; }
              const health = await res.json().catch(() => null);
              if (closed) return;
              if (health?.ok) onServerBootDetected?.(health);
            } catch { scheduleReconnect(); return; }
          }
          if (!closed) connect();
        }, delay);
      };

      const onOpen = () => {
        if (closed) return;
        backoffMs = 300;
        state = 'open';
        if (reconnectTimer !== null) { clearTimeout(reconnectTimer); reconnectTimer = null; }
        onConnectionChange?.('open');
      };

      const onError = () => {
        if (closed) return;
        const isClosed = !source || source.readyState === 2;
        state = 'reconnecting';
        getActiveClientLogger()?.reportSseState('reconnecting');
        onConnectionChange?.('reconnecting');
        if (isClosed) { detach(); scheduleReconnect(); }
      };

      const connect = () => {
        if (closed) return;
        detach();
        const next = new EventSourceCtor('/api/events');
        source = next;
        listeners = COMPANION_SSE_EVENTS.map((evName) => {
          const fn = (ev) => {
            if (closed || source !== next) return;
            const payload = parseCompanionSseJson(ev?.data);
            if (payload !== null) onEvent?.(evName, payload);
          };
          next.addEventListener(evName, fn);
          return [evName, fn];
        });
        next.addEventListener('open', onOpen);
        next.addEventListener('error', onError);
      };

      const onVisible = () => {
        if (closed || typeof document === 'undefined' || document.hidden || state === 'open' || source) return;
        backoffMs = 300;
        if (reconnectTimer !== null) { clearTimeout(reconnectTimer); reconnectTimer = null; }
        scheduleReconnect();
      };

      const close = () => {
        if (closed) return;
        closed = true;
        if (reconnectTimer !== null) { clearTimeout(reconnectTimer); reconnectTimer = null; }
        windowObj?.removeEventListener?.('pagehide', close);
        windowObj?.removeEventListener?.('beforeunload', close);
        if (typeof document !== 'undefined') document.removeEventListener?.('visibilitychange', onVisible);
        detach();
      };

      windowObj?.addEventListener?.('pagehide', close, { once: true });
      windowObj?.addEventListener?.('beforeunload', close, { once: true });
      if (typeof document !== 'undefined') document.addEventListener?.('visibilitychange', onVisible);
      connect();
      return { close };
    },
  };
}
