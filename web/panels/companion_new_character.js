import { escapeHtml } from '../core.js';

export function formatNewCharacterBanner(pending) {
  if (!pending) return '';
  return `${pending.character_name} (Lv ${pending.level} ${pending.class_name}) has no profile yet`;
}

export function renderNewCharacterBannerHtml(pending, busy = false) {
  const disabled = busy ? 'disabled' : '';
  return `<div class="companion-banner-copy"><span class="badge badge-gold">New Character</span><strong>${escapeHtml(formatNewCharacterBanner(pending))}</strong></div><div class="companion-banner-actions"><button type="button" class="btn btn-sm btn-gold" data-new-char-track ${disabled}>${busy ? 'Creating...' : 'Track & Switch'}</button><button type="button" class="btn btn-sm" data-new-char-dismiss ${disabled}>Dismiss</button></div>`;
}

export function mountNewCharacterBanner({ host, onTrack, onDismiss, onToast } = {}) {
  let pending = null, busy = false, lastHtml = '';

  function render(next) {
    pending = next || null;
    if (!host) return;
    if (!pending) {
      host.classList.add('hidden');
      if (lastHtml) { host.innerHTML = ''; lastHtml = ''; }
      return;
    }
    const html = renderNewCharacterBannerHtml(pending, busy);
    host.classList.remove('hidden');
    if (html !== lastHtml) { host.innerHTML = html; lastHtml = html; }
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
