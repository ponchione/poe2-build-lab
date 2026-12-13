/**
 * Live Companion SSE stream, REST API client, state reducer, and pure formatting helpers.
 */

import { ApiError } from './api.js';
import { CLASSES_1_0, escapeHtml, formatCompactNumber, formatVerdictBadge } from './core.js';

export const COMPANION_SSE_EVENTS = Object.freeze([
  'companion_state',
  'loot_eval',
  'share_code_detected',
  'zone_entered',
  'level_up',
  'player_slain',
  'upstream_status',
  'build_auto_installed',
]);

export function createDefaultUpstreamStatus() {
  return {
    checking: false,
    applying: false,
    update_available: false,
    current_pob2_rev: '',
    remote_pob2_rev: null,
    current_skilltree_rev: '',
    remote_skilltree_rev: null,
    checked_at: null,
    qualification_report: null,
    last_error: null,
  };
}

export function createDefaultCompanionState() {
  return {
    companion_mode: false,
    watch_enabled: false,
    auto_install_build: false,
    client_log_enabled: false,
    client_txt_path: null,
    client_log_attached: false,
    current_zone: null,
    pending_share_code: null,
    pending_death: null,
    last_auto_install: null,
    last_error: null,
    upstream: createDefaultUpstreamStatus(),
  };
}

export function parseCompanionSseJson(raw) {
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
    case 'zone_entered':
      return { ...base, current_zone: payload };
    case 'player_slain':
      return { ...base, pending_death: payload };
    case 'upstream_status':
      return { ...base, upstream: { ...base.upstream, ...payload } };
    case 'build_auto_installed':
      return { ...base, last_auto_install: payload };
    case 'loot_eval':
      return { ...base, last_error: null };
    case 'level_up':
    default:
      return base;
  }
}

function resolveCompanionAscName(ascendancy, className = '') {
  const raw = String(ascendancy || '').trim();
  if (!raw) return '';
  const cls = className ? CLASSES_1_0.find((c) => c.name === className) : null;
  if (cls) {
    const match = cls.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  for (const entry of CLASSES_1_0) {
    const match = entry.ascendancies.find((a) => a.id === raw || a.name === raw);
    if (match) return match.name;
  }
  return raw;
}

function formatCompanionSignedPct(val) {
  if (val === null || val === undefined || Number.isNaN(Number(val))) return null;
  const n = Number(val);
  return `${n >= 0 ? '+' : ''}${n.toFixed(1)}%`;
}

export function hasCompanionAlert(status) {
  if (!status) return false;
  return Boolean(status.upstream?.update_available || status.pending_share_code || status.pending_death);
}

export function getCompanionIndicator(status, connectionState = 'connecting', mode = 'live') {
  if (mode === 'offline') return { dotClass: 'status-offline', label: 'Offline', tone: 'warn' };
  if (mode === 'demo') return { dotClass: 'status-demo', label: 'Demo', tone: 'accent' };
  if (connectionState === 'stopped') return { dotClass: 'status-bad', label: 'Stopped', tone: 'bad' };
  if (connectionState === 'reconnecting' || connectionState === 'closed') {
    return { dotClass: 'status-warn', label: 'Reconnecting', tone: 'warn' };
  }
  if (status?.watch_enabled || status?.client_log_attached) {
    return { dotClass: 'status-live', label: 'Live', tone: 'good' };
  }
  return { dotClass: 'status-idle', label: 'Idle', tone: 'neutral' };
}

export function formatCompanionZone(zone) {
  if (!zone || !zone.area_id) return null;
  return zone.area_level != null ? `${zone.area_id} · Lv ${zone.area_level}` : String(zone.area_id);
}

export function formatShareCodeBanner(pending) {
  const preview = pending?.preview;
  if (!preview) return 'Detected PoB2 Share Code';
  const level = preview.level != null ? preview.level : '?';
  const cls = String(preview.class || 'Unknown').trim();
  const asc = resolveCompanionAscName(preview.ascendancy, cls);
  const classLabel = asc && asc !== cls ? `${cls}/${asc}` : cls || 'Unknown';
  const count = Number(preview.passive_count || 0);
  return `Detected PoB2 Share Code: Lv${level} ${classLabel} (${count} ${count === 1 ? 'passive' : 'passives'})`;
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
  return { message: parts.join(' · '), tone: badge.tone === 'neutral' ? 'info' : badge.tone };
}

export function formatPendingDeathToast(pendingDeath) {
  if (!pendingDeath) return '';
  if (pendingDeath.area_id && pendingDeath.area_level != null) {
    return `Slain in ${pendingDeath.area_id} (Lv ${pendingDeath.area_level}) — Pre-fill Death Recap`;
  }
  if (pendingDeath.area_id) return `Slain in ${pendingDeath.area_id} — Pre-fill Death Recap`;
  const name = pendingDeath.character_name ? ` (${pendingDeath.character_name})` : '';
  return `Slain${name} — Pre-fill Death Recap`;
}

export function summarizeUpstreamQualification(report) {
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
    if (a?.slug === 'sorc-varashta' && b?.slug !== 'sorc-varashta') return -1;
    if (b?.slug === 'sorc-varashta' && a?.slug !== 'sorc-varashta') return 1;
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

export function formatAutoInstallSummary(last) {
  if (last?.ok) {
    const count = (last.installed_paths || []).length;
    return `Last install (${last.slug}): ${count} ${count === 1 ? 'file' : 'files'} synced`;
  }
  if (last?.error) return `Last install warning: ${last.error}`;
  return 'Exports to Windows BuildPlanner on tree save';
}

export function renderUpstreamQualificationHtml(report) {
  const sum = summarizeUpstreamQualification(report);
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
    if (!fetchFn) {
      throw new ApiError('fetch is not available in this environment', { code: 'NO_FETCH' });
    }
    const headers = {
      Accept: 'application/json',
      ...(options.body !== undefined ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {}),
    };
    const res = await fetchFn(url, {
      ...options,
      headers,
      body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
    });
    const text = await res.text();
    let payload = null;
    if (text) {
      try {
        payload = JSON.parse(text);
      } catch {
        payload = { message: text };
      }
    }
    if (!res.ok) {
      const msg = payload?.error || payload?.message || `HTTP ${res.status} from ${url}`;
      throw new ApiError(msg, {
        status: res.status,
        code: payload?.code || 'HTTP_ERROR',
        data: payload,
      });
    }
    return payload;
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

    subscribe({ onEvent, onConnectionChange } = {}) {
      if (!isLive || typeof EventSourceCtor !== 'function') {
        return { close() {} };
      }
      const source = new EventSourceCtor('/api/events');
      let closed = false;
      const handleOpen = () => { if (!closed) onConnectionChange?.('open'); };
      const handleError = () => {
        if (!closed) onConnectionChange?.(source.readyState === 2 ? 'closed' : 'reconnecting');
      };
      const listeners = [];
      for (const eventName of COMPANION_SSE_EVENTS) {
        const handler = (ev) => {
          if (closed) return;
          const payload = parseCompanionSseJson(ev?.data);
          if (payload !== null) onEvent?.(eventName, payload);
        };
        source.addEventListener(eventName, handler);
        listeners.push([eventName, handler]);
      }
      source.addEventListener('open', handleOpen);
      source.addEventListener('error', handleError);
      const close = () => {
        if (closed) return;
        closed = true;
        windowObj?.removeEventListener?.('pagehide', close);
        windowObj?.removeEventListener?.('beforeunload', close);
        source.removeEventListener('open', handleOpen);
        source.removeEventListener('error', handleError);
        for (const [eventName, handler] of listeners) source.removeEventListener(eventName, handler);
        source.close();
      };
      windowObj?.addEventListener?.('pagehide', close, { once: true });
      windowObj?.addEventListener?.('beforeunload', close, { once: true });
      return { close };
    },
  };
}
