import { escapeHtml } from '../core.js';
import {
  attachNativeModalBehavior,
  closeNativeModalDialog,
  openNativeModalDialog,
} from './live_dialogs.js';

const QUEST_ACT_PREFIX = Object.freeze({
  act1: 1,
  act2: 2,
  act3: 3,
  act4: 4,
  act5: 5,
  act6: 6,
});

export function formatQuestZoneToast(alert) {
  if (!alert || !Array.isArray(alert.rewards) || alert.rewards.length === 0) return '';
  const area = String(alert.area_name || alert.area_id || 'Zone').trim();
  const first = alert.rewards[0]?.entry || {};
  const info = String(first.info || first.boss || first.id || 'Permanent Reward').trim();
  const stat = String(first.stat || '').trim();
  const extra = alert.rewards.length > 1 ? ` (+${alert.rewards.length - 1} more)` : '';
  const hint = alert.dialogue_hint ? ` · ${alert.dialogue_hint}` : '';
  return stat
    ? `Permanent Reward in ${area}: ${info} (${stat})${extra}${hint}`
    : `Permanent Reward in ${area}: ${info}${extra}${hint}`;
}

export function renderDeathScreenshotHtml(entry, screenshotUrl) {
  if (!entry?.screenshot_file || !screenshotUrl) return '';
  const label = String(entry.source || 'Death Summary').trim();
  return `
    <div class="death-screenshot-wrap">
      <button type="button" class="death-screenshot-btn" data-death-lightbox-url="${escapeHtml(screenshotUrl)}" data-death-lightbox-title="${escapeHtml(label)}">
        <img class="death-screenshot-thumb" src="${escapeHtml(screenshotUrl)}" alt="F8 Death Summary screenshot for ${escapeHtml(label)}" width="220" height="124" loading="lazy" />
        <span class="death-screenshot-caption">F8 Death Summary · Click to enlarge</span>
      </button>
    </div>
  `;
}

export function mountDeathScreenshotLightbox(host) {
  if (!host) {
    return { open() {}, close() {} };
  }
  let dialog = host.querySelector('[data-death-lightbox]');
  if (!dialog) {
    const wrapper = document.createElement('div');
    wrapper.innerHTML = `
      <dialog class="modal-dialog death-lightbox-dialog" closedby="any" data-death-lightbox aria-labelledby="death-lightbox-title">
        <div class="modal-header">
          <h2 id="death-lightbox-title" data-death-lightbox-heading>F8 Death Summary</h2>
          <button type="button" class="btn-icon" data-close-death-lightbox aria-label="Close screenshot" autofocus>✕</button>
        </div>
        <div class="death-lightbox-body">
          <img class="death-lightbox-img" data-death-lightbox-img alt="" />
        </div>
      </dialog>
    `;
    dialog = wrapper.firstElementChild;
    host.appendChild(dialog);
    attachNativeModalBehavior(dialog);
    dialog.querySelector('[data-close-death-lightbox]')?.addEventListener('click', () => {
      closeNativeModalDialog(dialog);
    });
  }
  const headingEl = dialog.querySelector('[data-death-lightbox-heading]');
  const imgEl = dialog.querySelector('[data-death-lightbox-img]');
  return {
    open(url, title = 'F8 Death Summary') {
      if (!url || !imgEl) return;
      if (headingEl) headingEl.textContent = title || 'F8 Death Summary';
      imgEl.src = url;
      imgEl.alt = `Full F8 Death Summary screenshot for ${title || 'death recap'}`;
      openNativeModalDialog(dialog);
    },
    close() {
      closeNativeModalDialog(dialog);
    },
  };
}

export function renderQuestChecklistHtml(
  questTracker,
  {
    currentZone = null,
    activeQuestZone = null,
    isOffline = false,
    updatingQuestId = null,
    showAllActs = false,
    currentMilestone = 'endgame',
    open = false,
    questError = null,
  } = {}
) {
  const entries = Array.isArray(questTracker?.entries) ? questTracker.entries : [];
  if (!entries.length) return '';

  const currentAreaId = String(currentZone?.area_id || '').trim().toLowerCase();
  const currentActNum =
    (currentZone?.act && Number(currentZone.act) >= 1 && Number(currentZone.act) <= 6
      ? Number(currentZone.act)
      : QUEST_ACT_PREFIX[currentMilestone]) || null;

  const matchingZoneIds = new Set(
    (activeQuestZone?.rewards || [])
      .map((r) => String(r?.entry?.id || '').trim())
      .filter(Boolean)
  );

  const visibleEntries = entries.filter((item) => {
    const e = item?.entry;
    if (!e) return false;
    if (showAllActs || !currentActNum) return true;
    const inCurrentZone =
      matchingZoneIds.has(e.id) ||
      (currentAreaId &&
        Array.isArray(e.area_ids) &&
        e.area_ids.some((id) => String(id).toLowerCase() === currentAreaId));
    return e.act === currentActNum || inCurrentZone;
  });

  const inZoneCount = entries.filter((item) => {
    const e = item?.entry;
    if (!e || item.claimed) return false;
    return (
      matchingZoneIds.has(e.id) ||
      (currentAreaId &&
        Array.isArray(e.area_ids) &&
        e.area_ids.some((id) => String(id).toLowerCase() === currentAreaId))
    );
  }).length;

  const claimedCount = Number(questTracker?.claimed_count || 0);
  const totalCount = Number(questTracker?.total_count || entries.length);
  const shouldOpen = Boolean(open || inZoneCount > 0 || questError);
  const actHintLabel = currentActNum && !showAllActs ? `Act ${currentActNum}` : 'All Acts';

  const rowsHtml = visibleEntries
    .map((item) => {
      const e = item.entry;
      const inZone =
        !item.claimed &&
        (matchingZoneIds.has(e.id) ||
          (currentAreaId &&
            Array.isArray(e.area_ids) &&
            e.area_ids.some((id) => String(id).toLowerCase() === currentAreaId)));
      const busy = updatingQuestId === e.id;
      const disabledAttr = isOffline || busy ? 'disabled' : '';
      const opts = Array.isArray(e.options) ? e.options : [];
      const controlHtml = opts.length
        ? `<select class="select select-xs quest-choice-select" data-quest-choice="${escapeHtml(e.id)}" aria-label="Choose reward for ${escapeHtml(e.info || e.area)}" ${disabledAttr}>
            <option value="" ${!item.selected_option ? 'selected' : ''}>Unclaimed</option>
            ${opts.map((opt) => `<option value="${escapeHtml(opt)}" ${item.selected_option === opt ? 'selected' : ''}>${escapeHtml(opt)}</option>`).join('')}
          </select>`
        : `<button type="button" class="btn btn-xs ${item.claimed ? 'btn-good' : 'btn-gold'}" data-quest-claim="${escapeHtml(e.id)}" data-quest-next="${!item.claimed}" ${disabledAttr}>${busy ? '...' : item.claimed ? 'Claimed' : 'Mark Claimed'}</button>`;

      return `
        <div class="quest-row ${inZone ? 'is-current-zone' : ''} ${item.claimed ? 'is-claimed' : ''}" data-quest-row="${escapeHtml(e.id)}">
          <div class="quest-row-main">
            <div class="quest-row-head">
              <span class="badge badge-info">A${escapeHtml(String(e.act || '?'))}</span>
              ${inZone ? `<span class="badge badge-gold">IN ZONE</span>` : ''}
              ${e.is_overlay_hint ? `<span class="badge badge-accent">1.0 Hint</span>` : ''}
              ${e.upstream_drift ? `<span class="badge badge-neutral">Pre-1.0</span>` : ''}
              <strong>${escapeHtml(e.area || e.id)}</strong>
              ${e.boss ? `<span class="muted">· ${escapeHtml(e.boss)}</span>` : ''}
            </div>
            <div class="quest-row-detail">
              <span>${escapeHtml(e.info || '')}</span>
              ${e.stat ? `<span class="mono quest-stat-pill">${escapeHtml(e.stat)}</span>` : ''}
            </div>
          </div>
          <div class="quest-row-action">${controlHtml}</div>
        </div>
      `;
    })
    .join('');

  return `
    <details class="card drawer-card quest-checklist-card" data-quest-checklist${shouldOpen ? ' open' : ''}>
      <summary class="drawer-summary">
        <span class="card-title">Campaign Permanent Rewards (${claimedCount}/${totalCount})</span>
        <span class="inline-join">
          ${inZoneCount > 0 ? `<span class="badge badge-gold">IN ZONE · ${inZoneCount}</span>` : ''}
          <span class="muted small-code">${escapeHtml(actHintLabel)}</span>
        </span>
      </summary>
      <div class="drawer-body">
        ${
          activeQuestZone?.dialogue_hint
            ? `<div class="alert alert-info quest-dialogue-hint" role="status">${escapeHtml(activeQuestZone.dialogue_hint)}</div>`
            : ''
        }
        ${questError ? `<div class="alert alert-bad" role="alert">${escapeHtml(questError)}</div>` : ''}
        <div class="quest-toolbar">
          <span class="muted small-code">Updates permanent Spirit / Res / Life flags via PoB2</span>
          <label class="roadmap-hide-toggle">
            <input type="checkbox" class="roadmap-check" data-quest-all-acts ${showAllActs ? 'checked' : ''} />
            <span>All acts</span>
          </label>
        </div>
        <div class="quest-list">${rowsHtml || `<div class="panel-muted">No permanent rewards for this act. Toggle "All acts" to view all.</div>`}</div>
      </div>
    </details>
  `;
}
