import { escapeHtml } from '../core.js';
import {
  attachNativeModalBehavior,
  closeNativeModalDialog,
  openNativeModalDialog,
} from './live_dialogs.js';

const ATTR_OPTIONS = [
  ['str', 'Str'],
  ['dex', 'Dex'],
  ['int', 'Int'],
];

const ATTRIBUTE_PICKS_COPY = 'Client.txt does not log Str/Dex/Int. Check these against your passive tree in game:';

let bannerInstanceSeq = 0;

function formatAttrLabel(code) {
  const match = ATTR_OPTIONS.find(([val]) => val === code);
  return match ? match[1] : String(code || '').toUpperCase();
}

function picksSignature(picks) {
  return picks.map((p) => `${p.node_id}:${p.pool}:${p.current}`).join(',');
}

export function formatAttributePicksSummary(picks) {
  const count = Array.isArray(picks) ? picks.length : 0;
  if (!count) return '';
  return `${count} attribute ${count === 1 ? 'pick' : 'picks'} to confirm`;
}

export function renderAttributePicksHtml(picks, { busy = false, offline = false } = {}) {
  const list = Array.isArray(picks) ? picks : [];
  if (!list.length) return '';
  if (offline) {
    const items = list
      .map((p) => `<li>Node ${escapeHtml(String(p.node_id))}: ${escapeHtml(formatAttrLabel(p.current))}</li>`)
      .join('');
    return `<div class="companion-banner-copy"><span class="badge badge-warn">ATTRIBUTE PICKS</span><span>${escapeHtml(ATTRIBUTE_PICKS_COPY)}</span><ul class="attr-picks-offline-list">${items}</ul></div>`;
  }
  const disabled = busy ? ' disabled' : '';
  const summary = formatAttributePicksSummary(list);
  return `<div class="companion-banner-copy"><span class="badge badge-warn">ATTRIBUTE PICKS</span><span>${escapeHtml(summary)}</span></div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-gold" data-attr-review${disabled}>Review</button><button type="button" class="btn btn-sm" data-attr-later${disabled}>Later</button></div>`;
}

export function renderAttributePicksFormHtml(picks, { busy = false, instanceId = 'attrp0', choices = null } = {}) {
  const list = Array.isArray(picks) ? picks : [];
  if (!list.length) return '';
  const disabled = busy ? ' disabled' : '';
  const headingId = `${instanceId}-heading`;
  const fieldsets = list.map((p, idx) => {
    const id = escapeHtml(String(p.node_id));
    const chosen = choices instanceof Map ? choices.get(Number(p.node_id)) : choices?.[p.node_id];
    const current = String(chosen || p.current || '').toLowerCase();
    const radios = ATTR_OPTIONS.map(([val, label]) => {
      const radioId = `${instanceId}-n${id}-${val}`;
      const checked = current === val ? ' checked' : '';
      const autoFocus = idx === 0 && current === val ? ' autofocus' : '';
      return `<span class="attr-pick-option"><input type="radio" id="${radioId}" name="attr-${id}" value="${val}"${checked}${autoFocus}${disabled}><label for="${radioId}">${label}</label></span>`;
    }).join('');
    return `<fieldset class="attr-picks-fieldset"><legend>Attribute passive ${id}</legend><div class="attr-picks-row"><div class="attr-picks-radios">${radios}</div><button type="button" class="btn btn-sm" data-attr-show="${id}" aria-label="Show attribute passive ${id}"${disabled}>Show</button></div></fieldset>`;
  }).join('');
  return `<p id="${headingId}" class="companion-dialog-copy">${escapeHtml(ATTRIBUTE_PICKS_COPY)}</p><form class="attr-picks-form modal-form" aria-labelledby="${headingId}"><div class="attr-picks-grid">${fieldsets}</div><div class="modal-footer"><button type="button" class="btn btn-sm" data-attr-later${disabled}>Later</button><button type="submit" class="btn btn-sm btn-gold"${disabled}>${busy ? 'Saving...' : 'Confirm picks'}</button></div></form>`;
}

export function mountAttributePicksBanner({ host, dialogHost = null, isOffline = false, onConfirm, onFocusNode, onToast } = {}) {
  const instanceId = `attrp${++bannerInstanceSeq}`;
  const selectedChoices = new Map();
  let picks = [], busy = false, dismissedSig = '', lastHtml = '', lastDialogHtml = '';
  let dialogEl = null, dialogBody = null, dialogCloseBtn = null;

  function offlineNow() {
    return typeof isOffline === 'function' ? Boolean(isOffline()) : Boolean(isOffline);
  }

  function pruneChoices(list) {
    const validIds = new Set(list.map((p) => Number(p.node_id)));
    for (const key of selectedChoices.keys()) {
      if (!validIds.has(key)) selectedChoices.delete(key);
    }
  }

  function syncDialog() {
    if (!dialogEl || !dialogBody) return;
    if (dialogCloseBtn) dialogCloseBtn.disabled = busy;
    const html = renderAttributePicksFormHtml(picks, { busy, instanceId, choices: selectedChoices });
    if (html !== lastDialogHtml) {
      dialogBody.innerHTML = html;
      lastDialogHtml = html;
    }
  }

  function dismissCurrent() {
    if (busy || !picks.length) return;
    dismissedSig = picksSignature(picks);
    closeNativeModalDialog(dialogEl);
    render(picks);
  }

  function ensureDialog() {
    if (dialogEl) return dialogEl;
    if (offlineNow() || !dialogHost || typeof document === 'undefined') return null;
    const titleId = `${instanceId}-dialog-title`;
    dialogEl = document.createElement('dialog');
    dialogEl.className = 'modal-dialog attr-picks-dialog';
    dialogEl.setAttribute('closedby', 'any');
    dialogEl.setAttribute('data-attr-picks-dialog', '');
    dialogEl.setAttribute('aria-labelledby', titleId);
    dialogEl.innerHTML = `<div class="modal-header"><h2 id="${titleId}">Attribute Picks</h2><button type="button" class="btn-icon" data-attr-close aria-label="Close">✕</button></div><div data-attr-picks-dialog-body></div>`;
    dialogBody = dialogEl.querySelector('[data-attr-picks-dialog-body]');
    dialogCloseBtn = dialogEl.querySelector('[data-attr-close]');
    attachNativeModalBehavior(dialogEl);
    dialogEl.addEventListener('change', (e) => {
      const target = e.target;
      if (target?.type !== 'radio') return;
      const match = /^attr-(\d+)$/.exec(String(target.name || ''));
      if (match) selectedChoices.set(Number(match[1]), target.value);
    });
    dialogEl.addEventListener('click', async (e) => {
      if (e.target.closest('[data-attr-close]')) {
        if (!busy) closeNativeModalDialog(dialogEl);
        return;
      }
      const showBtn = e.target.closest('[data-attr-show]');
      if (showBtn) {
        const nodeId = Number(showBtn.dataset.attrShow);
        await closeNativeModalDialog(dialogEl);
        onFocusNode?.(nodeId);
        return;
      }
      if (e.target.closest('[data-attr-later]')) {
        dismissCurrent();
      }
    });
    dialogEl.addEventListener('submit', async (e) => {
      const form = e.target.closest('form.attr-picks-form');
      if (!form) return;
      e.preventDefault();
      if (busy || offlineNow() || !picks.length) return;
      const data = new FormData(form);
      const targetPicks = picks;
      const choices = targetPicks.map((p) => {
        const id = Number(p.node_id);
        const attribute = String(data.get(`attr-${id}`) || selectedChoices.get(id) || p.current);
        selectedChoices.set(id, attribute);
        return { node_id: id, attribute };
      });
      busy = true;
      render(targetPicks);
      let succeeded = false;
      try {
        await onConfirm?.(choices);
        succeeded = true;
      } catch (err) {
        onToast?.(err?.message || 'Failed to confirm attribute picks', 'bad');
      } finally {
        busy = false;
        render(picks);
        if (succeeded) closeNativeModalDialog(dialogEl);
      }
    });
    dialogHost.appendChild(dialogEl);
    return dialogEl;
  }

  function render(next) {
    picks = Array.isArray(next) ? next : [];
    pruneChoices(picks);
    const sig = picksSignature(picks);
    if (!sig) {
      dismissedSig = '';
      selectedChoices.clear();
    }
    const offline = offlineNow();
    if (!picks.length || dismissedSig === sig || offline) {
      closeNativeModalDialog(dialogEl);
    }
    if (dialogEl && !offline) {
      syncDialog();
    }
    if (!host) return;
    host.setAttribute('aria-busy', String(busy));
    if (!picks.length || dismissedSig === sig) {
      host.classList.add('hidden');
      if (lastHtml) { host.innerHTML = ''; lastHtml = ''; }
      return;
    }
    const html = renderAttributePicksHtml(picks, { busy, offline });
    host.classList.remove('hidden');
    if (html !== lastHtml) { host.innerHTML = html; lastHtml = html; }
  }

  host?.addEventListener('click', (e) => {
    if (e.target.closest('[data-attr-review]')) {
      if (busy || offlineNow() || !picks.length) return;
      const dialog = ensureDialog();
      if (!dialog) return;
      syncDialog();
      openNativeModalDialog(dialog);
      return;
    }
    if (e.target.closest('[data-attr-later]')) {
      dismissCurrent();
    }
  });

  return { render };
}
