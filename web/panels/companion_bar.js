import {
  applyCompanionSseEvent, createCompanionClient, createDefaultCompanionState, formatAutoInstallSummary,
  formatCompanionZone, formatLootEvalNotification, formatPendingDeathToast, formatShareCodeBanner,
  formatUpstreamUpdateToast, getCompanionIndicator, hasCompanionAlert, renderShareBannerHtml,
  renderUpstreamCardHtml, upstreamUpdateKey,
} from '../companion_api.js';
import {
  applySwitchRoleFallback, formatLiveUpdatedToast, patchOverviewLootEvals, upsertDeathInOverview,
} from '../live_state.js';
import { mountCompanionHudControls, playBrowserHudChime, resolveCompanionHudChime } from './companion_hud_controls.js';
import {
  bindCompanionOverlayFallbacks, buildCompanionBannersHtml, buildCompanionOverlayHtml,
  buildCompanionTriggerHtml, formatClipboardModeMeta,
} from './companion_view.js';
import { mountNewCharacterBanner } from './companion_new_character.js';
import { createCompanionZoneCoordinator } from './companion_zone.js';
import { formatClipboardInsightNotification } from './copilot_insights.js';

export function mountCompanionControls({
  triggerHost, bannerHost, overlayHost, mode = 'live',
  companionClient, getActiveSlug, onSnapshotSaved, onToast, onStopRequested, onTrackNewCharacter,
} = {}) {
  const isLive = mode === 'live';
  let status = createDefaultCompanionState(), connectionState = isLive ? 'connecting' : mode;
  let savingSnapshot = false, toggling = false, hasHydrated = false, lastBannerHtml = '', lastUpstreamHtml = '';

  if (triggerHost) triggerHost.innerHTML = buildCompanionTriggerHtml(isLive);
  if (bannerHost) bannerHost.innerHTML = buildCompanionBannersHtml();
  if (overlayHost) overlayHost.innerHTML = buildCompanionOverlayHtml();

  const triggerBtn = triggerHost?.querySelector('[data-action="companion-toggle"]');
  const triggerDot = triggerHost?.querySelector('[data-companion-dot]');
  const scanPill = triggerHost?.querySelector('[data-companion-scan-pill]');
  const alertDot = triggerHost?.querySelector('[data-companion-alert-dot]');
  const shareBanner = bannerHost?.querySelector('[data-share-banner]');
  const scanBanner = bannerHost?.querySelector('[data-scan-gear-banner]');
  const scanDoneBtn = bannerHost?.querySelector('[data-scan-gear-done]');
  const q = (sel) => overlayHost?.querySelector(sel);
  const popoverEl = q('#companion-popover'), closePopBtn = q('[data-comp-close]'), statePill = q('[data-comp-state-pill]');
  const watchBadge = q('[data-comp-watch-badge]'), autoInstallMeta = q('[data-comp-autoinstall-meta]');
  const clipModeMeta = q('[data-comp-mode-meta]');
  const clipModeBtns = Array.from(overlayHost?.querySelectorAll('[data-comp-clip-mode]') || []);
  const logBadge = q('[data-comp-log-badge]'), zoneMeta = q('[data-comp-zone-meta]'), hudMount = q('[data-comp-hud-mount]');
  const upstreamCard = q('[data-comp-upstream-card]'), lastErrEl = q('[data-comp-last-err]'), stopBtn = q('[data-comp-stop-btn]');
  const shutdownDialog = q('#companion-shutdown-dialog'), stoppedDialog = q('#companion-stopped-dialog');
  const toggleInputs = Array.from(overlayHost?.querySelectorAll('[data-comp-toggle]') || []);
  const hudControls = mountCompanionHudControls({ host: hudMount, isLive, companionClient, onStateChange: setState, onToast });
  const newCharBanner = mountNewCharacterBanner({
    host: bannerHost?.querySelector('[data-new-char-banner]'), onToast, onTrack: onTrackNewCharacter,
    onDismiss: async () => { const next = await companionClient?.updateCompanion({ dismiss_pending_new_character: true }); if (next) setState(next); },
  });

  applySwitchRoleFallback(toggleInputs);

  const { hidePopoverPanel, openDialog: openCompanionDialog } = bindCompanionOverlayFallbacks({
    popoverEl, triggerBtn, stopBtn, shutdownDialog, isLive,
  });

  popoverEl?.addEventListener('toggle', (e) => {
    if (e.newState === 'open' && isLive && !hasHydrated && companionClient) {
      companionClient.getStatus().then((snap) => { hasHydrated = true; setState(snap); }).catch(() => {});
    }
  });
  closePopBtn?.addEventListener('click', () => hidePopoverPanel({ restoreFocus: true }));

  shutdownDialog?.addEventListener('close', async () => {
    const choice = shutdownDialog.returnValue;
    shutdownDialog.returnValue = '';
    if (choice !== 'confirm' || !companionClient) return;
    try {
      await companionClient.shutdownSession();
      connectionState = 'stopped';
      onStopRequested?.();
      render();
      openCompanionDialog(stoppedDialog);
    } catch (err) {
      onToast?.(err.message || 'Failed to stop companion session', 'bad');
    }
  });
  stoppedDialog?.addEventListener('cancel', (e) => e.preventDefault());

  async function applyClipboardMode(nextMode, { enableWatch = false } = {}) {
    if (!isLive || !companionClient || toggling) return;
    toggling = true;
    render();
    try {
      const payload = { clipboard_mode: nextMode };
      if (enableWatch) payload.watch_enabled = true;
      const next = await companionClient.updateCompanion(payload);
      if (next) setState(next);
    } catch (err) {
      onToast?.(err.message || 'Failed to update clipboard mode', 'bad');
    } finally {
      toggling = false;
      render();
    }
  }

  clipModeBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const targetMode = btn.dataset.compClipMode === 'equip' ? 'equip' : 'evaluate';
      if (targetMode === (status.clipboard_mode || 'evaluate')) return;
      applyClipboardMode(targetMode, { enableWatch: targetMode === 'equip' && !status.watch_enabled });
    });
  });
  scanDoneBtn?.addEventListener('click', () => applyClipboardMode('evaluate'));

  toggleInputs.forEach((input) => {
    input.addEventListener('change', async () => {
      if (!isLive || !companionClient || toggling) return;
      const field = input.dataset.compToggle;
      toggling = true;
      toggleInputs.forEach((el) => { el.disabled = true; });
      try {
        const next = await companionClient.updateCompanion({ [field]: Boolean(input.checked) });
        if (next) setState(next);
      } catch (err) {
        input.checked = Boolean(status[field]);
        onToast?.(err.message || `Failed to update ${field}`, 'bad');
      } finally {
        toggling = false;
        render();
      }
    });
  });

  shareBanner?.addEventListener('click', async (e) => {
    const pending = status.pending_share_code;
    if (!pending || !companionClient || savingSnapshot) return;
    if (e.target.closest('[data-banner-save]')) {
      const slug = getActiveSlug?.();
      if (!slug) return;
      savingSnapshot = true;
      renderShareBanner();
      try {
        await companionClient.snapshotClipboard(slug, { code: pending.code, note: 'Captured via Companion clipboard' });
        status = { ...status, pending_share_code: null };
        render();
        await onSnapshotSaved?.(slug);
        onToast?.(`Saved live snapshot for ${slug} — Spec: Live & Diff unlocked`, 'good');
      } catch (err) {
        onToast?.(err.message || 'Failed to save PoB2 share code snapshot', 'bad');
      } finally {
        savingSnapshot = false;
        render();
      }
    } else if (e.target.closest('[data-banner-dismiss]')) {
      try {
        const next = await companionClient.updateCompanion({ clear_pending_share_code: true });
        if (next) setState(next);
      } catch (err) {
        onToast?.(err.message || 'Failed to dismiss share code banner', 'bad');
      }
    }
  });

  async function runUpstreamAction(isCheck) {
    const up = status.upstream || {};
    if (!companionClient || !isLive || up.checking || up.applying) return;
    try {
      const snap = isCheck ? await companionClient.checkUpstream() : await companionClient.applyUpstream();
      status = applyCompanionSseEvent(status, 'upstream_status', snap);
      render();
      onToast?.(isCheck ? 'Started upstream PoB2 impact qualification...' : 'Applying upstream PoB2 update & rebuilding index...', 'info');
    } catch (err) {
      onToast?.(err.message || (isCheck ? 'Upstream check failed' : 'Upstream apply failed'), 'bad');
    }
  }

  upstreamCard?.addEventListener('click', (e) => {
    const isCheck = Boolean(e.target.closest('[data-upstream-check]'));
    const isApply = Boolean(e.target.closest('[data-upstream-apply]'));
    if (isCheck || isApply) runUpstreamAction(isCheck);
  });

  function renderShareBanner() {
    if (!shareBanner) return;
    const pending = status.pending_share_code;
    if (!isLive || !pending) {
      shareBanner.classList.add('hidden');
      if (lastBannerHtml) { shareBanner.innerHTML = ''; lastBannerHtml = ''; }
      return;
    }
    const html = renderShareBannerHtml(pending, savingSnapshot);
    shareBanner.classList.remove('hidden');
    if (html !== lastBannerHtml) { shareBanner.innerHTML = html; lastBannerHtml = html; }
  }

  function renderUpstreamCard() {
    if (!upstreamCard) return;
    const html = renderUpstreamCardHtml(status.upstream || {}, { activeSlug: getActiveSlug?.() || '', isLive });
    if (html !== lastUpstreamHtml) { upstreamCard.innerHTML = html; lastUpstreamHtml = html; }
  }

  function render() {
    const ind = getCompanionIndicator(status, connectionState, mode);
    const clipMode = status.clipboard_mode === 'equip' ? 'equip' : 'evaluate';
    const isScanning = isLive && Boolean(status.watch_enabled) && clipMode === 'equip';
    if (triggerDot) triggerDot.className = `status-dot ${ind.dotClass}`;
    if (scanPill) scanPill.classList.toggle('hidden', !isScanning);
    if (alertDot) alertDot.classList.toggle('hidden', !isLive || !hasCompanionAlert(status));
    if (scanBanner) scanBanner.classList.toggle('hidden', !isScanning);
    if (statePill) { statePill.className = `badge badge-${ind.tone}`; statePill.textContent = ind.label; }
    if (watchBadge) {
      watchBadge.className = `badge badge-${status.watch_enabled ? 'good' : 'neutral'}`;
      watchBadge.textContent = status.watch_enabled ? 'Watch: ON' : 'Watch: PAUSED';
    }
    if (clipModeMeta) clipModeMeta.textContent = formatClipboardModeMeta(clipMode, status.watch_enabled);
    clipModeBtns.forEach((btn) => {
      const active = btn.dataset.compClipMode === clipMode;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-pressed', String(active));
      btn.disabled = !isLive || toggling || connectionState === 'stopped';
    });
    if (autoInstallMeta) autoInstallMeta.textContent = formatAutoInstallSummary(status.last_auto_install);
    if (logBadge) {
      logBadge.className = `badge badge-${!status.client_log_enabled ? 'neutral' : status.client_log_attached ? 'good' : 'warn'}`;
      logBadge.textContent = !status.client_log_enabled ? 'Paused' : status.client_log_attached ? 'Attached' : 'Not Found';
    }
    if (zoneMeta) {
      zoneMeta.textContent = formatCompanionZone(status.current_zone) || (status.client_log_attached ? 'Waiting for zone change...' : 'Client.txt not attached');
      zoneMeta.title = status.client_txt_path || '';
    }
    for (const input of toggleInputs) {
      input.checked = Boolean(status[input.dataset.compToggle]);
      input.disabled = !isLive || toggling || connectionState === 'stopped';
    }
    if (lastErrEl) { lastErrEl.textContent = status.last_error || ''; lastErrEl.classList.toggle('hidden', !status.last_error); }
    if (stopBtn) stopBtn.disabled = !isLive || connectionState === 'stopped';
    hudControls.update(status, { connectionState });
    renderUpstreamCard();
    renderShareBanner();
    newCharBanner.render(isLive ? status.pending_new_character : null);
  }

  function setState(nextState) {
    status = applyCompanionSseEvent(status, 'companion_state', nextState);
    hasHydrated = true;
    render();
  }

  render();
  return {
    setState,
    getState: () => status,
    applyEvent(eventName, payload) {
      status = applyCompanionSseEvent(status, eventName, payload);
      if (eventName === 'companion_state') hasHydrated = true;
      render();
      return status;
    },
    setConnectionState(next) { connectionState = next; render(); },
    setClipboardMode: applyClipboardMode,
    applyUpstream: () => runUpstreamAction(false),
    render,
  };
}

export function wireCompanionWorkbench({
  mode, headerPanel, copilotPanel, appState, api, hotReload = null,
  invalidateOverviewCache, patchOverviewCacheForSlug, invalidateAllCaches,
  loadOverviewOnly, loadActiveCharacter, syncAllPanels, setWorkbenchTab, showToast,
  onEquipLootRecord = null, onSwitchMilestone = null,
}) {
  const client = createCompanionClient({ mode });
  let subscription = null, wasCheckingUpstream = false, wasApplyingUpstream = false, promptedUpstreamKey = '';
  const zoneCoordinator = createCompanionZoneCoordinator({
    headerPanel, copilotPanel, appState, showToast, onSwitchMilestone, setWorkbenchTab,
  });

  const controls = mountCompanionControls({
    triggerHost: headerPanel.getCompanionTriggerMount?.(),
    bannerHost: document.getElementById('companion-banner-mount'),
    overlayHost: document.getElementById('companion-overlay-mount'),
    mode,
    companionClient: client,
    getActiveSlug: () => appState.activeSlug,
    onToast: showToast,
    onStopRequested: () => subscription?.close(),
    onTrackNewCharacter: async (pending) => {
      hotReload?.markLocalMutation?.();
      const profile = await client.trackNewCharacter(pending.character_name);
      invalidateOverviewCache(profile.slug);
      appState.charactersResp = await api.listCharacters();
      appState.activeSlug = profile.slug;
      await loadActiveCharacter({ preserveCamera: false });
      showToast(`Tracking ${pending.character_name} as profile ${profile.slug}`, 'good');
    },
    onSnapshotSaved: async (slug) => {
      invalidateOverviewCache(slug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
    },
  });

  const patchDeathsAcrossCache = (slug, entry, deathId) => {
    if (!slug) return;
    if (entry && deathId) {
      patchOverviewCacheForSlug?.(slug, (ov) => upsertDeathInOverview(ov, entry, deathId));
      if (slug === appState.activeSlug && appState.overview) {
        upsertDeathInOverview(appState.overview, entry, deathId);
        copilotPanel.update(appState.overview);
      }
    } else invalidateOverviewCache(slug);
  };

  const maybePromptUpstreamUpdate = (up) => {
    if (!up?.update_available || up.checking || up.applying || up.last_error) return;
    if (typeof document !== 'undefined' && document.querySelector('dialog[open]')) return;
    const key = upstreamUpdateKey(up);
    if (!key || key === promptedUpstreamKey) return;
    promptedUpstreamKey = key;
    showToast(formatUpstreamUpdateToast(up), 'info', { label: 'Apply & Reload', onClick: () => controls.applyUpstream() });
  };

  if (mode === 'live') {
    subscription = client.subscribe({
      onConnectionChange: (state) => controls.setConnectionState(state),
      onServerBootDetected: (health) => hotReload?.noteBootId(health?.boot_id, health?.asset_rev),
      onEvent: async (eventName, payload) => {
        if (eventName === 'hot_reload') {
          hotReload?.handleHotReload(payload);
          return;
        }
        const prevZone = controls.getState?.()?.current_zone || null;
        const nextStatus = controls.applyEvent(eventName, payload);
        if (nextStatus?.audio_cues_enabled && !nextStatus?.hud_backend_available) {
          const chime = resolveCompanionHudChime(eventName, payload, prevZone);
          if (chime) playBrowserHudChime(chime);
        }
        if (eventName === 'companion_state') {
          hotReload?.noteBootId(payload?.boot_id, payload?.asset_rev);
          copilotPanel.setPendingDeath?.(payload?.pending_death || null);
          copilotPanel.setClipboardInsights?.(payload?.recent_insights || []);
          zoneCoordinator.syncFromCompanionState(payload);
          wasCheckingUpstream = Boolean(payload?.upstream?.checking);
          wasApplyingUpstream = Boolean(payload?.upstream?.applying);
          maybePromptUpstreamUpdate(payload?.upstream);
        } else if (eventName === 'zone_entered') {
          zoneCoordinator.handleZoneEntered(payload);
        } else if (eventName === 'quest_zone') {
          zoneCoordinator.handleQuestZone(payload);
        } else if (eventName === 'share_code_detected') {
          if (typeof document !== 'undefined' && typeof document.ariaNotify === 'function') document.ariaNotify(formatShareCodeBanner(payload));
        } else if (eventName === 'live_updated') {
          const slug = payload?.slug;
          if (slug) invalidateOverviewCache(slug);
          showToast(formatLiveUpdatedToast(payload), 'good');
          try {
            appState.charactersResp = await api.listCharacters();
            if (slug === appState.activeSlug && payload?.kind === 'milestone' && payload.milestone) appState.milestone = payload.milestone;
            if (!slug || slug === appState.activeSlug) await loadOverviewOnly({ preserveCamera: true, force: true });
            else syncAllPanels({ preserveCamera: true, updateSkillsPanel: false });
          } catch {}
        } else if (eventName === 'clipboard_insight') {
          copilotPanel.addClipboardInsight?.(payload);
          const hasOpenModal = typeof document !== 'undefined' && Boolean(document.querySelector('dialog[open]'));
          if (!hasOpenModal) {
            const toast = formatClipboardInsightNotification(payload);
            showToast(toast.message, toast.tone, { label: 'View', onClick: () => setWorkbenchTab('copilot') });
          }
        } else if (eventName === 'loot_eval') {
          const toast = formatLootEvalNotification(payload), rec = payload?.record || null;
          const action = rec?.raw_text && onEquipLootRecord ? { label: 'Equip to Live', onClick: () => onEquipLootRecord(rec) } : null;
          showToast(toast.message, toast.tone, action);
          if (payload?.slug && rec) {
            patchOverviewCacheForSlug?.(payload.slug, (ov) => patchOverviewLootEvals(ov, rec));
            if (payload.slug === appState.activeSlug && appState.overview) {
              patchOverviewLootEvals(appState.overview, rec);
              copilotPanel.update(appState.overview);
            }
          } else if (payload?.slug === appState.activeSlug) {
            invalidateOverviewCache(appState.activeSlug);
            await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false, force: true });
          }
        } else if (eventName === 'level_up') {
          if (payload?.slug) invalidateOverviewCache(payload.slug);
          const msNote = payload?.milestone_updated && payload?.current_milestone ? ` · ${payload.current_milestone}` : '';
          showToast(`Level Up: ${payload?.character_name || payload?.slug} Lv ${payload?.level}${msNote}`, 'good');
          try {
            appState.charactersResp = await api.listCharacters();
            if (payload?.slug && payload.slug === appState.activeSlug) {
              if (payload.milestone_updated && payload.current_milestone) appState.milestone = payload.current_milestone;
              await loadOverviewOnly({ preserveCamera: true, force: true });
            } else syncAllPanels({ preserveCamera: true, updateSkillsPanel: false });
          } catch {}
        } else if (eventName === 'player_slain') {
          copilotPanel.setPendingDeath?.(payload);
          const entry = payload?.entry || null, deathId = payload?.death_id || entry?.id || entry?.timestamp_utc || null;
          patchDeathsAcrossCache(payload?.slug, entry, deathId);
          showToast(formatPendingDeathToast(payload), 'warn', {
            label: deathId ? 'Tag' : 'Pre-fill',
            onClick: () => {
              setWorkbenchTab('copilot');
              if (deathId && copilotPanel.focusDeathEntry) copilotPanel.focusDeathEntry(deathId);
              else copilotPanel.prefillFromPendingDeath?.(payload);
            },
          });
        } else if (eventName === 'death_updated') {
          const entry = payload?.entry || null;
          patchDeathsAcrossCache(payload?.slug, entry, entry?.id || entry?.timestamp_utc || null);
        } else if (eventName === 'build_auto_installed') {
          const n = (payload?.installed_paths || []).length;
          showToast(payload?.ok ? `Auto-installed .build (${n} ${n === 1 ? 'file' : 'files'})` : `Auto-install .build warning: ${payload?.error || 'failed'}`, payload?.ok ? 'good' : 'warn');
        } else if (eventName === 'upstream_status') {
          const checkingNow = Boolean(payload?.checking), applyingNow = Boolean(payload?.applying);
          if (wasApplyingUpstream && !applyingNow) {
            if (payload?.last_error) showToast(`Upstream apply failed: ${payload.last_error}`, 'bad');
            else {
              invalidateAllCaches?.();
              try {
                appState.health = await api.getHealth();
                await loadActiveCharacter({ preserveCamera: true });
                showToast('PoB2 upstream applied & workbench reloaded', 'good');
              } catch (err) { showToast(err.message || 'Reload after upstream apply failed', 'warn'); }
            }
          } else if (wasCheckingUpstream && !checkingNow && payload?.qualification_report) {
            showToast(payload?.last_error ? `Upstream check error: ${payload.last_error}` : 'Upstream impact qualification ready', payload?.last_error ? 'bad' : 'info');
          } else if (!checkingNow && !applyingNow) maybePromptUpstreamUpdate(payload);
          wasCheckingUpstream = checkingNow; wasApplyingUpstream = applyingNow;
        }
      },
    });
  }

  return {
    controls,
    setClipboardMode: (nextMode, opts) => controls.setClipboardMode(nextMode, opts),
    async clearPendingDeath() {
      if (mode !== 'live') return;
      try { const snap = await client.updateCompanion({ clear_pending_death: true }); if (snap) controls.setState(snap); copilotPanel.setPendingDeath?.(null); }
      catch (err) { showToast(err.message || 'Failed to clear pending death', 'bad'); }
    },
    close: () => subscription?.close(),
  };
}
