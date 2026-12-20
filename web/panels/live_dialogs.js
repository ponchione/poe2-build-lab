import { CLASSES_1_0, GUARDRAIL_PROFILES, escapeHtml, isPointerOutsideRect, parseRawItemHeader } from '../core.js';
import { MILESTONES_ORDER, MILESTONE_LABELS } from '../milestones.js';
import { mountLiveUptimeForm, renderLiveUptimeFormHtml } from './live_uptime.js';

export function buildWorkbenchHeaderShellHtml() {
  return `
    <header class="workbench-header">
      <div class="brand-cluster">
        <div class="brand-mark" aria-hidden="true">⚔</div>
        <h1 class="brand-title">poe2lab</h1>
        <span class="mode-badge hidden" data-mode-badge></span>
      </div>
      <div class="header-controls">
        <div class="char-picker-cluster">
          <span class="header-char-portrait hidden" data-char-portrait aria-hidden="true"></span>
          <select class="select select-sm char-select" data-char-select aria-label="Active character profile" title="Active character profile"></select>
        </div>
        <div class="act-split-slot" data-act-split-slot></div>
        <div class="segmented layout-segmented" role="group" aria-label="Workbench layout view">
          <button type="button" class="seg-btn" data-layout-btn="tree" aria-pressed="false" title="Tree focus — hide inspector (])">Tree</button>
          <button type="button" class="seg-btn active" data-layout-btn="split" aria-pressed="true" title="Split view — show tree and inspector">Split</button>
          <button type="button" class="seg-btn" data-layout-btn="play" aria-pressed="false" title="Play focus — hide tree for full-height Co-Pilot & Stats ([)">Play</button>
        </div>
        <div class="header-actions">
          <span class="header-zone-pill hidden" data-live-zone-pill></span>
          <button type="button" id="build-menu-trigger-btn" class="btn btn-sm build-menu-trigger" popovertarget="build-menu-popover" data-action="build-menu-toggle" title="Build settings, export, and character actions">Build ▾</button>
          <span class="companion-trigger-slot" data-companion-trigger-slot></span>
        </div>
      </div>
    </header>
    <div id="build-menu-popover" popover="auto" class="build-menu-popover" aria-label="Build Settings and Actions">
      <div class="build-menu-head">
        <span class="build-menu-title">Build &amp; Profile</span>
        <button type="button" class="btn-icon" data-build-menu-close aria-label="Close Build menu">✕</button>
      </div>
      <label class="field">
        <span>Guardrail Profile</span>
        <select class="select select-sm" data-guardrail-select aria-label="Guardrail profile">
          ${GUARDRAIL_PROFILES.map((p) => `<option value="${p}">${escapeHtml(p[0].toUpperCase() + p.slice(1))}</option>`).join('')}
        </select>
      </label>
      <form class="build-profile-form" data-profile-meta-form>
        <div class="build-meta-grid">
          <label class="field"><span>Level</span><input type="number" class="input input-sm" data-level-input min="1" max="100" value="1" aria-label="Character Level" /></label>
          <label class="field"><span>Ascendancy</span><select class="select select-sm" data-asc-input aria-label="Character Ascendancy"></select></label>
        </div>
        <div class="inline-join">
          <input type="text" class="input input-sm" data-ign-input placeholder="In-Game Name (Client.txt)" aria-label="In-Game Character Name" />
          <button type="submit" class="btn btn-sm btn-primary" data-meta-save>Save</button>
        </div>
      </form>
      <div class="build-menu-actions">
        <button type="button" class="btn btn-sm" data-action="copy-pob2" title="Generate and copy PoB2 Share Code">Copy PoB2 Code</button>
        <button type="button" class="btn btn-sm btn-gold" data-action="install-build" title="Export & install .build files into Windows BuildPlanner">Install .build</button>
        <button type="button" class="btn btn-sm" data-action="export-filter" title="Generate a build-tailored PoE 2 .filter loot filter">Export .filter</button>
        <button type="button" class="btn btn-sm" data-action="reset-live" title="Replace the live character sheet (live.toml): scan gear, start fresh, or seed from the plan">Reset Live Sheet…</button>
        <button type="button" class="btn btn-sm" data-action="open-new-char" title="Create new character profile">+ New Character</button>
      </div>
      <div class="build-menu-foot">
        <div class="header-status" data-header-status title="Connecting to poe2lab workbench...">
          <span class="status-dot" aria-hidden="true"></span>
          <span class="brand-rev mono" data-health-rev>Connecting...</span>
        </div>
      </div>
    </div>
    <dialog class="modal-dialog" closedby="any" data-new-char-modal aria-labelledby="new-char-title">
      <div class="modal-header">
        <h2 id="new-char-title">Create Character Profile</h2>
        <button type="button" class="btn-icon" data-action="close-new-char" aria-label="Close">✕</button>
      </div>
      <form data-new-char-form class="modal-form">
        <div class="form-grid">
          <label class="field"><span>Slug (folder id)</span><input type="text" name="slug" class="input" required autofocus pattern="[a-z0-9_-]+" placeholder="e.g. blood-mage-alt" /></label>
          <label class="field"><span>Display Name</span><input type="text" name="display_name" class="input" placeholder="e.g. Sanguine Weaver" /></label>
          <label class="field"><span>Class</span><select name="class" class="select" data-new-class>${CLASSES_1_0.map((c) => `<option value="${escapeHtml(c.name)}">${escapeHtml(c.name)}</option>`).join('')}</select></label>
          <label class="field"><span>Ascendancy</span><select name="ascendancy" class="select" data-new-asc></select></label>
          <label class="field"><span>Level</span><input type="number" name="current_level" class="input" min="1" max="100" value="1" /></label>
          <label class="field"><span>Milestone</span><select name="current_milestone" class="select">${MILESTONES_ORDER.map((m) => `<option value="${m}">${escapeHtml(MILESTONE_LABELS[m])}</option>`).join('')}</select></label>
          <label class="field"><span>Guardrail Profile</span><select name="guardrail_profile" class="select">${GUARDRAIL_PROFILES.map((p) => `<option value="${p}">${escapeHtml(p)}</option>`).join('')}</select></label>
        </div>
        <div class="form-error hidden" data-new-char-err role="alert"></div>
        <div class="modal-footer">
          <button type="button" class="btn" data-action="close-new-char">Cancel</button>
          <button type="submit" class="btn btn-primary">Create Profile</button>
        </div>
      </form>
    </dialog>
    <dialog class="modal-dialog" closedby="any" data-export-modal aria-labelledby="export-modal-title">
      <div class="modal-header">
        <h2 id="export-modal-title">Export Report</h2>
        <button type="button" class="btn-icon" data-action="close-export-modal" aria-label="Close" autofocus>✕</button>
      </div>
      <div class="export-modal-body" data-export-body></div>
    </dialog>
  `;
}

let cachedNativeDisplayTransition;

function canTransitionNativeDisplay() {
  if (cachedNativeDisplayTransition !== undefined) return cachedNativeDisplayTransition;
  if (
    typeof document === 'undefined' ||
    !window.CSS?.supports?.('transition-behavior', 'allow-discrete') ||
    !document.body
  ) {
    return false;
  }
  const probe = document.createElement('div');
  probe.style.cssText = 'transition: display 1s allow-discrete !important; display: block;';
  document.body.appendChild(probe);
  getComputedStyle(probe).display;
  probe.style.display = 'none';
  cachedNativeDisplayTransition = getComputedStyle(probe).display === 'block';
  probe.remove();
  return cachedNativeDisplayTransition;
}

function supportsNativeTopLayerExit() {
  return Boolean(
    typeof window !== 'undefined' &&
      window.CSS?.supports?.('overlay', 'auto') &&
      canTransitionNativeDisplay()
  );
}

export function openNativeModalDialog(dialog) {
  if (!dialog || dialog.open) return;
  dialog.removeAttribute('data-closing');
  if (typeof dialog.showModal === 'function') dialog.showModal();
  else dialog.setAttribute('open', '');
}

export async function closeNativeModalDialog(dialog) {
  if (!dialog || !dialog.open) return;
  if (!supportsNativeTopLayerExit()) {
    dialog.setAttribute('data-closing', '');
    const anims = typeof dialog.getAnimations === 'function' ? dialog.getAnimations({ subtree: true }) : [];
    if (anims.length > 0) {
      await Promise.race([
        Promise.allSettled(anims.map((a) => a.finished)),
        new Promise((r) => setTimeout(r, 400)),
      ]);
    }
    if (!dialog.hasAttribute('data-closing')) return;
    dialog.removeAttribute('data-closing');
  }
  if (typeof dialog.close === 'function') dialog.close();
  else dialog.removeAttribute('open');
}

export function attachNativeModalBehavior(dialog, { resetReturnValue = true } = {}) {
  if (!dialog) return;
  dialog.addEventListener('close', () => {
    dialog.removeAttribute('data-closing');
    if (resetReturnValue) dialog.returnValue = '';
  });
  dialog.addEventListener('cancel', (e) => {
    if (!supportsNativeTopLayerExit()) {
      e.preventDefault();
      closeNativeModalDialog(dialog);
    }
  });
  if (typeof HTMLDialogElement !== 'undefined' && !('closedBy' in HTMLDialogElement.prototype)) {
    let pressedOutside = false;
    dialog.addEventListener('pointerdown', (e) => {
      pressedOutside = isPointerOutsideRect(dialog.getBoundingClientRect(), e.clientX, e.clientY);
    });
    dialog.addEventListener('pointerup', (e) => {
      if (pressedOutside && isPointerOutsideRect(dialog.getBoundingClientRect(), e.clientX, e.clientY)) {
        closeNativeModalDialog(dialog);
      }
      pressedOutside = false;
    });
  }
}

export function mountLiveDialogs(host, { onInitLive, onEquipLive, onTestSlot, onSetUptime } = {}) {
  if (!host) {
    return {
      openLiveInitDialog() {},
      openSlotActionDialog() {},
    };
  }

  host.innerHTML = `
    <dialog id="live-init-dialog" class="modal-dialog" closedby="any" aria-labelledby="live-init-title">
      <div class="modal-header">
        <h2 id="live-init-title">Reset Live Character Sheet</h2>
        <button type="button" class="btn-icon" data-close-live-init aria-label="Close">✕</button>
      </div>
      <div class="modal-form">
        <p class="companion-dialog-copy" data-live-init-summary></p>
        <div class="live-init-options">
          <button type="button" class="live-init-option is-primary" data-live-init-mode="scan" autofocus>
            <strong>Scan Equipped Gear (Recommended)</strong>
            <span class="companion-sub">Creates a fresh Live sheet at your current level and arms Clipboard Scan Gear mode — hover equipped items in PoE 2 and press Ctrl+C.</span>
          </button>
          <button type="button" class="live-init-option" data-live-init-mode="fresh">
            <strong>Start Fresh (Empty Sheet)</strong>
            <span class="companion-sub">Creates an empty live.toml at your current level so you can equip items and check off passives/gems as you go.</span>
          </button>
          <button type="button" class="live-init-option" data-live-init-mode="from_planned">
            <strong data-live-init-planned-title>Seed from Planned Split</strong>
            <span class="companion-sub">Copies planned gear, skills, and a level-legal tree prefix into live.toml, then edit as your gear diverges.</span>
          </button>
        </div>
        <div class="form-error hidden" data-live-init-err role="alert"></div>
        <div class="modal-footer">
          <button type="button" class="btn" data-close-live-init>Cancel</button>
        </div>
      </div>
    </dialog>

    <dialog id="live-slot-dialog" class="modal-dialog" closedby="any" aria-labelledby="live-slot-title">
      <div class="modal-header">
        <h2 id="live-slot-title" data-live-slot-heading>Live Gear Slot</h2>
        <button type="button" class="btn-icon" data-close-live-slot aria-label="Close">✕</button>
      </div>
      ${renderLiveUptimeFormHtml()}
      <form class="modal-form" data-live-slot-form>
        <div class="live-slot-current" data-live-slot-current></div>
        <label class="field">
          <span>Paste PoE 2 Ctrl+C item text to equip into this slot</span>
          <textarea class="textarea mono" rows="6" name="raw_text" data-live-slot-textarea placeholder="Item Class: ...&#10;Rarity: Rare&#10;..."></textarea>
        </label>
        <div class="form-error hidden" data-live-slot-err role="alert"></div>
        <div class="modal-footer live-slot-footer">
          <div class="inline-join">
            <button type="button" class="btn btn-sm" data-live-slot-test>Test in Item Tester</button>
            <button type="button" class="btn btn-sm btn-danger hidden" data-live-slot-unequip>Unequip</button>
          </div>
          <div class="inline-join">
            <button type="button" class="btn btn-sm" data-close-live-slot>Cancel</button>
            <button type="submit" class="btn btn-sm btn-gold" data-live-slot-submit>Equip to Live</button>
          </div>
        </div>
      </form>
    </dialog>
  `;

  const initDialog = host.querySelector('#live-init-dialog');
  const initSummary = host.querySelector('[data-live-init-summary]');
  const initPlannedTitle = host.querySelector('[data-live-init-planned-title]');
  const initErr = host.querySelector('[data-live-init-err]');
  const initBtns = Array.from(host.querySelectorAll('[data-live-init-mode]'));

  const slotDialog = host.querySelector('#live-slot-dialog');
  const slotHeading = host.querySelector('[data-live-slot-heading]');
  const slotCurrent = host.querySelector('[data-live-slot-current]');
  const slotForm = host.querySelector('[data-live-slot-form]');
  const slotTextarea = host.querySelector('[data-live-slot-textarea]');
  const slotErr = host.querySelector('[data-live-slot-err]');
  const slotTestBtn = host.querySelector('[data-live-slot-test]');
  const slotUnequipBtn = host.querySelector('[data-live-slot-unequip]');
  const slotSubmitBtn = host.querySelector('[data-live-slot-submit]');

  attachNativeModalBehavior(initDialog);
  attachNativeModalBehavior(slotDialog);

  let activeSlotCtx = null;
  let busy = false;

  host.querySelectorAll('[data-close-live-init]').forEach((b) => {
    b.addEventListener('click', () => closeNativeModalDialog(initDialog));
  });
  host.querySelectorAll('[data-close-live-slot]').forEach((b) => {
    b.addEventListener('click', () => closeNativeModalDialog(slotDialog));
  });

  initBtns.forEach((btn) => {
    btn.addEventListener('click', async () => {
      if (busy || !onInitLive) return;
      const choice = btn.dataset.liveInitMode;
      const mode = choice === 'from_planned' ? 'from_planned' : 'fresh';
      const scanGear = choice === 'scan';
      busy = true;
      initErr.classList.add('hidden');
      initBtns.forEach((b) => { b.disabled = true; });
      try {
        await onInitLive({ mode, scanGear });
        await closeNativeModalDialog(initDialog);
      } catch (err) {
        initErr.textContent = err?.message || 'Failed to initialize live character';
        initErr.classList.remove('hidden');
      } finally {
        busy = false;
        initBtns.forEach((b) => { b.disabled = false; });
      }
    });
  });

  slotTestBtn?.addEventListener('click', async () => {
    if (!activeSlotCtx) return;
    const slot = activeSlotCtx.slot;
    const rawText = String(slotTextarea?.value || '').trim();
    await closeNativeModalDialog(slotDialog);
    onTestSlot?.({ slot, rawText });
  });

  async function runSlotAction(payload, fallbackErr) {
    if (busy || !activeSlotCtx || !onEquipLive) return;
    busy = true;
    slotErr.classList.add('hidden');
    slotUnequipBtn.disabled = true;
    slotSubmitBtn.disabled = true;
    try {
      await onEquipLive(payload);
      await closeNativeModalDialog(slotDialog);
    } catch (err) {
      slotErr.textContent = err?.message || fallbackErr;
      slotErr.classList.remove('hidden');
    } finally {
      busy = false;
      slotUnequipBtn.disabled = false;
      slotSubmitBtn.disabled = false;
    }
  }

  const uptimeControl = mountLiveUptimeForm(host, {
    getSlotContext: () => activeSlotCtx,
    isBusy: () => busy,
    setBusy: (next) => { busy = next; },
    closeDialog: () => closeNativeModalDialog(slotDialog),
    onSetUptime,
  });

  slotUnequipBtn?.addEventListener('click', () =>
    runSlotAction({ slot: activeSlotCtx?.slot, unequip: true }, 'Failed to unequip slot')
  );

  slotForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (busy || !activeSlotCtx || !onEquipLive) return;
    const rawText = String(slotTextarea?.value || '').trim();
    if (!rawText) {
      slotErr.textContent = 'Paste PoE 2 Ctrl+C item text before equipping.';
      slotErr.classList.remove('hidden');
      return;
    }
    await runSlotAction({ raw_text: rawText, slot: activeSlotCtx.slot, unequip: false }, 'Failed to equip item to live character');
  });

  return {
    openLiveInitDialog({ charName = 'Character', level = 1, milestone = 'act1' } = {}) {
      const msLabel = MILESTONE_LABELS[milestone] || milestone;
      initSummary.textContent = `Replace the live sheet (live.toml) of ${charName} (Lv ${level}, ${msLabel}). Level, act, and passives allocated in game keep updating from Client.txt afterwards.`;
      initPlannedTitle.textContent = `Seed from Planned ${msLabel}`;
      initErr.classList.add('hidden');
      openNativeModalDialog(initDialog);
    },
    openSlotActionDialog({ slot, item = null, overview = null } = {}) {
      if (!slot) return;
      activeSlotCtx = { slot, item };
      slotHeading.textContent = `Live Slot · ${slot}`;
      if (item?.raw) {
        const parsed = parseRawItemHeader(item.raw);
        const title = parsed.title || parsed.baseName || item.key || slot;
        const sub = parsed.title && parsed.baseName ? ` (${parsed.baseName})` : '';
        slotCurrent.innerHTML = `<span class="badge badge-good">Equipped</span> <strong>${escapeHtml(title)}</strong><span class="muted">${escapeHtml(sub)}</span>`;
        slotUnequipBtn.classList.remove('hidden');
      } else {
        slotCurrent.innerHTML = `<span class="badge badge-neutral">Empty Slot</span> <span class="muted">No item equipped in live.toml</span>`;
        slotUnequipBtn.classList.add('hidden');
      }
      const hasUptime = uptimeControl.update({ slot, item, overview });
      slotTextarea.value = '';
      slotErr.classList.add('hidden');
      openNativeModalDialog(slotDialog);
      if (hasUptime) uptimeControl.focus();
      else slotTextarea.focus?.();
    },
  };
}
