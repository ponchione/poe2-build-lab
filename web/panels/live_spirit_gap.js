import { escapeHtml } from '../core.js';
import { createBannerView } from '../live_state.js';

function formatSpiritValue(value) {
  const n = Number(value) || 0;
  return Number.isInteger(n) ? String(n) : n.toFixed(1).replace(/\.0$/, '');
}

function formatSpiritGapSummary(gap) {
  if (!gap) return '';
  return `Live sheet reserves ${formatSpiritValue(gap.reserved)} Spirit but has ${formatSpiritValue(gap.spirit)}`;
}

function renderSpiritGapBannerHtml(gap, { offline, busyKey }) {
  const disabled = busyKey ? ' disabled' : '';
  const quests = Array.isArray(gap.quests) ? gap.quests : [];
  const groups = Array.isArray(gap.groups) ? gap.groups : [];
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
  const showBanner = createBannerView(host);
  let gap = null, busyKey = '';

  function render(next) {
    gap = next || null;
    host?.setAttribute('aria-busy', String(Boolean(busyKey)));
    showBanner(gap ? renderSpiritGapBannerHtml(gap, { busyKey, offline: isOffline }) : '');
  }

  host?.addEventListener('click', async (e) => {
    const questBtn = e.target.closest('[data-spirit-quest]');
    const groupBtn = e.target.closest('[data-spirit-group]');
    if (!gap || busyKey || isOffline || (!questBtn && !groupBtn)) return;
    const questId = questBtn?.dataset.spiritQuest;
    const groupIndex = Number(groupBtn?.dataset.spiritGroup);
    busyKey = questBtn ? `quest:${questId}` : `group:${groupIndex}`;
    render(gap);
    try {
      await (questBtn ? onClaimQuest?.(questId) : onDisableGroup?.(groupIndex));
    } catch (err) {
      onToast?.(err?.message || (questBtn ? 'Failed to record Spirit quest reward' : 'Failed to turn off Spirit skill group'), 'bad');
    } finally {
      busyKey = '';
      render(gap);
    }
  });

  return { render };
}
