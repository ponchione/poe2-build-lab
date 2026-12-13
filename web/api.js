/**
 * Strict §6.13 REST JSON API client and 3-mode bootstrap resolver (`offline`, `demo`, `live`).
 */

import { getFallbackFloors, parseRawItemHeader } from './core.js';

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

/**
 * Resolves bootstrap mode:
 *  1. `offline` if `window.__POE2LAB_BOOTSTRAP__` is defined
 *  2. `demo` if URL search has `?demo=1`
 *  3. `live` otherwise
 */
export function detectBootstrapMode(win = globalThis.window) {
  if (win && win.__POE2LAB_BOOTSTRAP__) {
    return {
      mode: 'offline',
      bootstrap: win.__POE2LAB_BOOTSTRAP__,
    };
  }
  const search = win?.location?.search || '';
  if (search) {
    const params = new URLSearchParams(search);
    if (params.get('demo') === '1') {
      return { mode: 'demo', bootstrap: null };
    }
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

/**
 * Creates a unified API client implementing every §6.13 endpoint across `offline`, `demo`, and `live`.
 */
export function createApiClient({
  mode = 'live',
  bootstrap = null,
  fetchFn = globalThis.fetch?.bind(globalThis),
  demoFixturePath = './mock_fixture.json',
  demoFixtureData = null,
} = {}) {
  let demoCache = demoFixtureData ? deepClone(demoFixtureData) : null;

  async function requestJson(url, options = {}) {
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
      const violations = Array.isArray(payload?.violations) ? payload.violations : [];
      const msg =
        payload?.error ||
        payload?.message ||
        (violations.length ? violations[0].message : null) ||
        `HTTP ${res.status} from ${url}`;
      throw new ApiError(msg, {
        status: res.status,
        code: payload?.code || (res.status === 422 ? 'TREE_ILLEGAL' : 'HTTP_ERROR'),
        violations,
        data: payload,
      });
    }
    return payload;
  }

  async function ensureDemoFixture() {
    if (!demoCache) {
      demoCache = await requestJson(demoFixturePath, { method: 'GET' });
    }
    return demoCache;
  }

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
    isDemo: mode === 'demo',
    isLive: mode === 'live',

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
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        return deepClone(fx.health);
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
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        return deepClone(fx.characters);
      }
      return requestJson('/api/characters', { method: 'GET' });
    },

    async createCharacter(body) {
      requireWritable('Creating a character');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const now = new Date().toISOString();
        const entry = {
          slug: body.slug,
          display_name: body.display_name || body.slug,
          class: body.class || 'Witch',
          ascendancy: body.ascendancy || '',
          league: 'Conquerors of Wraeclast',
          current_level: Number(body.current_level || 1),
          current_milestone: body.current_milestone || 'act1',
          guardrail_profile: body.guardrail_profile || 'balanced',
          active_spec: 'spec.toml',
          tags: [],
          notes: '',
          archived: false,
          created_at: now,
          updated_at: now,
        };
        fx.characters.characters.push(entry);
        fx.characters.active_slug = entry.slug;
        return deepClone(entry);
      }
      return requestJson('/api/characters', { method: 'POST', body });
    },

    async setActiveCharacter(slug) {
      requireWritable('Switching active character');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        fx.characters.active_slug = slug;
        return { active_slug: slug };
      }
      return requestJson('/api/characters/active', { method: 'POST', body: { slug } });
    },

    async patchCharacter(slug, patch) {
      requireWritable('Updating character metadata');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const target = fx.characters.characters.find((c) => c.slug === slug);
        if (target) Object.assign(target, patch, { updated_at: new Date().toISOString() });
        if (fx.overview?.character?.slug === slug) {
          Object.assign(fx.overview.character, patch);
        }
        return deepClone(target || {});
      }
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
      if (mode === 'demo') return (await ensureDemoFixture()).geometry;
      return requestJson(`/api/tree/geometry${buildQuery({ class: className, ascendancy })}`, { method: 'GET' });
    },

    async getOverview(slug, { spec = 'planned', milestone = 'endgame' } = {}) {
      if (mode === 'offline') {
        const byMap = bootstrap?.overviews;
        return byMap?.[slug] || bootstrap?.overview || byMap?.[bootstrap?.active_slug] || Object.values(byMap || {})[0] || null;
      }
      if (mode === 'demo') {
        const ov = deepClone((await ensureDemoFixture()).overview);
        ov.spec_source = spec;
        ov.milestone = milestone || ov.milestone;
        return ov;
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/overview${buildQuery({ spec, milestone })}`, {
        method: 'GET',
      });
    },

    async evalPreview(slug, body, { signal } = {}) {
      requireWritable('What-If preview evaluation');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const addCount = (body.add_nodes || []).length;
        const removeCount = (body.remove_nodes || []).length;
        const net = addCount - removeCount;
        const nodeMap = new Map((fx.geometry?.nodes || []).map((n) => [n.id, n]));
        let legal = true;
        const violations = [];
        for (const item of body.add_nodes || []) {
          const node = nodeMap.get(Number(item.id));
          if (node && (node.kind === 'keystone' || node.kind === 'jewel' || node.ascendancy_id) && item.weapon_set > 0) {
            legal = false;
            violations.push({
              rule: 2,
              code: 'GLOBAL_NODE_IN_WEAPON_SET',
              node_ids: [node.id],
              message: `${node.name} must be allocated in Weapon Set 0.`,
            });
          }
          if (node?.kind === 'attribute' && !item.attribute) {
            legal = false;
            violations.push({
              rule: 7,
              code: 'UNASSIGNED_ATTRIBUTE_NODE',
              node_ids: [node.id],
              message: `Attribute node #${node.id} requires str/dex/int choice.`,
            });
          }
        }
        const baseHeadline = fx.overview?.eval?.headline || {};
        const dpsDelta = Math.round(net * 3420);
        const ehpDelta = Math.round(net * 910);
        return {
          legal,
          violations,
          points_delta: net,
          deltas: {
            full_dps: dpsDelta,
            full_dps_pct: baseHeadline.full_dps ? (dpsDelta / baseHeadline.full_dps) * 100 : 0,
            total_ehp: ehpDelta,
            total_ehp_pct: baseHeadline.total_ehp ? (ehpDelta / baseHeadline.total_ehp) * 100 : 0,
            phys_max_hit: Math.round(net * 210),
            fire_max_hit: Math.round(net * 540),
            cold_max_hit: Math.round(net * 540),
            lightning_max_hit: Math.round(net * 540),
            chaos_max_hit: Math.round(net * 260),
            life: Math.round(net * 42),
            energy_shield: Math.round(net * 88),
            spirit_unreserved: 0,
            mana_unreserved: Math.round(net * 18),
          },
        };
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/eval-preview`, {
        method: 'POST',
        body,
        signal,
      });
    },

    async saveTree(slug, body) {
      requireWritable('Saving passive tree');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        Object.assign(fx.overview.tree_state, {
          set0: body.set0 || [],
          weapon_set_1: body.weapon_set_1 || [],
          weapon_set_2: body.weapon_set_2 || [],
          weapon_set_3: body.weapon_set_3 || [],
          attributes: body.attributes || { str: [], dex: [], int: [] },
          variants: body.variants || {},
        });
        return deepClone(fx.overview);
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/tree/save`, {
        method: 'POST',
        body,
      });
    },

    async evalItem(slug, body) {
      requireWritable('Item evaluation');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const parsed = parseRawItemHeader(body.raw_text);
        const slot = body.slot || 'Wand';
        const fullDpsDelta = parsed.rarity === 'UNIQUE' ? 8420 : 12460;
        const pct = 7.4;
        const unparsed = (parsed.lines || []).filter((l) => l.includes('Grants Skill'));
        const verdict = unparsed.length > 0 ? 'warning' : 'upgrade';
        const report = {
          item_name: parsed.title || parsed.baseName,
          resolved_slot: slot,
          slot_resolution: body.slot ? 'explicit' : 'item_class_header',
          replaced_item: 'Rusted Bone Wand',
          active_weapon_sets: [1, 2],
          has_unparsed_lines: unparsed.length > 0,
          unparsed_lines: unparsed,
          partial_lines: [],
          weapon_sets: [
            {
              weapon_set: 1,
              main_socket_group: 1,
              slot,
              dps: {
                full_dps: { base: 168420, candidate: 168420 + fullDpsDelta, delta: fullDpsDelta, pct },
                combined_dps: { base: 141200, candidate: 141200 + fullDpsDelta, delta: fullDpsDelta, pct: 8.8 },
              },
              max_hits: {
                total_ehp: { base: 44120, candidate: 45320, delta: 1200, pct: 2.7 },
                physical: { base: 10840, candidate: 10910, delta: 70, pct: 0.6 },
                fire: { base: 26900, candidate: 27400, delta: 500, pct: 1.9 },
                cold: { base: 26900, candidate: 27400, delta: 500, pct: 1.9 },
                lightning: { base: 26900, candidate: 27400, delta: 500, pct: 1.9 },
                chaos: { base: 11200, candidate: 11200, delta: 0, pct: 0.0 },
              },
              resists: {
                fire: { base: 76, candidate: 76, delta: 0 },
                cold: { base: 75, candidate: 75, delta: 0 },
                lightning: { base: 78, candidate: 78, delta: 0 },
                chaos: { base: 75, candidate: 75, delta: 0 },
              },
              attributes: {
                requirements_met_before: true,
                requirements_met_after: true,
                deficits_after: [],
              },
              spirit: {
                spirit_unreserved: { base: 24, candidate: 24, delta: 0 },
                mana_unreserved: { base: 412, candidate: 444, delta: 32 },
                spirit_deficit_after: false,
              },
            },
          ],
        };
        const record = {
          id: `demo-eval-${Date.now()}`,
          timestamp: new Date().toISOString(),
          item_name: report.item_name,
          base_type: parsed.baseName,
          slot,
          verdict,
          dps_delta_pct: pct,
          phys_max_hit_delta_pct: 0.6,
          ehp_delta_pct: 2.7,
          unparsed_lines: unparsed,
          raw_text: body.raw_text,
          report,
        };
        fx.overview.loot_evals.unshift(record);
        return { verdict, report, record };
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/item-eval`, {
        method: 'POST',
        body,
      });
    },

    async rankSupports(slug, body = {}) {
      requireWritable('Support ranking');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        return deepClone(fx.supports);
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/supports`, {
        method: 'POST',
        body,
      });
    },

    async runSensitivity(slug) {
      requireWritable('Affix sensitivity probes');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        return deepClone(fx.sensitivity);
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/sensitivity`, {
        method: 'POST',
        body: {},
      });
    },

    async exportBuild(slug, body = {}) {
      requireWritable('Exporting .build / PoB2 code');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        return deepClone(fx.export_result);
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/export`, {
        method: 'POST',
        body,
      });
    },

    async logDeath(slug, body) {
      requireWritable('Logging death recap');
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const profile = fx.overview?.character?.guardrail_profile || 'balanced';
        const milestone = fx.overview?.milestone || 'endgame';
        const floors = getFallbackFloors(profile, milestone);
        const dmg = String(body.damage_type || 'physical').toLowerCase();
        const headline = fx.overview?.eval?.headline || {};
        const floorKey = dmg === 'chaos' ? 'chaos_max_hit' : dmg === 'physical' ? 'phys_max_hit' : 'elem_max_hit';
        const floorVal = dmg === 'chaos' ? floors.chaos : dmg === 'physical' ? floors.phys : floors.elem;
        const currVal =
          dmg === 'chaos'
            ? headline.chaos_max_hit
            : dmg === 'physical'
              ? headline.phys_max_hit
              : Math.min(headline.fire_max_hit || 0, headline.cold_max_hit || 0, headline.lightning_max_hit || 0);
        const entry = {
          schema_version: 1,
          timestamp_utc: new Date().toISOString(),
          build_slug: slug,
          profile,
          milestone,
          damage_type: dmg,
          kind: body.kind || 'hit',
          source: body.source || 'Unknown',
          area_mods: body.area_mods || [],
          notes: body.notes || null,
          implicated_floors: [
            {
              floor_key: floorKey,
              layer: dmg === 'chaos' ? 'Chaos Max Hit' : dmg === 'physical' ? 'Physical Max Hit' : 'Elemental Max Hit',
              relevance: 'primary',
              floor_requirement: `>= ${floorVal.toLocaleString('en-US')}`,
              floor_value: floorVal,
              current_value: currVal,
              floor_passed: currVal >= floorVal,
              rationale: `Logged ${dmg} ${body.kind || 'hit'} death against Pass 4 ${floorKey} floor.`,
            },
          ],
          recommendation: `Review ${floorKey} mitigation and area modifier exposure against ${body.source || 'boss mechanics'}.`,
        };
        fx.overview.deaths.unshift(entry);
        return { entry };
      }
      return requestJson(`/api/characters/${encodeURIComponent(slug)}/deaths`, {
        method: 'POST',
        body,
      });
    },

    async searchIndex({ q, kind = '', limit = 20 } = {}) {
      if (mode === 'offline') {
        throw new ApiError('Server search is unavailable in Offline Snapshot mode.', {
          status: 403,
          code: 'OFFLINE_READ_ONLY',
        });
      }
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const term = (q || '').trim().toLowerCase();
        const hits = (fx.search_hits || []).filter((h) => {
          if (kind && h.kind !== kind) return false;
          if (!term) return true;
          return (
            h.name.toLowerCase().includes(term) ||
            h.id.toLowerCase().includes(term) ||
            (h.stats || []).some((s) => s.toLowerCase().includes(term)) ||
            (h.tags || []).some((t) => t.toLowerCase().includes(term))
          );
        });
        return {
          query: q || '',
          fts_expr: q || '',
          kind: kind || null,
          scope: null,
          limit,
          total_returned: hits.slice(0, limit).length,
          hits: deepClone(hits.slice(0, limit)),
        };
      }
      const qs = buildQuery({ q, kind: kind || undefined, limit });
      return requestJson(`/api/search${qs}`, { method: 'GET' });
    },

    async querySynergy({ mechanic = '', include_unverified = false, limit = 20 } = {}) {
      if (mode === 'offline') {
        throw new ApiError('Synergy database queries are unavailable in Offline Snapshot mode.', {
          status: 403,
          code: 'OFFLINE_READ_ONLY',
        });
      }
      if (mode === 'demo') {
        const fx = await ensureDemoFixture();
        const rep = deepClone(fx.synergy);
        const term = (mechanic || '').trim().toLowerCase();
        if (term) {
          rep.pairs = rep.pairs.filter(
            (p) =>
              p.mechanic.toLowerCase().includes(term) ||
              p.enabler.name.toLowerCase().includes(term) ||
              p.payoff.name.toLowerCase().includes(term) ||
              (p.shared_tags || []).some((t) => t.toLowerCase().includes(term))
          );
        }
        if (!include_unverified) {
          rep.pairs = rep.pairs.filter((p) => p.verified);
        }
        rep.pairs = rep.pairs.slice(0, limit);
        rep.total_returned = rep.pairs.length;
        return rep;
      }
      const qs = buildQuery({
        mechanic,
        include_unverified: Boolean(include_unverified),
        limit,
      });
      return requestJson(`/api/synergy${qs}`, { method: 'GET' });
    },
  };
}
