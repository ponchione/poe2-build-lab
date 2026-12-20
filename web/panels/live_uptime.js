const FLASK_OR_CHARM_SLOT_RE = /^(Flask|Charm) \d$/;

export function describeLiveUptime({ slot, item, overview } = {}) {
  if (!item || !FLASK_OR_CHARM_SLOT_RE.test(String(slot || ''))) {
    return null;
  }
  const unclaimed = overview?.audit?.pass2_config?.unclaimed_flask_or_charm_slots;
  const itemDesc = `${item.key} (${item.slot})`;
  const state = !item.active
    ? 'off'
    : Array.isArray(unclaimed) && unclaimed.includes(itemDesc)
      ? 'unclaimed'
      : 'claimed';
  const claims = overview?.spec?.uptime_claims;
  const claim = Array.isArray(claims)
    ? claims.find((c) => c?.var === item.slot && Number.isFinite(Number(c.uptime)))
    : null;
  const pct = claim ? Math.round(Number(claim.uptime) * 100) : null;
  const minRaw = overview?.audit?.pass2_config?.headline_min_uptime;
  const minPct = Number.isFinite(Number(minRaw)) ? Math.round(Number(minRaw) * 100) : null;
  const profile = overview?.character?.guardrail_profile || null;
  return { state, pct, minPct, profile };
}

export function formatLiveUptimeStatus(desc) {
  if (!desc) return '';
  if (desc.state === 'off') {
    return 'Off on the live sheet: its effect is not counted.';
  }
  if (desc.state === 'unclaimed') {
    return 'On without an uptime claim, so Pass 2 fails (UNCLAIMED_FLASK_OR_CHARM_TOGGLE). Turn it off or claim its uptime.';
  }
  if (desc.pct != null) {
    return `On: counted at ${desc.pct}% uptime (your claim).`;
  }
  return 'On: backed by an uptime claim in live.toml.';
}

export function formatLiveUptimeHelp(desc) {
  if (!desc) return '';
  const minText = desc.minPct != null ? `${desc.minPct}%` : 'the minimum';
  const profileText = desc.profile ? ` (${desc.profile} profile)` : '';
  return `Count it only if it runs at least ${minText} of fight time${profileText}. A claimed life or mana flask also counts as sustain in the resource checks.`;
}

export function renderLiveUptimeFormHtml() {
  return `
    <form class="modal-form live-uptime-form hidden" data-live-uptime-form aria-labelledby="live-uptime-legend" hidden>
      <fieldset>
        <legend id="live-uptime-legend">Uptime in fights</legend>
        <p id="live-uptime-status" class="live-uptime-status" data-live-uptime-status></p>
        <label class="field" for="live-uptime-pct">
          <span>Uptime (%) <span aria-hidden="true">*</span></span>
          <span id="live-uptime-help" class="live-uptime-help muted" data-live-uptime-help></span>
          <input
            id="live-uptime-pct"
            type="number"
            name="uptime_pct"
            class="input input-sm"
            max="100"
            step="1"
            required
            aria-invalid="false"
            aria-describedby="live-uptime-status live-uptime-help"
            data-live-uptime-input
          />
        </label>
        <div class="form-error hidden" role="alert" data-live-uptime-err></div>
        <div class="modal-footer live-slot-footer">
          <button type="button" class="btn btn-sm btn-danger" data-live-uptime-off>Turn off</button>
          <button type="submit" class="btn btn-sm btn-gold" data-live-uptime-submit>Count it at this uptime</button>
        </div>
      </fieldset>
    </form>
  `;
}

export function mountLiveUptimeForm(host, {
  getSlotContext,
  isBusy,
  setBusy,
  closeDialog,
  onSetUptime,
}) {
  const form = host.querySelector('[data-live-uptime-form]');
  const statusEl = host.querySelector('[data-live-uptime-status]');
  const helpEl = host.querySelector('[data-live-uptime-help]');
  const input = host.querySelector('[data-live-uptime-input]');
  const errEl = host.querySelector('[data-live-uptime-err]');
  const offBtn = host.querySelector('[data-live-uptime-off]');
  const submitBtn = host.querySelector('[data-live-uptime-submit]');

  const syncAria = () => {
    if (!input) return;
    input.setAttribute('aria-invalid', input.matches(':user-invalid') ? 'true' : 'false');
  };
  input?.addEventListener('blur', syncAria);
  input?.addEventListener('input', syncAria);
  input?.addEventListener('invalid', syncAria);

  async function runAction(uptime, fallbackErr) {
    const ctx = getSlotContext();
    if (isBusy() || !ctx || !onSetUptime) return;
    const prevLabel = submitBtn.textContent;
    setBusy(true);
    errEl.classList.add('hidden');
    input.disabled = true;
    offBtn.disabled = true;
    submitBtn.disabled = true;
    submitBtn.textContent = 'Saving...';
    try {
      await onSetUptime({ slot: ctx.slot, uptime });
      await closeDialog();
    } catch (err) {
      errEl.textContent = err?.message || fallbackErr;
      errEl.classList.remove('hidden');
      submitBtn.textContent = prevLabel;
    } finally {
      setBusy(false);
      input.disabled = false;
      offBtn.disabled = false;
      submitBtn.disabled = false;
      if (submitBtn.textContent === 'Saving...') submitBtn.textContent = prevLabel;
    }
  }

  offBtn?.addEventListener('click', () => runAction(null, 'Failed to turn slot off'));
  form?.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (isBusy() || !getSlotContext() || !onSetUptime) return;
    if (!form.reportValidity()) {
      syncAria();
      return;
    }
    await runAction(Number(input.value) / 100, 'Failed to save uptime');
  });

  return {
    update(ctx) {
      const desc = describeLiveUptime(ctx);
      errEl.classList.add('hidden');
      if (!desc) {
        form.hidden = true;
        form.classList.add('hidden');
        return false;
      }
      form.hidden = false;
      form.classList.remove('hidden');
      statusEl.textContent = formatLiveUptimeStatus(desc);
      helpEl.textContent = formatLiveUptimeHelp(desc);
      input.min = String(desc.minPct ?? 1);
      input.value = desc.pct != null ? String(desc.pct) : desc.minPct != null ? String(desc.minPct) : '';
      input.disabled = false;
      input.setAttribute('aria-invalid', 'false');
      const hideOff = desc.state === 'off';
      offBtn.hidden = hideOff;
      offBtn.classList.toggle('hidden', hideOff);
      offBtn.disabled = false;
      submitBtn.disabled = false;
      submitBtn.textContent = desc.state === 'claimed' ? 'Save uptime' : 'Count it at this uptime';
      return true;
    },
    focus() {
      input?.focus?.();
    },
  };
}
