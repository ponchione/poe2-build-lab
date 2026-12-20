import { getActiveClientLogger } from './client_log.js';

export class ApiError extends Error {
  constructor(message, { status = 0, code = 'API_ERROR', violations = [], data = null } = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.violations = violations;
    this.data = data;
  }
}

export function detectBootstrapMode(win = globalThis.window) {
  if (win && win.__POE2LAB_BOOTSTRAP__) {
    return {
      mode: 'offline',
      bootstrap: win.__POE2LAB_BOOTSTRAP__,
    };
  }
  return { mode: 'live', bootstrap: null };
}

function buildQuery(params) {
  const qs = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null && value !== '') {
      qs.set(key, String(value));
    }
  }
  const str = qs.toString();
  return str ? `?${str}` : '';
}

function deepClone(obj) {
  if (obj === undefined || obj === null) return obj;
  return typeof structuredClone === 'function' ? structuredClone(obj) : JSON.parse(JSON.stringify(obj));
}

export async function fetchJson(fetchFn, url, options = {}) {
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
  }).catch((err) => {
    getActiveClientLogger()?.reportApiError({ url, method: options.method || 'GET', status: 0, code: 'NETWORK_ERROR', message: err?.message || String(err) });
    throw err;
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
    const violations = Array.isArray(payload?.violations) ? payload.violations : [];
    const msg =
      payload?.error ||
      payload?.message ||
      (violations.length ? violations[0].message : null) ||
      `HTTP ${res.status} from ${url}`;
    const code = payload?.code || (res.status === 422 ? 'TREE_ILLEGAL' : 'HTTP_ERROR');
    getActiveClientLogger()?.reportApiError({ url, method: options.method || 'GET', status: res.status, code, message: msg });
    throw new ApiError(msg, { status: res.status, code, violations, data: payload });
  }
  return payload;
}

export function createApiClient({
  mode = 'live',
  bootstrap = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
} = {}) {
  const requestJson = (url, options = {}) => fetchJson(fetchFn, url, options);
  const apiUrl = (url) => url;

  function requireWritable(actionName) {
    if (mode === 'offline') {
      throw new ApiError(`${actionName} is disabled in Offline Snapshot mode.`, {
        status: 403,
        code: 'OFFLINE_READ_ONLY',
      });
    }
  }

  return {
    mode,
    isOffline: mode === 'offline',

    async getHealth() {
      if (mode === 'offline') {
        const firstGeom = bootstrap?.geometry || Object.values(bootstrap?.geometries || {})[0];
        return {
          ok: true,
          offline: true,
          pob2_rev: bootstrap?.pob2_rev || 'offline-snapshot',
          skilltree_rev: bootstrap?.skilltree_rev || firstGeom?.tree_version || '1_0',
          active_character: bootstrap?.active_slug || null,
          server_version: 'offline-html',
        };
      }
      return requestJson('/api/health', { method: 'GET' });
    },

    async listCharacters() {
      if (mode === 'offline') {
        return deepClone({
          active_slug: bootstrap?.active_slug || null,
          characters: bootstrap?.characters || [],
        });
      }
      return requestJson('/api/characters', { method: 'GET' });
    },

    async createCharacter(body) {
      requireWritable('Creating a character');
      return requestJson('/api/characters', { method: 'POST', body });
    },

    async setActiveCharacter(slug) {
      requireWritable('Switching active character');
      return requestJson('/api/characters/active', { method: 'POST', body: { slug } });
    },

    async patchCharacter(slug, patch) {
      requireWritable('Updating character metadata');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}`, {
        method: 'PATCH',
        body: patch,
      });
    },

    async getTreeGeometry(className, ascendancy = '') {
      if (mode === 'offline') {
        const byMap = bootstrap?.geometries;
        return byMap?.[`${className}:${ascendancy}`] || bootstrap?.geometry || Object.values(byMap || {})[0] || null;
      }
      return requestJson(`/api/tree/geometry${buildQuery({ class: className, ascendancy })}`, { method: 'GET' });
    },

    getAvailableOfflineMilestones(slug) {
      if (mode !== 'offline') return null;
      const byMs = bootstrap?.overviews_by_milestone?.[slug];
      if (byMs && typeof byMs === 'object') {
        const keys = Object.keys(byMs);
        if (keys.length > 0) return keys;
      }
      const fallbackOv = bootstrap?.overviews?.[slug] || bootstrap?.overview;
      return fallbackOv?.milestone ? [fallbackOv.milestone] : null;
    },

    async getOverview(slug, { milestone = null } = {}) {
      if (mode === 'offline') {
        const byMs = bootstrap?.overviews_by_milestone?.[slug];
        if (byMs && milestone && byMs[milestone]) return byMs[milestone];
        const byMap = bootstrap?.overviews;
        return byMap?.[slug] || bootstrap?.overview || byMap?.[bootstrap?.active_slug] || Object.values(byMap || {})[0] || null;
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/overview${buildQuery({ milestone })}`, {
        method: 'GET',
      });
    },

    async evalPreview(slug, body, { signal } = {}) {
      requireWritable('What-If preview evaluation');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/eval-preview`, {
        method: 'POST',
        body,
        signal,
      });
    },

    async initLiveSpec(slug, body = {}) {
      requireWritable('Initializing live character state');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/init`, {
        method: 'POST',
        body,
      });
    },

    async equipLiveItem(slug, body = {}) {
      requireWritable('Equipping item to live character');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/equip`, {
        method: 'POST',
        body,
      });
    },

    async setLiveUptime(slug, body = {}) {
      requireWritable('Setting flask or charm uptime');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/uptime`, {
        method: 'POST',
        body,
      });
    },

    async saveLiveTree(slug, body = {}) {
      requireWritable('Updating live passive tree');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/tree`, {
        method: 'POST',
        body,
      });
    },

    async confirmLiveAttributes(slug, body = {}) {
      requireWritable('Confirming live attribute picks');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/attributes`, {
        method: 'POST',
        body,
      });
    },

    async resyncLiveTree(slug, body = {}) {
      requireWritable('Resyncing live passive tree');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/tree-resync`, {
        method: 'POST',
        body,
      });
    },

    async updateLiveSkills(slug, body = {}) {
      requireWritable('Updating live skill gems');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/live/skills`, {
        method: 'POST',
        body,
      });
    },

    async evalItem(slug, body) {
      requireWritable('Item evaluation');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/item-eval`, {
        method: 'POST',
        body,
      });
    },

    async inspectClipboard(slug, body) {
      requireWritable('Clipboard inspection');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/clipboard-inspect`, {
        method: 'POST',
        body,
      });
    },

    async rankSupports(slug, body = {}) {
      requireWritable('Support ranking');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/supports`, {
        method: 'POST',
        body,
      });
    },

    async runSensitivity(slug, body = {}) {
      requireWritable('Affix sensitivity probes');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/sensitivity`, {
        method: 'POST',
        body,
      });
    },

    async exportBuild(slug, body = {}) {
      requireWritable('Exporting .build / PoB2 code');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/export`, {
        method: 'POST',
        body,
      });
    },

    async exportFilter(slug, body = {}) {
      requireWritable('Exporting build loot filter');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/export-filter`, {
        method: 'POST',
        body,
      });
    },

    async updateCharacterQuest(slug, body = {}) {
      requireWritable('Updating campaign quest reward');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/quests`, {
        method: 'POST',
        body,
      });
    },

    getDeathScreenshotUrl(slug, deathId) {
      if (mode === 'offline' || !slug || !deathId) return null;
      return apiUrl(`/api/characters/${encodeURIComponent(slug)}/deaths/${encodeURIComponent(deathId)}/screenshot`);
    },

    async logDeath(slug, body) {
      requireWritable('Logging death recap');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/deaths`, {
        method: 'POST',
        body,
      });
    },

    async updateDeath(slug, deathId, body) {
      requireWritable('Updating death recap');
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/deaths/${encodeURIComponent(deathId)}`, {
        method: 'PATCH',
        body,
      });
    },

    async searchIndex({ q, kind = '', limit = 20, milestone = '' } = {}) {
      requireWritable('Server search');
      const qs = buildQuery({ q, kind: kind || undefined, limit, milestone: milestone || undefined });
      return requestJson(`/api/search${qs}`, { method: 'GET' });
    },

    async querySynergy({ mechanic = '', include_unverified = false, limit = 20, milestone = '' } = {}) {
      requireWritable('Synergy database queries');
      const qs = buildQuery({
        mechanic,
        include_unverified: Boolean(include_unverified),
        limit,
        milestone: milestone || undefined,
      });
      return requestJson(`/api/synergy${qs}`, { method: 'GET' });
    },
  };
}
