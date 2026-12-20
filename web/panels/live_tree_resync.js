import { escapeHtml } from '../core.js';

function formatReason(reason) {
  if (reason === 'over_budget') return 'over budget';
  if (reason === 'not_connected') return 'not connected';
  return String(reason || 'did not fit').replaceAll('_', ' ');
}

export function formatTreeResyncSummary(pending) {
  const passives = Array.isArray(pending?.passives) ? pending.passives : [];
  const names = passives.map((p) => p.name || p.string_id || String(p.node_id)).join(', ');
  const reasons = [...new Set(passives.map((p) => formatReason(p.reason)))].join(', ');
  return `${names} did not fit on the live tree (${reasons}). If you refunded a passive, remove it in the Tree view and it is placed for you. Or copy a PoB2 code of your character and resync the tree.`;
}

export function renderTreeResyncHtml(pending, { busy = false, offline = false } = {}) {
  if (!pending || !Array.isArray(pending.passives) || !pending.passives.length) return '';
  const summary = formatTreeResyncSummary(pending);
  if (offline) {
    return `<div class="companion-banner-copy"><span class="badge badge-warn">TREE OUT OF SYNC</span><span>${escapeHtml(summary)}</span></div>`;
  }
  const disabled = busy ? ' disabled' : '';
  const first = pending.passives[0];
  const firstId = escapeHtml(String(first.node_id));
  const firstName = escapeHtml(String(first.name || first.string_id || first.node_id));
  return `<div class="companion-banner-copy"><span class="badge badge-warn">TREE OUT OF SYNC</span><span>${escapeHtml(summary)}</span></div><div class="companion-banner-actions"><button type="button" class="btn btn-sm" data-resync-show="${firstId}" aria-label="Show ${firstName} on tree"${disabled}>Show</button><button type="button" class="btn btn-sm btn-gold" data-resync-apply${disabled}>${busy ? 'Saving...' : 'Resync tree from copied code'}</button><button type="button" class="btn btn-sm" data-resync-dismiss${disabled}>Dismiss</button></div>`;
}

export function mountTreeResyncBanner({ host, isOffline = false, onResync, onFocusNode, onToast } = {}) {
  let pending = null, busy = false, dismissedTs = '', lastHtml = '';

  function offlineNow() {
    return typeof isOffline === 'function' ? Boolean(isOffline()) : Boolean(isOffline);
  }

  function render(next) {
    pending = next && Array.isArray(next.passives) && next.passives.length ? next : null;
    if (!pending) dismissedTs = '';
    if (!host) return;
    host.setAttribute('aria-busy', String(busy));
    if (!pending || (pending.timestamp && dismissedTs === pending.timestamp)) {
      host.classList.add('hidden');
      if (lastHtml) { host.innerHTML = ''; lastHtml = ''; }
      return;
    }
    const html = renderTreeResyncHtml(pending, { busy, offline: offlineNow() });
    host.classList.remove('hidden');
    if (html !== lastHtml) { host.innerHTML = html; lastHtml = html; }
  }

  host?.addEventListener('click', async (e) => {
    const showBtn = e.target.closest('[data-resync-show]');
    if (showBtn) {
      onFocusNode?.(Number(showBtn.dataset.resyncShow));
      return;
    }
    const dismissBtn = e.target.closest('[data-resync-dismiss]');
    if (dismissBtn && !busy && pending) {
      dismissedTs = pending.timestamp || '';
      render(pending);
      return;
    }
    const applyBtn = e.target.closest('[data-resync-apply]');
    if (!applyBtn || busy || offlineNow() || !pending) return;
    const target = pending;
    busy = true;
    render(target);
    try {
      await onResync?.();
    } catch (err) {
      onToast?.(err?.message || 'Failed to resync live tree', 'bad');
    } finally {
      busy = false;
      render(pending);
    }
  });

  return { render };
}
