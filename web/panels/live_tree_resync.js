import { escapeHtml } from '../core.js';
import { createBannerView } from '../live_state.js';

function formatReason(reason) {
  if (reason === 'over_budget') return 'over budget';
  if (reason === 'not_connected') return 'not connected';
  return String(reason || 'did not fit').replaceAll('_', ' ');
}

function formatTreeResyncSummary({ passives }) {
  const names = passives.map((p) => p.name || p.string_id || String(p.node_id)).join(', ');
  const reasons = [...new Set(passives.map((p) => formatReason(p.reason)))].join(', ');
  return `${names} did not fit on the live tree (${reasons}). If you refunded a passive, remove it in the Tree view and it is placed for you. Or copy a PoB2 code of your character and resync the tree.`;
}

function renderTreeResyncHtml(pending, { busy, offline }) {
  const copyHtml = `<div class="companion-banner-copy"><span class="badge badge-warn">TREE OUT OF SYNC</span><span>${escapeHtml(formatTreeResyncSummary(pending))}</span></div>`;
  if (offline) return copyHtml;
  const disabled = busy ? ' disabled' : '';
  const first = pending.passives[0];
  const firstId = escapeHtml(String(first.node_id));
  const firstName = escapeHtml(String(first.name || first.string_id || first.node_id));
  return `${copyHtml}<div class="companion-banner-actions"><button type="button" class="btn btn-sm" data-resync-show="${firstId}" aria-label="Show ${firstName} on tree"${disabled}>Show</button><button type="button" class="btn btn-sm btn-gold" data-resync-apply${disabled}>${busy ? 'Saving...' : 'Resync tree from copied code'}</button><button type="button" class="btn btn-sm" data-resync-dismiss${disabled}>Dismiss</button></div>`;
}

export function mountTreeResyncBanner({ host, isOffline = false, onResync, onFocusNode, onToast } = {}) {
  const showBanner = createBannerView(host);
  let pending = null, busy = false, dismissedTs = '';

  function render(next) {
    pending = next && Array.isArray(next.passives) && next.passives.length ? next : null;
    if (!pending) dismissedTs = '';
    host?.setAttribute('aria-busy', String(busy));
    const dismissed = pending?.timestamp && dismissedTs === pending.timestamp;
    showBanner(pending && !dismissed ? renderTreeResyncHtml(pending, { busy, offline: isOffline }) : '');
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
    if (!applyBtn || busy || isOffline || !pending) return;
    busy = true;
    render(pending);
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
