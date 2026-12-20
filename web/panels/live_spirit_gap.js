import { escapeHtml } from '../core.js';

function formatSpiritValue(value) {
  const n = Number(value) || 0;
  return Number.isInteger(n) ? String(n) : n.toFixed(1).replace(/\.0$/, '');
}

export function formatSpiritGapSummary(gap) {
  if (!gap) return '';
  return `Live sheet reserves ${formatSpiritValue(gap.reserved)} Spirit but has ${formatSpiritValue(gap.spirit)}`;
}

export function renderSpiritGapBannerHtml(gap, { busy = false, offline = false, busyKey = '' } = {}) {
  const isBusy = Boolean(busy || busyKey);
  const disabled = isBusy ? ' disabled' : '';
  const quests = Array.isArray(gap?.quests) ? gap.quests : [];
  const groups = Array.isArray(gap?.groups) ? gap.groups : [];
  const questButtons = quests.map((q) => {
    const key = `quest:${q.quest_id}`;
    const label = busyKey === key
      ? 'Saving...'
      : `Used ${escapeHtml(q.info)} (+${escapeHtml(String(q.spirit))})`;
    return `<button type="button" class="btn btn-sm btn-gold" data-spirit-quest="${escapeHtml(q.quest_id)}"${disabled}>${label}</button>`;
  });
  const groupButtons = groups.map((g) => {
    const key = `group:${g.group_index}`;
    const label = busyKey === key
      ? 'Saving...'
      : `${escapeHtml(g.label)} is off in game`;
    return `<button type="button" class="btn btn-sm" data-spirit-group="${escapeHtml(String(g.group_index))}"${disabled}>${label}</button>`;
  });
  const buttons = [...questButtons, ...groupButtons];
  const actionsHtml = !offline && buttons.length
    ? `<div class="companion-banner-actions">${buttons.join('')}</div>`
    : '';
  return `<div class="companion-banner-copy"><span class="badge badge-gold">SPIRIT GAP</span><strong>${escapeHtml(formatSpiritGapSummary(gap))}</strong><span>In game a Spirit skill only runs when its reservation fits, so this sheet is missing a Spirit source or the skill is off. Spirit from an item: copy the item with Ctrl+C.</span></div>${actionsHtml}`;
}

export function mountSpiritGapBanner({ host, isOffline = false, onClaimQuest, onDisableGroup, onToast } = {}) {
  let gap = null, busyKey = '', lastHtml = '';

  function offlineNow() {
    return typeof isOffline === 'function' ? Boolean(isOffline()) : Boolean(isOffline);
  }

  function render(next) {
    gap = next || null;
    if (!host) return;
    host.setAttribute('aria-busy', String(Boolean(busyKey)));
    if (!gap) {
      host.classList.add('hidden');
      if (lastHtml) { host.innerHTML = ''; lastHtml = ''; }
      return;
    }
    const html = renderSpiritGapBannerHtml(gap, {
      busy: Boolean(busyKey),
      busyKey,
      offline: offlineNow(),
    });
    host.classList.remove('hidden');
    if (html !== lastHtml) { host.innerHTML = html; lastHtml = html; }
  }

  host?.addEventListener('click', async (e) => {
    const questBtn = e.target.closest('[data-spirit-quest]');
    const groupBtn = e.target.closest('[data-spirit-group]');
    if (!gap || busyKey || offlineNow() || (!questBtn && !groupBtn)) return;
    const targetGap = gap;
    if (questBtn) {
      const questId = questBtn.dataset.spiritQuest;
      busyKey = `quest:${questId}`;
      render(targetGap);
      try {
        await onClaimQuest?.(questId);
      } catch (err) {
        onToast?.(err?.message || 'Failed to record Spirit quest reward', 'bad');
      } finally {
        busyKey = '';
        render(gap);
      }
      return;
    }
    const groupIndex = Number(groupBtn.dataset.spiritGroup);
    busyKey = `group:${groupIndex}`;
    render(targetGap);
    try {
      await onDisableGroup?.(groupIndex);
    } catch (err) {
      onToast?.(err?.message || 'Failed to turn off Spirit skill group', 'bad');
    } finally {
      busyKey = '';
      render(gap);
    }
  });

  return { render };
}
