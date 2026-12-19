import { escapeHtml } from '../core.js';

export function buildCompanionTriggerHtml(isLive) {
  return `<button type="button" id="companion-trigger-btn" class="btn btn-sm companion-trigger" popovertarget="companion-popover" data-action="companion-toggle" ${isLive ? '' : 'disabled'} title="${isLive ? 'Live Companion status, watcher & upstream updates' : 'Live Companion controls require poe2lab ui'}"><span class="status-dot" data-companion-dot aria-hidden="true"></span><span>Companion</span><span class="badge badge-gold hidden" data-companion-scan-pill>SCAN</span><span class="companion-alert-dot hidden" data-companion-alert-dot aria-hidden="true"></span></button>`;
}

export function buildCompanionBannersHtml() {
  return `<div class="companion-banner companion-scan-banner hidden" data-scan-gear-banner role="status" aria-live="polite"><div class="companion-banner-copy"><span class="badge badge-gold">SCAN GEAR MODE</span><strong>Hover equipped items in PoE 2 and press Ctrl+C to build your Live character sheet</strong></div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-primary" data-scan-gear-done>Done Scanning</button></div></div><div class="companion-banner hidden" data-share-banner role="status" aria-live="polite"></div>`;
}

export function buildCompanionOverlayHtml() {
  return `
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
      <div class="companion-mode-row">
        <div class="companion-toggle-copy">
          <span class="companion-row-title">Ctrl+C Action</span>
          <span class="companion-sub" data-comp-mode-meta>Evaluate copied drops against your build</span>
        </div>
        <div class="segmented" role="group" aria-label="Clipboard Ctrl+C mode">
          <button type="button" class="seg-btn active" data-comp-clip-mode="evaluate" aria-pressed="true">Evaluate</button>
          <button type="button" class="seg-btn" data-comp-clip-mode="equip" aria-pressed="false">Scan Gear</button>
        </div>
      </div>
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
      <div class="companion-hud-section" data-comp-hud-mount></div>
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

export function formatClipboardModeMeta(mode, watchEnabled) {
  if (mode === 'equip') {
    return watchEnabled
      ? 'Scan Equipped Gear active: Ctrl+C equips directly into live.toml'
      : 'Scan Equipped Gear selected (turn on Clipboard Watcher to scan)';
  }
  return 'Evaluate copied drops against your active build';
}

export function patchOverviewDeaths(ov, entry, deathId) {
  if (!ov || !entry || !deathId) return;
  const raw = ov.deaths;
  const list = Array.isArray(raw) ? raw : Array.isArray(raw?.entries) ? raw.entries : [];
  const exists = list.some((d) => (d.id || d.timestamp_utc) === deathId);
  const next = exists ? list.map((d) => ((d.id || d.timestamp_utc) === deathId ? entry : d)) : [entry, ...list];
  if (Array.isArray(raw?.entries)) ov.deaths.entries = next;
  else ov.deaths = next;
}

export function patchOverviewLootEvals(ov, record) {
  if (!ov || !record) return;
  const prev = Array.isArray(ov.loot_evals) ? ov.loot_evals : [];
  ov.loot_evals = [record, ...prev.filter((r) => r.id !== record.id)];
}

export function bindCompanionOverlayFallbacks({ popoverEl, triggerBtn, stopBtn, shutdownDialog, isLive, isPointerOutsideRectFn }) {
  const supportsNativePopover = typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');
  const hidePopoverPanel = ({ restoreFocus = false } = {}) => {
    if (!popoverEl) return;
    if (supportsNativePopover && typeof popoverEl.hidePopover === 'function') { try { popoverEl.hidePopover(); } catch {} }
    else popoverEl.classList.remove('is-open');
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
  const openDialog = (dialog) => {
    if (!dialog || dialog.open) return;
    if (typeof dialog.showModal === 'function') dialog.showModal();
    else dialog.setAttribute('open', '');
  };
  if (stopBtn && shutdownDialog && typeof HTMLButtonElement !== 'undefined' && !('commandForElement' in HTMLButtonElement.prototype)) {
    stopBtn.addEventListener('click', () => { hidePopoverPanel(); openDialog(shutdownDialog); });
  } else stopBtn?.addEventListener('click', () => hidePopoverPanel());
  if (shutdownDialog && typeof HTMLDialogElement !== 'undefined' && !('closedBy' in HTMLDialogElement.prototype)) {
    let pressedOut = false;
    const isOut = (e) => isPointerOutsideRectFn(shutdownDialog.getBoundingClientRect(), e.clientX, e.clientY);
    shutdownDialog.addEventListener('pointerdown', (e) => { pressedOut = isOut(e); });
    shutdownDialog.addEventListener('pointerup', (e) => { if (pressedOut && isOut(e)) shutdownDialog.close(); pressedOut = false; });
  }
  return { hidePopoverPanel, openDialog };
}
