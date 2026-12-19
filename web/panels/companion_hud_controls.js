import { escapeHtml } from '../core.js';

export const COMPANION_HUD_CORNER_OPTIONS = Object.freeze([
  { value: 'top_right', label: 'Top Right' },
  { value: 'top_left', label: 'Top Left' },
  { value: 'bottom_right', label: 'Bottom Right' },
  { value: 'bottom_left', label: 'Bottom Left' },
]);

const COMPANION_HUD_CHIME_NOTES = Object.freeze({
  upgrade: [
    [523.25, 0.07],
    [659.25, 0.07],
    [783.99, 0.12],
  ],
  downgrade: [
    [311.13, 0.085],
    [233.08, 0.13],
  ],
  warning: [
    [440.0, 0.09],
    [349.23, 0.13],
  ],
  level_up: [
    [587.33, 0.07],
    [739.99, 0.07],
    [880.0, 0.075],
    [1174.66, 0.15],
  ],
  quest: [
    [523.25, 0.1],
    [783.99, 0.14],
  ],
});

let companionHudAudioCtx = null;

export function normalizeCompanionHudCorner(raw) {
  const val = String(raw || '').trim().toLowerCase().replaceAll('-', '_');
  return COMPANION_HUD_CORNER_OPTIONS.some((opt) => opt.value === val) ? val : 'top_right';
}

export function formatPoe2DisplayModeLabel(mode) {
  switch (String(mode || '').trim().toLowerCase()) {
    case 'borderless_windowed':
      return 'Windowed Fullscreen';
    case 'windowed':
      return 'Windowed';
    case 'fullscreen':
      return 'Exclusive Fullscreen';
    default:
      return 'Display mode not detected';
  }
}

export function resolveCompanionHudChime(eventName, payload, prevZone = null) {
  if (eventName === 'loot_eval') {
    const verdict = String(payload?.verdict || payload?.record?.verdict || '').toLowerCase();
    if (verdict === 'upgrade') return 'upgrade';
    if (verdict === 'downgrade') return 'downgrade';
    if (verdict === 'warning') return 'warning';
    return null;
  }
  if (eventName === 'level_up') return 'level_up';
  if (eventName === 'player_slain') return 'warning';
  if (eventName === 'zone_entered') {
    const nextMs = payload?.inferred_milestone || null;
    const prevMs = prevZone?.inferred_milestone || null;
    return nextMs && nextMs !== prevMs ? 'quest' : null;
  }
  return null;
}

export function playBrowserHudChime(chimeName, audioCtxCtor = null) {
  const notes = COMPANION_HUD_CHIME_NOTES[String(chimeName || '').trim().toLowerCase()];
  if (!notes) return false;
  const Ctor =
    audioCtxCtor ||
    (typeof globalThis !== 'undefined' ? globalThis.AudioContext || globalThis.webkitAudioContext : null);
  if (typeof Ctor !== 'function') return false;
  try {
    if (!audioCtxCtor) {
      if (!companionHudAudioCtx || companionHudAudioCtx.state === 'closed') {
        companionHudAudioCtx = new Ctor();
      }
    }
    const ctx = audioCtxCtor ? new Ctor() : companionHudAudioCtx;
    if (ctx.state === 'suspended' && typeof ctx.resume === 'function') {
      ctx.resume().catch(() => {});
    }
    let startAt = Number(ctx.currentTime || 0) + 0.01;
    for (const [freq, dur] of notes) {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = 'sine';
      osc.frequency.setValueAtTime(freq, startAt);
      gain.gain.setValueAtTime(0.0001, startAt);
      gain.gain.exponentialRampToValueAtTime(0.08, startAt + 0.012);
      gain.gain.exponentialRampToValueAtTime(0.0001, startAt + dur);
      osc.connect(gain);
      gain.connect(ctx.destination);
      osc.start(startAt);
      osc.stop(startAt + dur + 0.01);
      startAt += dur;
    }
    return true;
  } catch {
    return false;
  }
}

export function renderCompanionHudDisplayNotice(poe2Display) {
  if (!poe2Display || typeof poe2Display !== 'object') return '';
  if (poe2Display.display_mode === 'fullscreen' || poe2Display.overlay_compatible === false) {
    const msg =
      poe2Display.warning ||
      'Path of Exile 2 is set to Exclusive Fullscreen — Windows HUD overlay cannot draw on top (switch to Windowed Fullscreen; audio cues still work).';
    return `<div class="alert alert-warn companion-hud-display-warn" role="status">${escapeHtml(msg)}</div>`;
  }
  return '';
}

export function mountCompanionHudControls({
  host,
  isLive = true,
  companionClient,
  onStateChange,
  onToast,
} = {}) {
  if (!host) return { update() {} };

  let currentStatus = null;
  let busy = false;
  let testing = false;
  let lastWarnHtml = '';

  const cornerOptionsHtml = COMPANION_HUD_CORNER_OPTIONS.map(
    (opt) => `<option value="${escapeHtml(opt.value)}">${escapeHtml(opt.label)}</option>`
  ).join('');

  host.innerHTML = `
    <label class="companion-toggle-row">
      <div class="companion-toggle-copy">
        <div class="inline-join"><span class="companion-row-title">In-Game HUD Overlay</span><span class="badge badge-neutral" data-hud-overlay-badge>Off</span></div>
        <span class="companion-sub" data-hud-overlay-meta>Click-through card over Borderless Windowed PoE 2</span>
      </div>
      <input type="checkbox" switch data-hud-toggle="hud_overlay_enabled" />
    </label>
    <label class="companion-toggle-row">
      <div class="companion-toggle-copy">
        <div class="inline-join"><span class="companion-row-title">Audio Cues</span><span class="badge badge-neutral" data-hud-audio-badge>Off</span></div>
        <span class="companion-sub" data-hud-audio-meta>Subtle chimes for upgrades, warnings &amp; level-ups</span>
      </div>
      <input type="checkbox" switch data-hud-toggle="audio_cues_enabled" />
    </label>
    <div class="companion-hud-bar">
      <label class="companion-hud-corner-field" for="comp-hud-corner-select">
        <span class="companion-sub">HUD Corner</span>
        <select id="comp-hud-corner-select" name="hud_corner" class="select select-sm companion-hud-select" data-hud-corner>${cornerOptionsHtml}</select>
      </label>
      <button type="button" class="btn btn-sm" data-hud-test>Test HUD</button>
    </div>
    <div data-hud-display-warn></div>
  `;

  const hudInputs = Array.from(host.querySelectorAll('[data-hud-toggle]'));
  const overlayBadge = host.querySelector('[data-hud-overlay-badge]');
  const overlayMeta = host.querySelector('[data-hud-overlay-meta]');
  const audioBadge = host.querySelector('[data-hud-audio-badge]');
  const audioMeta = host.querySelector('[data-hud-audio-meta]');
  const cornerSelect = host.querySelector('[data-hud-corner]');
  const testBtn = host.querySelector('[data-hud-test]');
  const warnMount = host.querySelector('[data-hud-display-warn]');

  if (typeof HTMLInputElement !== 'undefined' && !('switch' in HTMLInputElement.prototype)) {
    hudInputs.forEach((input) => input.setAttribute('role', 'switch'));
  }

  const syncDom = (status, connectionState = 'open') => {
    currentStatus = status;
    const disabled = !isLive || busy || connectionState === 'stopped';
    const overlayOn = Boolean(status?.hud_overlay_enabled);
    const audioOn = Boolean(status?.audio_cues_enabled);
    const backendOk = Boolean(status?.hud_backend_available);
    const display = status?.poe2_display || null;

    if (overlayBadge) {
      overlayBadge.className = `badge badge-${!overlayOn ? 'neutral' : display?.overlay_compatible === false ? 'warn' : backendOk ? 'good' : 'neutral'}`;
      overlayBadge.textContent = !overlayOn ? 'Off' : display?.overlay_compatible === false ? 'Fullscreen' : backendOk ? 'Ready' : 'No WSL';
    }
    if (overlayMeta) {
      const modeText = display?.found ? `PoE 2: ${formatPoe2DisplayModeLabel(display.display_mode)}` : 'Click-through card over Borderless Windowed PoE 2';
      overlayMeta.textContent = backendOk ? modeText : `${modeText} (Windows host not detected)`;
    }
    if (audioBadge) {
      audioBadge.className = `badge badge-${audioOn ? 'good' : 'neutral'}`;
      audioBadge.textContent = audioOn ? (backendOk ? 'Windows' : 'Browser') : 'Off';
    }
    if (audioMeta) {
      audioMeta.textContent = backendOk
        ? 'Windows PCM chimes (works in Exclusive Fullscreen)'
        : 'Browser Web Audio fallback chimes';
    }
    for (const input of hudInputs) {
      input.checked = Boolean(status?.[input.dataset.hudToggle]);
      input.disabled = disabled;
    }
    if (cornerSelect) {
      cornerSelect.value = normalizeCompanionHudCorner(status?.hud_corner);
      cornerSelect.disabled = disabled;
    }
    if (testBtn) {
      testBtn.disabled = disabled || testing;
      testBtn.textContent = testing ? 'Testing...' : 'Test HUD';
    }
    if (warnMount) {
      const warnHtml = renderCompanionHudDisplayNotice(display);
      if (warnHtml !== lastWarnHtml) {
        warnMount.innerHTML = warnHtml;
        lastWarnHtml = warnHtml;
      }
    }
  };

  hudInputs.forEach((input) => {
    input.addEventListener('change', async () => {
      if (!isLive || !companionClient || busy) return;
      const field = input.dataset.hudToggle;
      busy = true;
      syncDom(currentStatus);
      try {
        const next = await companionClient.updateCompanion({ [field]: Boolean(input.checked) });
        if (next) onStateChange?.(next);
      } catch (err) {
        input.checked = Boolean(currentStatus?.[field]);
        onToast?.(err.message || `Failed to update ${field}`, 'bad');
      } finally {
        busy = false;
        syncDom(currentStatus);
      }
    });
  });

  cornerSelect?.addEventListener('change', async () => {
    if (!isLive || !companionClient || busy) return;
    const corner = normalizeCompanionHudCorner(cornerSelect.value);
    busy = true;
    syncDom(currentStatus);
    try {
      const next = await companionClient.updateCompanion({ hud_corner: corner });
      if (next) onStateChange?.(next);
    } catch (err) {
      cornerSelect.value = normalizeCompanionHudCorner(currentStatus?.hud_corner);
      onToast?.(err.message || 'Failed to update HUD corner', 'bad');
    } finally {
      busy = false;
      syncDom(currentStatus);
    }
  });

  testBtn?.addEventListener('click', async () => {
    if (!isLive || !companionClient || testing) return;
    testing = true;
    syncDom(currentStatus);
    try {
      const res = await companionClient.testHud({
        corner: normalizeCompanionHudCorner(currentStatus?.hud_corner),
      });
      if (res?.play_browser_chime) {
        playBrowserHudChime(res?.toast?.chime || 'upgrade');
      }
      onToast?.(
        res?.dispatched
          ? `Sent HUD preview (${String(res.corner || 'top_right').replace('_', ' ')})`
          : 'HUD preview sent (browser fallback — Windows PowerShell unavailable)',
        res?.dispatched ? 'good' : 'info'
      );
    } catch (err) {
      onToast?.(err.message || 'Failed to trigger HUD preview', 'bad');
    } finally {
      testing = false;
      syncDom(currentStatus);
    }
  });

  return {
    update(status, { connectionState = 'open' } = {}) {
      syncDom(status, connectionState);
    },
  };
}
