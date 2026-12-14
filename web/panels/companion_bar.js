/**
 * Live Companion header trigger, anchored control popover, share-code banner, and SSE workbench bridge.
 */

import { escapeHtml, isPointerOutsideRect } from '../core.js';
import {
  applyCompanionSseEvent,
  createCompanionClient,
  createDefaultCompanionState,
  formatAutoInstallSummary,
  formatCompanionZone,
  formatLootEvalNotification,
  formatPendingDeathToast,
  formatShareCodeBanner,
  formatShortSha,
  getCompanionIndicator,
  hasCompanionAlert,
  renderUpstreamQualificationHtml,
} from '../companion_api.js';

function openCompanionDialog(dialog) {
  if (!dialog || dialog.open) return;
  if (typeof dialog.showModal === 'function') dialog.showModal();
  else dialog.setAttribute('open', '');
}

export function mountCompanionControls({
  triggerHost, bannerHost, overlayHost, mode = 'live',
  companionClient, getActiveSlug, onSnapshotSaved, onToast, onStopRequested,
} = {}) {
  const isLive = mode === 'live';
  let status = createDefaultCompanionState();
  let connectionState = isLive ? 'connecting' : mode;
  let savingSnapshot = false;
  let toggling = false;
  let hasHydrated = false;
  let lastBannerHtml = '';
  let lastUpstreamHtml = '';

  if (triggerHost) {
    triggerHost.innerHTML = `<button type="button" id="companion-trigger-btn" class="btn btn-sm companion-trigger" popovertarget="companion-popover" data-action="companion-toggle" ${isLive ? '' : 'disabled'} title="${isLive ? 'Live Companion status, watcher & upstream updates' : 'Live Companion controls require poe2lab ui'}"><span class="status-dot" data-companion-dot aria-hidden="true"></span><span>Companion</span><span class="companion-alert-dot hidden" data-companion-alert-dot aria-hidden="true"></span></button>`;
  }

  if (bannerHost) {
    bannerHost.innerHTML = `<div class="companion-banner hidden" data-share-banner role="status" aria-live="polite"></div>`;
  }

  if (overlayHost) {
    overlayHost.innerHTML = `
      <div id="companion-popover" popover="auto" class="companion-popover" aria-label="Live Companion Controls">
        <div class="companion-pop-head">
          <div class="inline-join"><h2 class="companion-pop-title">Live Companion</h2><span class="badge badge-neutral" data-comp-state-pill>Idle</span></div>
          <button type="button" class="btn-icon" data-comp-close aria-label="Close Companion panel">✕</button>
        </div>
        <label class="companion-toggle-row">
          <div class="companion-toggle-copy">
            <div class="inline-join"><span class="companion-row-title">Clipboard Watcher</span><span class="badge badge-neutral" data-comp-watch-badge>Watch: PAUSED</span></div>
            <span class="companion-sub">Foreground-gated to PoE 2 + PoB2 only</span>
          </div>
          <input type="checkbox" switch data-comp-toggle="watch_enabled" />
        </label>
        <label class="companion-toggle-row">
          <div class="companion-toggle-copy">
            <span class="companion-row-title">Auto-install .build on Save</span>
            <span class="companion-sub" data-comp-autoinstall-meta>Exports to Windows BuildPlanner on tree save</span>
          </div>
          <input type="checkbox" switch data-comp-toggle="auto_install_build" />
        </label>
        <label class="companion-toggle-row">
          <div class="companion-toggle-copy">
            <div class="inline-join"><span class="companion-row-title">Game Log (Client.txt)</span><span class="badge badge-neutral" data-comp-log-badge>Off</span></div>
            <span class="companion-sub mono" data-comp-zone-meta>No zone detected yet</span>
          </div>
          <input type="checkbox" switch data-comp-toggle="client_log_enabled" />
        </label>
        <div class="companion-upstream-card" data-comp-upstream-card></div>
        <div class="alert alert-bad hidden" data-comp-last-err role="alert"></div>
        <div class="companion-pop-foot">
          <span class="companion-sub">Loopback 127.0.0.1</span>
          <button type="button" class="btn btn-sm btn-danger" commandfor="companion-shutdown-dialog" command="show-modal" data-comp-stop-btn>Stop Session</button>
        </div>
      </div>
      <dialog id="companion-shutdown-dialog" class="modal-dialog" closedby="any" aria-labelledby="companion-shutdown-title">
        <div class="modal-header"><h2 id="companion-shutdown-title">Stop Live Companion Session?</h2></div>
        <p class="companion-dialog-copy">This gracefully stops the local poe2lab server, clipboard watcher, and Client.txt tailer.</p>
        <form method="dialog" class="modal-footer">
          <button type="submit" value="cancel" class="btn" autofocus>Cancel</button>
          <button type="submit" value="confirm" class="btn btn-danger">Stop Session</button>
        </form>
      </dialog>
      <dialog id="companion-stopped-dialog" class="modal-dialog" closedby="none" aria-labelledby="companion-stopped-title">
        <div class="modal-header"><h2 id="companion-stopped-title">Session Stopped</h2></div>
        <p class="companion-dialog-copy">Session stopped — you may close this tab.</p>
      </dialog>
    `;
  }

  const triggerBtn = triggerHost?.querySelector('[data-action="companion-toggle"]');
  const triggerDot = triggerHost?.querySelector('[data-companion-dot]');
  const alertDot = triggerHost?.querySelector('[data-companion-alert-dot]');
  const shareBanner = bannerHost?.querySelector('[data-share-banner]');
  const popoverEl = overlayHost?.querySelector('#companion-popover');
  const closePopBtn = overlayHost?.querySelector('[data-comp-close]');
  const statePill = overlayHost?.querySelector('[data-comp-state-pill]');
  const watchBadge = overlayHost?.querySelector('[data-comp-watch-badge]');
  const autoInstallMeta = overlayHost?.querySelector('[data-comp-autoinstall-meta]');
  const logBadge = overlayHost?.querySelector('[data-comp-log-badge]');
  const zoneMeta = overlayHost?.querySelector('[data-comp-zone-meta]');
  const upstreamCard = overlayHost?.querySelector('[data-comp-upstream-card]');
  const lastErrEl = overlayHost?.querySelector('[data-comp-last-err]');
  const stopBtn = overlayHost?.querySelector('[data-comp-stop-btn]');
  const shutdownDialog = overlayHost?.querySelector('#companion-shutdown-dialog');
  const stoppedDialog = overlayHost?.querySelector('#companion-stopped-dialog');
  const toggleInputs = Array.from(overlayHost?.querySelectorAll('[data-comp-toggle]') || []);

  if (typeof HTMLInputElement !== 'undefined' && !('switch' in HTMLInputElement.prototype)) {
    toggleInputs.forEach((input) => input.setAttribute('role', 'switch'));
  }

  const supportsNativePopover = typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');
  const hidePopoverPanel = ({ restoreFocus = false } = {}) => {
    if (!popoverEl) return;
    if (supportsNativePopover && typeof popoverEl.hidePopover === 'function') {
      try { popoverEl.hidePopover(); } catch {}
    } else {
      popoverEl.classList.remove('is-open');
    }
    if (restoreFocus) triggerBtn?.focus();
  };

  if (popoverEl && !supportsNativePopover && triggerBtn) {
    triggerBtn.addEventListener('click', () => { if (isLive) popoverEl.classList.toggle('is-open'); });
    document.addEventListener('pointerdown', (e) => {
      if (popoverEl.classList.contains('is-open') && !popoverEl.contains(e.target) && !triggerBtn.contains(e.target)) hidePopoverPanel();
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && popoverEl.classList.contains('is-open')) hidePopoverPanel({ restoreFocus: true });
    });
  }

  popoverEl?.addEventListener('toggle', (e) => {
    if (e.newState === 'open' && isLive && !hasHydrated && companionClient) {
      companionClient.getStatus().then((snap) => { hasHydrated = true; setState(snap); }).catch(() => {});
    }
  });
  closePopBtn?.addEventListener('click', () => hidePopoverPanel({ restoreFocus: true }));

  if (stopBtn && shutdownDialog && typeof HTMLButtonElement !== 'undefined' && !('commandForElement' in HTMLButtonElement.prototype)) {
    stopBtn.addEventListener('click', () => { hidePopoverPanel(); openCompanionDialog(shutdownDialog); });
  } else {
    stopBtn?.addEventListener('click', () => hidePopoverPanel());
  }

  if (shutdownDialog && typeof HTMLDialogElement !== 'undefined' && !('closedBy' in HTMLDialogElement.prototype)) {
    let pressedOut = false;
    const isOut = (e) => isPointerOutsideRect(shutdownDialog.getBoundingClientRect(), e.clientX, e.clientY);
    shutdownDialog.addEventListener('pointerdown', (e) => { pressedOut = isOut(e); });
    shutdownDialog.addEventListener('pointerup', (e) => { if (pressedOut && isOut(e)) shutdownDialog.close(); pressedOut = false; });
  }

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

  upstreamCard?.addEventListener('click', async (e) => {
    const up = status.upstream || {};
    if (!companionClient || !isLive || up.checking || up.applying) return;
    const isCheck = Boolean(e.target.closest('[data-upstream-check]'));
    const isApply = Boolean(e.target.closest('[data-upstream-apply]'));
    if (!isCheck && !isApply) return;
    try {
      const snap = isCheck ? await companionClient.checkUpstream() : await companionClient.applyUpstream();
      status = applyCompanionSseEvent(status, 'upstream_status', snap);
      render();
      onToast?.(isCheck ? 'Started upstream PoB2 impact qualification...' : 'Applying upstream PoB2 update & rebuilding index...', 'info');
    } catch (err) {
      onToast?.(err.message || (isCheck ? 'Upstream check failed' : 'Upstream apply failed'), 'bad');
    }
  });

  function renderShareBanner() {
    if (!shareBanner) return;
    const pending = status.pending_share_code;
    if (!isLive || !pending) {
      shareBanner.classList.add('hidden');
      if (lastBannerHtml) { shareBanner.innerHTML = ''; lastBannerHtml = ''; }
      return;
    }
    const sourceBadge = pending.source_app ? `<span class="badge badge-neutral">${escapeHtml(pending.source_app)}</span>` : '';
    const html = `<div class="companion-banner-copy"><span class="badge badge-gold">PoB2 Share Code</span><strong>${escapeHtml(formatShareCodeBanner(pending))}</strong>${sourceBadge}</div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-gold" data-banner-save ${savingSnapshot ? 'disabled' : ''}>${savingSnapshot ? 'Saving...' : 'Save Live Snapshot'}</button><button type="button" class="btn btn-sm" data-banner-dismiss ${savingSnapshot ? 'disabled' : ''}>Dismiss</button></div>`;
    shareBanner.classList.remove('hidden');
    if (html !== lastBannerHtml) { shareBanner.innerHTML = html; lastBannerHtml = html; }
  }

  function renderUpstreamCard() {
    if (!upstreamCard) return;
    const up = status.upstream || {};
    const busy = Boolean(up.checking || up.applying);
    const badgeHtml = up.applying ? `<span class="badge badge-warn">Applying...</span>`
      : up.checking ? `<span class="badge badge-accent">Checking...</span>`
        : up.update_available ? `<span class="badge badge-gold">Update Available</span>`
          : `<span class="badge badge-good">Up to Date</span>`;
    const pobLine = `PoB2 ${formatShortSha(up.current_pob2_rev)}${up.remote_pob2_rev ? ` → ${formatShortSha(up.remote_pob2_rev)}` : ''}`;
    const treeLine = `Tree ${formatShortSha(up.current_skilltree_rev)}${up.remote_skilltree_rev ? ` → ${formatShortSha(up.remote_skilltree_rev)}` : ''}`;
    const html = `<div class="card-header-row"><span class="companion-row-title">PoB2 Upstream Updates</span>${badgeHtml}</div><div class="companion-upstream-revs mono small-code"><span>${escapeHtml(pobLine)}</span><span>${escapeHtml(treeLine)}</span></div>${up.last_error ? `<div class="alert alert-bad">${escapeHtml(up.last_error)}</div>` : ''}${renderUpstreamQualificationHtml(up.qualification_report, getActiveSlug?.() || '')}<div class="companion-upstream-actions"><button type="button" class="btn btn-sm" data-upstream-check ${busy || !isLive ? 'disabled' : ''}>${up.checking ? 'Checking...' : 'Check Impact'}</button><button type="button" class="btn btn-sm ${up.update_available ? 'btn-gold' : 'btn-primary'}" data-upstream-apply ${busy || !isLive ? 'disabled' : ''}>${up.applying ? 'Applying...' : 'Apply & Reload'}</button></div>`;
    if (html !== lastUpstreamHtml) { upstreamCard.innerHTML = html; lastUpstreamHtml = html; }
  }

  function render() {
    const ind = getCompanionIndicator(status, connectionState, mode);
    if (triggerDot) triggerDot.className = `status-dot ${ind.dotClass}`;
    if (alertDot) alertDot.classList.toggle('hidden', !isLive || !hasCompanionAlert(status));
    if (statePill) { statePill.className = `badge badge-${ind.tone}`; statePill.textContent = ind.label; }
    if (watchBadge) {
      watchBadge.className = `badge badge-${status.watch_enabled ? 'good' : 'neutral'}`;
      watchBadge.textContent = status.watch_enabled ? 'Watch: ON' : 'Watch: PAUSED';
    }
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
    renderUpstreamCard();
    renderShareBanner();
  }

  function setState(nextState) {
    status = applyCompanionSseEvent(status, 'companion_state', nextState);
    hasHydrated = true;
    render();
  }

  render();
  return {
    setState,
    applyEvent(eventName, payload) {
      status = applyCompanionSseEvent(status, eventName, payload);
      if (eventName === 'companion_state') hasHydrated = true;
      render();
      return status;
    },
    setConnectionState(next) { connectionState = next; render(); },
    render,
  };
}

export function wireCompanionWorkbench({
  mode, headerPanel, copilotPanel, appState, api,
  invalidateOverviewCache, invalidateAllCaches, loadOverviewOnly, loadActiveCharacter, syncAllPanels, setWorkbenchTab, showToast,
}) {
  const client = createCompanionClient({ mode });
  let subscription = null;
  let wasCheckingUpstream = false;
  let wasApplyingUpstream = false;

  const controls = mountCompanionControls({
    triggerHost: headerPanel.getCompanionTriggerMount?.(),
    bannerHost: document.getElementById('companion-banner-mount'),
    overlayHost: document.getElementById('companion-overlay-mount'),
    mode,
    companionClient: client,
    getActiveSlug: () => appState.activeSlug,
    onToast: showToast,
    onStopRequested: () => subscription?.close(),
    onSnapshotSaved: async (slug) => {
      invalidateOverviewCache(slug);
      appState.charactersResp = await api.listCharacters();
      await loadOverviewOnly({ preserveCamera: true, force: true });
    },
  });

  const upsertDeathFromSse = (slug, entry, deathId) => {
    if (entry && deathId && slug === appState.activeSlug && appState.overview) {
      const list = Array.isArray(appState.overview.deaths) ? appState.overview.deaths : [];
      const exists = list.some((d) => (d.id || d.timestamp_utc) === deathId);
      appState.overview.deaths = exists ? list.map((d) => ((d.id || d.timestamp_utc) === deathId ? entry : d)) : [entry, ...list];
      copilotPanel.update(appState.overview);
    } else if (slug) invalidateOverviewCache(slug);
  };

  if (mode === 'live') {
    subscription = client.subscribe({
      onConnectionChange: (state) => controls.setConnectionState(state),
      onEvent: async (eventName, payload) => {
        controls.applyEvent(eventName, payload);
        if (eventName === 'companion_state') {
          copilotPanel.setPendingDeath?.(payload?.pending_death || null);
          wasCheckingUpstream = Boolean(payload?.upstream?.checking);
          wasApplyingUpstream = Boolean(payload?.upstream?.applying);
        } else if (eventName === 'share_code_detected') {
          if (typeof document !== 'undefined' && typeof document.ariaNotify === 'function') document.ariaNotify(formatShareCodeBanner(payload));
        } else if (eventName === 'loot_eval') {
          const toast = formatLootEvalNotification(payload);
          showToast(toast.message, toast.tone);
          if (payload?.slug === appState.activeSlug) {
            if (payload?.record && appState.overview) {
              const prev = Array.isArray(appState.overview.loot_evals) ? appState.overview.loot_evals : [];
              appState.overview.loot_evals = [payload.record, ...prev.filter((r) => r.id !== payload.record.id)];
              copilotPanel.update(appState.overview);
            } else {
              invalidateOverviewCache(appState.activeSlug);
              await loadOverviewOnly({ preserveCamera: true, updateSkillsPanel: false, force: true });
            }
          }
        } else if (eventName === 'level_up') {
          if (payload?.slug) invalidateOverviewCache(payload.slug);
          const msNote = payload?.milestone_updated && payload?.current_milestone ? ` · ${payload.current_milestone}` : '';
          showToast(`Level Up: ${payload?.character_name || payload?.slug} Lv ${payload?.level}${msNote}`, 'good');
          try {
            appState.charactersResp = await api.listCharacters();
            if (payload?.slug && payload.slug === appState.activeSlug) {
              if (payload.current_milestone) appState.milestone = payload.current_milestone;
              await loadOverviewOnly({ preserveCamera: true, force: true });
            } else syncAllPanels({ preserveCamera: true, updateSkillsPanel: false });
          } catch {}
        } else if (eventName === 'player_slain') {
          copilotPanel.setPendingDeath?.(payload);
          const entry = payload?.entry || null;
          const deathId = payload?.death_id || entry?.id || entry?.timestamp_utc || null;
          upsertDeathFromSse(payload?.slug, entry, deathId);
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
          upsertDeathFromSse(payload?.slug, entry, entry?.id || entry?.timestamp_utc || null);
        } else if (eventName === 'build_auto_installed') {
          const n = (payload?.installed_paths || []).length;
          showToast(
            payload?.ok ? `Auto-installed .build (${n} ${n === 1 ? 'file' : 'files'})` : `Auto-install .build warning: ${payload?.error || 'failed'}`,
            payload?.ok ? 'good' : 'warn'
          );
        } else if (eventName === 'upstream_status') {
          const checkingNow = Boolean(payload?.checking);
          const applyingNow = Boolean(payload?.applying);
          if (wasApplyingUpstream && !applyingNow) {
            if (payload?.last_error) showToast(`Upstream apply failed: ${payload.last_error}`, 'bad');
            else {
              invalidateAllCaches?.();
              try {
                appState.health = await api.getHealth();
                await loadActiveCharacter({ preserveCamera: true });
                showToast('PoB2 upstream applied & workbench reloaded', 'good');
              } catch (err) {
                showToast(err.message || 'Reload after upstream apply failed', 'warn');
              }
            }
          } else if (wasCheckingUpstream && !checkingNow && payload?.qualification_report) {
            showToast(payload?.last_error ? `Upstream check error: ${payload.last_error}` : 'Upstream impact qualification ready', payload?.last_error ? 'bad' : 'info');
          }
          wasCheckingUpstream = checkingNow;
          wasApplyingUpstream = applyingNow;
        }
      },
    });
  }

  return {
    controls,
    async clearPendingDeath() {
      if (mode !== 'live') return;
      try { const snap = await client.updateCompanion({ clear_pending_death: true }); if (snap) controls.setState(snap); copilotPanel.setPendingDeath?.(null); }
      catch (err) { showToast(err.message || 'Failed to clear pending death', 'bad'); }
    },
    close: () => subscription?.close(),
  };
}
