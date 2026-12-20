import { escapeHtml } from '../core.js';

const ATTR_OPTIONS = [
  ['str', 'Str'],
  ['dex', 'Dex'],
  ['int', 'Int'],
];

let bannerInstanceSeq = 0;

function formatAttrLabel(code) {
  const match = ATTR_OPTIONS.find(([val]) => val === code);
  return match ? match[1] : String(code || '').toUpperCase();
}

function picksSignature(picks) {
  return picks.map((p) => `${p.node_id}:${p.pool}:${p.current}`).join(',');
}

export function renderAttributePicksHtml(picks, { busy = false, offline = false, instanceId = 'attrp0' } = {}) {
  const list = Array.isArray(picks) ? picks : [];
  if (!list.length) return '';
  const copy = 'Client.txt does not log Str/Dex/Int. Check these against your passive tree in game:';
  if (offline) {
    const items = list
      .map((p) => `<li>Node ${escapeHtml(String(p.node_id))}: ${escapeHtml(formatAttrLabel(p.current))}</li>`)
      .join('');
    return `<div class="companion-banner-copy"><span class="badge badge-warn">ATTRIBUTE PICKS</span><span>${escapeHtml(copy)}</span><ul class="attr-picks-offline-list">${items}</ul></div>`;
  }
  const disabled = busy ? ' disabled' : '';
  const headingId = `${instanceId}-heading`;
  const fieldsets = list.map((p) => {
    const id = escapeHtml(String(p.node_id));
    const current = String(p.current || '').toLowerCase();
    const radios = ATTR_OPTIONS.map(([val, label]) => {
      const radioId = `${instanceId}-n${id}-${val}`;
      const checked = current === val ? ' checked' : '';
      return `<span class="attr-pick-option"><input type="radio" id="${radioId}" name="attr-${id}" value="${val}"${checked}${disabled}><label for="${radioId}">${label}</label></span>`;
    }).join('');
    return `<fieldset class="attr-picks-fieldset"><legend>Attribute passive ${id}</legend><div class="attr-picks-row"><div class="attr-picks-radios">${radios}</div><button type="button" class="btn btn-sm" data-attr-show="${id}" aria-label="Show attribute passive ${id}"${disabled}>Show</button></div></fieldset>`;
  }).join('');
  return `<div class="companion-banner-copy"><span class="badge badge-warn">ATTRIBUTE PICKS</span><span id="${headingId}">${escapeHtml(copy)}</span></div><form class="attr-picks-form" aria-labelledby="${headingId}"><div class="attr-picks-grid">${fieldsets}</div><div class="companion-banner-actions"><button type="submit" class="btn btn-sm btn-gold"${disabled}>${busy ? 'Saving...' : 'Confirm picks'}</button><button type="button" class="btn btn-sm" data-attr-later${disabled}>Later</button></div></form>`;
}

export function mountAttributePicksBanner({ host, isOffline = false, onConfirm, onFocusNode, onToast } = {}) {
  const instanceId = `attrp${++bannerInstanceSeq}`;
  let picks = [], busy = false, dismissedSig = '', lastHtml = '';

  function offlineNow() {
    return typeof isOffline === 'function' ? Boolean(isOffline()) : Boolean(isOffline);
  }

  function render(next) {
    picks = Array.isArray(next) ? next : [];
    const sig = picksSignature(picks);
    if (!sig) dismissedSig = '';
    if (!host) return;
    host.setAttribute('aria-busy', String(busy));
    if (!picks.length || dismissedSig === sig) {
      host.classList.add('hidden');
      if (lastHtml) { host.innerHTML = ''; lastHtml = ''; }
      return;
    }
    const html = renderAttributePicksHtml(picks, { busy, offline: offlineNow(), instanceId });
    host.classList.remove('hidden');
    if (html !== lastHtml) { host.innerHTML = html; lastHtml = html; }
  }

  host?.addEventListener('click', (e) => {
    const showBtn = e.target.closest('[data-attr-show]');
    if (showBtn) {
      onFocusNode?.(Number(showBtn.dataset.attrShow));
      return;
    }
    const laterBtn = e.target.closest('[data-attr-later]');
    if (laterBtn && !busy && picks.length) {
      dismissedSig = picksSignature(picks);
      render(picks);
    }
  });

  host?.addEventListener('submit', async (e) => {
    const form = e.target.closest('form.attr-picks-form');
    if (!form) return;
    e.preventDefault();
    if (busy || offlineNow() || !picks.length) return;
    const data = new FormData(form);
    const targetPicks = picks;
    const choices = targetPicks.map((p) => ({
      node_id: Number(p.node_id),
      attribute: String(data.get(`attr-${p.node_id}`) || p.current),
    }));
    busy = true;
    render(targetPicks);
    try {
      await onConfirm?.(choices);
    } catch (err) {
      onToast?.(err?.message || 'Failed to confirm attribute picks', 'bad');
    } finally {
      busy = false;
      render(picks);
    }
  });

  return { render };
}
