import { escapeHtml } from '../core.js';
import { createBannerView } from '../live_state.js';

function renderNewCharacterBannerHtml(pending, busy) {
  const summary = `${pending.character_name} (Lv ${pending.level} ${pending.class_name}) has no profile yet`;
  const disabled = busy ? 'disabled' : '';
  return `<div class="companion-banner-copy"><span class="badge badge-gold">New Character</span><strong>${escapeHtml(summary)}</strong></div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-gold" data-new-char-track ${disabled}>${busy ? 'Creating...' : 'Track & Switch'}</button><button type="button" class="btn btn-sm" data-new-char-dismiss ${disabled}>Dismiss</button></div>`;
}

export function mountNewCharacterBanner({ host, onTrack, onDismiss, onToast } = {}) {
  const showBanner = createBannerView(host);
  let pending = null, busy = false;

  function render(next) {
    pending = next || null;
    showBanner(pending ? renderNewCharacterBannerHtml(pending, busy) : '');
  }

  host?.addEventListener('click', async (e) => {
    const track = e.target.closest('[data-new-char-track]'), dismiss = e.target.closest('[data-new-char-dismiss]');
    if (!pending || busy || (!track && !dismiss)) return;
    const target = pending;
    busy = true;
    render(target);
    try {
      await (track ? onTrack?.(target) : onDismiss?.(target));
    } catch (err) {
      onToast?.(err.message || 'Failed to update the new character', 'bad');
    } finally {
      busy = false;
      render(pending);
    }
  });

  return { render };
}
