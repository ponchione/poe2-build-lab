/**
 * Main entry point for poe2-build-lab Interactive Skill Tree & Workbench UI.
 */

import { createApiClient, detectBootstrapMode } from './api.js';
import { escapeHtml } from './core.js';
import { mountCopilotPanel } from './panels/copilot.js';
import { mountExplorerPanel } from './panels/explorer.js';
import { mountHeaderPanel } from './panels/header.js';
import { mountSkillsGearPanel } from './panels/skills_gear.js';
import { mountStatsPanel } from './panels/stats.js';
import { mountSkillTreeCanvas } from './tree-canvas.js';

export async function bootstrapApp() {
  const { mode, bootstrap } = detectBootstrapMode(window);
  const api = createApiClient({ mode, bootstrap });

  const headerMount = document.getElementById('header-mount');
  const treeMount = document.getElementById('tree-mount');
  const emptyMount = document.getElementById('empty-state-mount');
  const toastMount = document.getElementById('toast-mount');
  const tabBtns = document.querySelectorAll('[data-workbench-tab]');
  const tabPanels = document.querySelectorAll('[data-tab-panel]');
  const statsMount = document.getElementById('panel-stats');
  const skillsMount = document.getElementById('panel-skills');
  const copilotMount = document.getElementById('panel-copilot');
  const explorerMount = document.getElementById('panel-explorer');

  const appState = {
    health: null,
    charactersResp: { active_slug: null, characters: [] },
    activeSlug: null,
    specSource: 'planned',
    milestone: 'endgame',
    guardrailProfile: 'balanced',
    geometry: null,
    overview: null,
    activeTab: 'stats',
  };

  function showToast(message, tone = 'info') {
    if (!toastMount) return;
    const item = document.createElement('div');
    item.className = `toast toast-${tone}`;
    item.textContent = message;
    toastMount.appendChild(item);
    setTimeout(() => {
      item.remove();
    }, 3600);
  }

  function setWorkbenchTab(tabName) {
    appState.activeTab = tabName;
    tabBtns.forEach((btn) => {
      const active = btn.dataset.workbenchTab === tabName;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', String(active));
    });
    tabPanels.forEach((panel) => {
      const active = panel.dataset.tabPanel === tabName;
      panel.classList.toggle('hidden', !active);
    });
  }

  tabBtns.forEach((btn) => {
    btn.addEventListener('click', () => setWorkbenchTab(btn.dataset.workbenchTab));
  });

  const headerPanel = mountHeaderPanel(headerMount, {
    mode,
    onSwitchCharacter: async (slug) => {
      await api.setActiveCharacter(slug);
      appState.activeSlug = slug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Switched to ${slug}`, 'good');
    },
    onCreateCharacter: async (payload) => {
      const created = await api.createCharacter(payload);
      const nextSlug = created?.slug || payload.slug;
      await api.setActiveCharacter(nextSlug);
      appState.charactersResp = await api.listCharacters();
      appState.activeSlug = nextSlug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Created profile ${nextSlug}`, 'good');
    },
    onChangeSpecSource: async (spec) => {
      appState.specSource = spec;
      await loadOverviewOnly({ preserveCamera: true });
    },
    onChangeMilestone: async (milestone) => {
      appState.milestone = milestone;
      if (appState.activeSlug && !api.isOffline) {
        await api.patchCharacter(appState.activeSlug, { current_milestone: milestone });
      }
      await loadOverviewOnly({ preserveCamera: true });
    },
    onChangeGuardrail: async (profile) => {
      appState.guardrailProfile = profile;
      if (appState.activeSlug && !api.isOffline) {
        await api.patchCharacter(appState.activeSlug, { guardrail_profile: profile });
      }
      await loadOverviewOnly({ preserveCamera: true });
      showToast(`Guardrail profile: ${profile}`, 'info');
    },
    onExportBuild: async ({ install, create_dir }) => {
      if (!appState.activeSlug) return null;
      const res = await api.exportBuild(appState.activeSlug, { install, create_dir });
      showToast(install ? 'Installed .build files' : 'Generated PoB2 share code', 'good');
      return res;
    },
  });

  const statsPanel = mountStatsPanel(statsMount);

  const skillsPanel = mountSkillsGearPanel(skillsMount, {
    isOffline: api.isOffline,
    onRankSupports: async (body) => {
      if (!appState.activeSlug) return null;
      return api.rankSupports(appState.activeSlug, body);
    },
    onRunSensitivity: async () => {
      if (!appState.activeSlug) return null;
      return api.runSensitivity(appState.activeSlug);
    },
    onEvalItem: async (body) => {
      if (!appState.activeSlug) return null;
      const res = await api.evalItem(appState.activeSlug, body);
      // Refresh overview so loot_evals history stays synchronized
      await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false });
      return res;
    },
  });

  const copilotPanel = mountCopilotPanel(copilotMount, {
    isOffline: api.isOffline,
    onLogDeath: async (body) => {
      if (!appState.activeSlug) return null;
      await api.logDeath(appState.activeSlug, body);
      await loadOverviewOnly({ preserveCamera: true });
      showToast('Logged death recap & checked Pass 4 floors', 'warn');
    },
  });

  const treeCanvas = mountSkillTreeCanvas(treeMount, {
    isOffline: api.isOffline,
    treeAssets: bootstrap?.tree_assets || null,
    onPreviewEvaluate: async (body) => {
      if (!appState.activeSlug) return null;
      return api.evalPreview(appState.activeSlug, body);
    },
    onTreeSave: async (body) => {
      if (!appState.activeSlug) return;
      const updated = await api.saveTree(appState.activeSlug, body);
      appState.overview = updated;
      syncAllPanels({ preserveCamera: true });
      showToast('Saved updated passive tree to spec.toml', 'good');
    },
    onSelectMilestoneOverview: async (milestone) => {
      appState.milestone = milestone;
      await loadOverviewOnly({ preserveCamera: true });
      showToast(`Loaded PoB2 eval for ${milestone}`, 'info');
    },
  });

  mountExplorerPanel(explorerMount, {
    isOffline: api.isOffline,
    onSearch: (opts) => api.searchIndex(opts),
    onSynergy: (opts) => api.querySynergy(opts),
    onFocusNode: (nodeId) => treeCanvas.focusNode(nodeId),
  });

  function syncAllPanels({ preserveCamera = false, updateSkillsPanel = true } = {}) {
    const chars = appState.charactersResp?.characters || [];
    const activeChar = chars.find((c) => c.slug === appState.activeSlug) || appState.overview?.character || null;

    if (activeChar) {
      appState.milestone = appState.overview?.milestone || activeChar.current_milestone || appState.milestone;
      appState.guardrailProfile = activeChar.guardrail_profile || appState.guardrailProfile;
    }

    headerPanel.update({
      health: appState.health,
      charactersResp: appState.charactersResp,
      activeSlug: appState.activeSlug,
      specSource: appState.specSource,
      milestone: appState.milestone,
      guardrailProfile: appState.guardrailProfile,
    });

    const isEmpty = chars.length === 0 && !appState.overview;
    emptyMount.classList.toggle('hidden', !isEmpty);
    if (isEmpty) {
      emptyMount.innerHTML = `
        <div class="empty-card">
          <h2>Welcome to poe2-build-lab</h2>
          <p>No character profiles exist in <code>builds/</code> yet. Create your first Path of Exile 2 v1.0 character to unlock the live skill-tree workbench, 6-pass audit, and co-pilot.</p>
          <button type="button" class="btn btn-primary" data-empty-create>+ Create Character</button>
        </div>
      `;
      emptyMount.querySelector('[data-empty-create]')?.addEventListener('click', () => headerPanel.openNewCharacterModal());
    }

    treeCanvas.setData({
      geometry: appState.geometry,
      overview: appState.overview,
      preserveCamera,
    });

    statsPanel.render(appState.overview);
    if (updateSkillsPanel) skillsPanel.update(appState.overview);
    copilotPanel.update(appState.overview);
  }

  async function loadOverviewOnly({ preserveCamera = true, updateSkillsPanel = true } = {}) {
    if (!appState.activeSlug) return;
    try {
      const overview = await api.getOverview(appState.activeSlug, {
        spec: appState.specSource,
        milestone: appState.milestone,
      });
      appState.overview = overview;
      const cls = overview?.character?.class || appState.geometry?.class;
      const asc = overview?.character?.ascendancy || '';
      if (
        cls &&
        (!appState.geometry || appState.geometry.class !== cls || (appState.geometry.ascendancy || '') !== asc)
      ) {
        appState.geometry = await api.getTreeGeometry(cls, asc);
      }
      syncAllPanels({ preserveCamera, updateSkillsPanel });
    } catch (err) {
      showToast(err.message || 'Failed to load build overview', 'bad');
    }
  }

  async function loadActiveCharacter({ preserveCamera = false } = {}) {
    const chars = appState.charactersResp?.characters || [];
    if (chars.length === 0) {
      appState.overview = null;
      appState.geometry = null;
      syncAllPanels({ preserveCamera });
      return;
    }

    const activeChar = chars.find((c) => c.slug === appState.activeSlug) || chars[0];
    appState.activeSlug = activeChar.slug;
    appState.milestone = activeChar.current_milestone || 'endgame';
    appState.guardrailProfile = activeChar.guardrail_profile || 'balanced';

    const [overview, geometry] = await Promise.all([
      api.getOverview(appState.activeSlug, {
        spec: appState.specSource,
        milestone: appState.milestone,
      }),
      api.getTreeGeometry(activeChar.class, activeChar.ascendancy || ''),
    ]);

    appState.overview = overview;
    appState.geometry = geometry;
    syncAllPanels({ preserveCamera });
  }

  try {
    const [health, charactersResp] = await Promise.all([api.getHealth(), api.listCharacters()]);
    appState.health = health;
    appState.charactersResp = charactersResp || { active_slug: null, characters: [] };
    appState.activeSlug =
      appState.charactersResp.active_slug ||
      health?.active_character ||
      appState.charactersResp.characters?.[0]?.slug ||
      null;

    await loadActiveCharacter({ preserveCamera: false });
  } catch (err) {
    showToast(`Bootstrap error: ${escapeHtml(err.message || String(err))}`, 'bad');
    syncAllPanels();
  }
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => {
      bootstrapApp();
    });
  } else {
    bootstrapApp();
  }
}
