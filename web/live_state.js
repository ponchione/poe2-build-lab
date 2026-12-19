import { escapeHtml } from './core.js';
import { MILESTONE_LABELS } from './milestones.js';

const SPEC_SOURCE_STORAGE_PREFIX = 'poe2lab.specSource.';

export function readSavedSpecSource(slug, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return null;
  try {
    const val = String(storage.getItem(`${SPEC_SOURCE_STORAGE_PREFIX}${slug}`) || '').trim().toLowerCase();
    return val === 'live' || val === 'planned' ? val : null;
  } catch {
    return null;
  }
}

export function writeSavedSpecSource(slug, specSource, storage = globalThis.window?.localStorage) {
  if (!slug || !storage) return;
  const clean = specSource === 'live' ? 'live' : 'planned';
  try {
    storage.setItem(`${SPEC_SOURCE_STORAGE_PREFIX}${slug}`, clean);
  } catch {}
}

export function resolveInitialSpecSource({
  slug = '',
  hasLiveSpec = false,
  isOffline = false,
  restoredSpecSource = null,
  storage = globalThis.window?.localStorage,
} = {}) {
  if (isOffline || !hasLiveSpec) return 'planned';
  if (restoredSpecSource === 'live' || restoredSpecSource === 'planned') return restoredSpecSource;
  const saved = readSavedSpecSource(slug, storage);
  if (saved === 'live' || saved === 'planned') return saved;
  return 'live';
}

export function formatBaselineProvenance({ baselineSource = null, baselineLevel = null, hasLiveSpec = null } = {}) {
  const src = String(baselineSource || '').trim().toLowerCase();
  const lvl = baselineLevel != null && Number.isFinite(Number(baselineLevel)) && Number(baselineLevel) > 0
    ? Number(baselineLevel)
    : null;
  if (src === 'live') {
    return {
      label: lvl ? `vs Live Lv ${lvl}` : 'vs Live',
      tone: 'good',
      isPlannedFallback: false,
      title: lvl ? `Evaluated against live.toml (Level ${lvl})` : 'Evaluated against live.toml',
    };
  }
  if (src === 'planned') {
    if (hasLiveSpec === false) {
      return {
        label: lvl ? `⚠ vs Planned Lv ${lvl} (no Live)` : '⚠ vs Planned (no Live)',
        tone: 'warn',
        isPlannedFallback: true,
        title: 'No live.toml exists yet — comparing against Planned target build gear. Start Live Tracking to compare against your equipped gear.',
      };
    }
    return {
      label: lvl ? `vs Planned Lv ${lvl}` : 'vs Planned',
      tone: 'info',
      isPlannedFallback: false,
      title: lvl ? `Evaluated against Planned spec (Level ${lvl})` : 'Evaluated against Planned spec',
    };
  }
  return null;
}

export function renderBaselineBadgeHtml(opts) {
  const info = formatBaselineProvenance(opts);
  if (!info) return '';
  return `<span class="badge badge-${info.tone}" title="${escapeHtml(info.title)}">${escapeHtml(info.label)}</span>`;
}

export function formatLiveUpdatedToast(payload) {
  if (!payload || typeof payload !== 'object') return 'Live character state updated';
  const kind = String(payload.kind || '').toLowerCase();
  if (kind === 'equip') {
    const item = payload.item_name || 'Item';
    const slot = payload.slot || 'slot';
    const prefix = payload.auto_initialized ? 'Started Live & equipped' : 'Equipped';
    return `${prefix} ${item} → ${slot}`;
  }
  if (kind === 'unequip') {
    return `Unequipped ${payload.replaced_item || payload.slot || 'slot'}`;
  }
  if (kind === 'init') {
    const modeLabel = payload.mode === 'from_planned' ? 'seeded from Planned' : 'fresh empty sheet';
    return `Live tracking active (${modeLabel}, Lv ${payload.level || '?'})`;
  }
  if (kind === 'tree') return 'Saved live passive tree (live.toml)';
  if (kind === 'skills') return 'Updated live skill gems (live.toml)';
  if (kind === 'snapshot') return 'Saved PoB2 snapshot to live.toml';
  return 'Live character state updated';
}

export function createLiveActionsController({
  appState,
  api,
  hotReload,
  dataCache,
  getCompanion,
  syncAllPanels,
  loadOverviewOnly,
  loadActiveCharacter,
  showToast,
}) {
  const commitLiveOverview = async (overview, { switchToLive = false } = {}) => {
    const slug = appState.activeSlug;
    if (!slug) return;
    dataCache.invalidateOverviewCache(slug);
    appState.charactersResp = await api.listCharacters();
    if (switchToLive) {
      appState.specSource = 'live';
      if (!api.isOffline) writeSavedSpecSource(slug, 'live');
    }
    if (overview && appState.specSource === 'live') {
      appState.overview = overview;
      const ms = overview.milestone || appState.milestone;
      dataCache.setOverviewCache(slug, 'live', ms, appState.guardrailProfile, overview);
      syncAllPanels({ preserveCamera: true });
    } else {
      await loadOverviewOnly({ preserveCamera: true, force: true });
    }
  };

  return {
    async initLive({ mode = 'fresh', scanGear = false } = {}) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      const overview = await api.initLiveSpec(appState.activeSlug, {
        mode,
        milestone: appState.milestone,
      });
      await commitLiveOverview(overview, { switchToLive: true });
      if (scanGear) {
        await getCompanion()?.setClipboardMode?.('equip', { enableWatch: true });
        showToast('Live sheet created & Scan Gear armed — Ctrl+C equipped items in PoE 2', 'good');
      } else {
        showToast(
          mode === 'from_planned' ? 'Seeded live.toml from Planned split' : 'Started fresh live.toml tracking',
          'good'
        );
      }
    },
    async equipLive(payload) {
      if (!appState.activeSlug || api.isOffline) return null;
      hotReload.markLocalMutation();
      const res = await api.equipLiveItem(appState.activeSlug, {
        milestone: appState.milestone,
        ...payload,
      });
      await commitLiveOverview(res?.overview, { switchToLive: Boolean(res?.auto_initialized) });
      showToast(
        payload.unequip
          ? `Unequipped ${res?.replaced_item || res?.slot || payload.slot}`
          : `Equipped ${res?.item_name || 'item'} → ${res?.slot || 'Live'}`,
        'good'
      );
      return res;
    },
    async toggleLiveNode(step, allocated) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      const poolMap = { ws1: 'ws1', ws2: 'ws2', ws3: 'ws3', asc: 'set0', set0: 'set0' };
      try {
        const overview = await api.saveLiveTree(appState.activeSlug, {
          milestone: appState.milestone,
          toggle_node: {
            node_id: Number(step.node_id),
            allocated: Boolean(allocated),
            pool: poolMap[step.pool] || 'set0',
            attribute: step.attribute_choice || undefined,
          },
        });
        await commitLiveOverview(overview);
      } catch (err) {
        showToast(err?.message || 'Illegal passive tree change for live.toml', 'bad');
        throw err;
      }
    },
    async updateLiveSkills(action) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      const overview = await api.updateLiveSkills(appState.activeSlug, {
        milestone: appState.milestone,
        ...action,
      });
      await commitLiveOverview(overview);
    },
    async toggleLiveSkillStep(stepId, completed) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      const overview = await api.updateLiveSkills(appState.activeSlug, {
        milestone: appState.milestone,
        action: 'apply_roadmap_step',
        step_id: stepId,
        completed: Boolean(completed),
      });
      await commitLiveOverview(overview);
    },
    async startScanGear() {
      if (!appState.activeSlug || api.isOffline) return;
      const chars = appState.charactersResp?.characters || [];
      const activeChar = chars.find((c) => c.slug === appState.activeSlug);
      if (activeChar && !activeChar.has_live_spec) {
        await this.initLive({ mode: 'fresh', scanGear: true });
        return;
      }
      await getCompanion()?.setClipboardMode?.('equip', { enableWatch: true });
      showToast('Scan Gear armed — hover equipped items in PoE 2 and press Ctrl+C', 'good');
    },
    async saveTreeEdits(body) {
      if (!appState.activeSlug) return;
      hotReload.markLocalMutation();
      dataCache.invalidateOverviewCache(appState.activeSlug);
      const isLive = appState.specSource === 'live';
      appState.overview = isLive
        ? await api.saveLiveTree(appState.activeSlug, { milestone: appState.milestone, ...body })
        : await api.saveTree(appState.activeSlug, { milestone: appState.milestone, ...body });
      const savedMs = appState.overview?.milestone || appState.milestone;
      dataCache.setOverviewCache(appState.activeSlug, appState.specSource, savedMs, appState.guardrailProfile, appState.overview);
      syncAllPanels({ preserveCamera: true });
      const isOverride =
        !isLive &&
        appState.overview?.milestone_source &&
        typeof appState.overview.milestone_source === 'object' &&
        'override_file' in appState.overview.milestone_source;
      showToast(
        isLive
          ? 'Saved updated live passive tree to live.toml'
          : isOverride
            ? `Saved ${MILESTONE_LABELS[savedMs] || savedMs} split tree (spec.${savedMs}.toml)`
            : 'Saved updated passive tree to spec.toml',
        'good'
      );
    },
    async evalItemWithCache(body, { onCopilotDirty }) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      const res = await api.evalItem(appState.activeSlug, {
        milestone: appState.milestone,
        spec_source: appState.specSource,
        ...body,
      });
      if (res?.record && appState.overview) {
        const prependLoot = (ov) => {
          const prev = Array.isArray(ov.loot_evals) ? ov.loot_evals : [];
          ov.loot_evals = [res.record, ...prev.filter((r) => r.id !== res.record.id)];
        };
        dataCache.patchOverviewCacheForSlug(appState.activeSlug, prependLoot);
        prependLoot(appState.overview);
        onCopilotDirty?.();
        return res;
      }
      dataCache.invalidateOverviewCache(appState.activeSlug);
      await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false, force: true });
      return res;
    },
    async inspectClipboardWithCache(body, { onCopilotDirty, onInsight } = {}) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      const res = await api.inspectClipboard(appState.activeSlug, {
        milestone: appState.milestone,
        spec_source: appState.specSource,
        ...body,
      });
      if (res?.result_kind === 'item') {
        const evalRes = res.item_eval;
        if (evalRes?.record && appState.overview) {
          const prependLoot = (ov) => {
            const prev = Array.isArray(ov.loot_evals) ? ov.loot_evals : [];
            ov.loot_evals = [evalRes.record, ...prev.filter((r) => r.id !== evalRes.record.id)];
          };
          dataCache.patchOverviewCacheForSlug(appState.activeSlug, prependLoot);
          prependLoot(appState.overview);
          onCopilotDirty?.();
        } else {
          dataCache.invalidateOverviewCache(appState.activeSlug);
          await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false, force: true });
        }
        return res;
      }
      if (res?.result_kind === 'insight' && res.insight) {
        onInsight?.(res.insight);
      }
      return res;
    },
    async updateCharacterMeta({ in_game_name, current_level, ascendancy }) {
      if (!appState.activeSlug || api.isOffline) return;
      hotReload.markLocalMutation();
      await api.patchCharacter(appState.activeSlug, { in_game_name, current_level, ascendancy });
      dataCache.invalidateOverviewCache(appState.activeSlug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast(`Updated character profile (Lv ${current_level})`, 'good');
    },
    async exportBuild({ install, create_dir }) {
      if (!appState.activeSlug) return null;
      const ms = appState.milestone;
      const res = await api.exportBuild(appState.activeSlug, { install, create_dir, milestone: install ? undefined : ms });
      showToast(install ? 'Installed .build files' : `Generated PoB2 share code (${MILESTONE_LABELS[ms] || ms})`, 'good');
      return res;
    },
    async exportFilter({ install, create_dir } = {}) {
      if (!appState.activeSlug) return null;
      const res = await api.exportFilter(appState.activeSlug, { install: Boolean(install), create_dir: Boolean(create_dir), milestone: appState.milestone });
      showToast(res?.installed_path ? `Installed ${res.filename} to PoE 2` : `Generated ${res?.filename || 'loot filter'} (${res?.rule_blocks_count || 0} rules)`, 'good');
      return res;
    },
    async updateQuestReward(body) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      const res = await api.updateCharacterQuest(appState.activeSlug, body);
      dataCache.invalidateOverviewCache(appState.activeSlug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast('Updated permanent quest reward & recalculated PoB2 stats', 'good');
      return res;
    },
    async updateDeath(deathId, body, upsertOverviewDeath) {
      if (!appState.activeSlug || !deathId) return null;
      hotReload.markLocalMutation();
      const res = await api.updateDeath(appState.activeSlug, deathId, body);
      if (!upsertOverviewDeath(res?.entry, deathId)) {
        dataCache.invalidateOverviewCache(appState.activeSlug);
        await loadOverviewOnly({ preserveCamera: true, force: true });
      }
      showToast('Updated death recap & Pass 4 floor check', 'good');
      return res;
    },
    async logDeath(body, upsertOverviewDeath) {
      if (!appState.activeSlug) return null;
      hotReload.markLocalMutation();
      const res = await api.logDeath(appState.activeSlug, {
        milestone: appState.milestone,
        spec_source: appState.specSource,
        ...body,
      });
      if (!upsertOverviewDeath(res?.entry)) {
        dataCache.invalidateOverviewCache(appState.activeSlug);
        await loadOverviewOnly({ preserveCamera: true, force: true });
      }
      showToast(`Logged ${MILESTONE_LABELS[appState.milestone] || appState.milestone} death recap & checked floors`, 'warn');
      return res;
    },
    async switchCharacter(slug) {
      if (!slug || slug === appState.activeSlug) return;
      hotReload.markLocalMutation();
      if (!api.isOffline) await api.setActiveCharacter(slug);
      appState.activeSlug = slug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Switched to ${slug}`, 'good');
    },
    async createCharacter(payload) {
      hotReload.markLocalMutation();
      const created = await api.createCharacter({ ...payload, activate: true });
      const nextSlug = created?.slug || payload.slug;
      dataCache.invalidateOverviewCache(nextSlug);
      appState.charactersResp = await api.listCharacters();
      appState.activeSlug = nextSlug;
      appState.specSource = 'planned';
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Created profile ${nextSlug}`, 'good');
    },
    async changeGuardrail(profile) {
      if (!profile || profile === appState.guardrailProfile) return;
      hotReload.markLocalMutation();
      appState.guardrailProfile = profile;
      if (appState.activeSlug && !api.isOffline) {
        await api.patchCharacter(appState.activeSlug, { guardrail_profile: profile });
        dataCache.invalidateOverviewCache(appState.activeSlug);
      }
      await loadOverviewOnly({ preserveCamera: true, force: true });
      showToast(`Guardrail profile: ${profile}`, 'info');
    },
  };
}

export function ensureLiveDialogsHost(appRoot) {
  const existing = document.getElementById('live-dialogs-mount');
  if (existing) return existing;
  const el = document.createElement('div');
  el.id = 'live-dialogs-mount';
  appRoot?.appendChild(el);
  return el;
}
