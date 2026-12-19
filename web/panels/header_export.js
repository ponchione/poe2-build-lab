import { escapeHtml } from '../core.js';

export function renderBuildExportHtml(res) {
  const filesHtml = (res.files || [])
    .map((f) => `<li><code>${escapeHtml(typeof f === 'string' ? f : f.filename || f.path || JSON.stringify(f))}</code></li>`)
    .join('');
  const installedHtml = (res.installed_paths || [])
    .map((p) => `<li><code>${escapeHtml(p)}</code></li>`)
    .join('');
  const warningsHtml = (res.warnings || [])
    .map((w) => `<li>${escapeHtml(typeof w === 'string' ? w : w.message || JSON.stringify(w))}</li>`)
    .join('');

  return `
    <div class="export-block">
      <div class="field-label">PoB2 Share Code</div>
      <textarea class="textarea mono" rows="4" readonly>${escapeHtml(res.share_code || '')}</textarea>
    </div>
    ${filesHtml ? `<div class="export-block"><div class="field-label">Staged .build Files</div><ul class="compact-list">${filesHtml}</ul></div>` : ''}
    ${installedHtml ? `<div class="export-block"><div class="field-label">Installed to BuildPlanner</div><ul class="compact-list">${installedHtml}</ul></div>` : ''}
    ${warningsHtml ? `<div class="export-block alert alert-warn"><div class="field-label">Export Warnings</div><ul class="compact-list">${warningsHtml}</ul></div>` : ''}
  `;
}

export function renderFilterExportHtml(res, { canInstall = true } = {}) {
  const weapons = Array.isArray(res.weapon_types) ? res.weapon_types : [];
  const armour = Array.isArray(res.armour_archetypes) ? res.armour_archetypes : [];
  const uniques = Array.isArray(res.target_unique_bases) ? res.target_unique_bases : [];
  const chips = [
    ...weapons.map((w) => `<span class="badge badge-accent">${escapeHtml(w)}</span>`),
    ...armour.map((a) => `<span class="badge badge-info">${escapeHtml(a)}</span>`),
    ...uniques.map((u) => `<span class="badge badge-gold">Unique: ${escapeHtml(u)}</span>`),
    ...(res.base_types_count ? [`<span class="badge badge-neutral">${Number(res.base_types_count)} bases</span>`] : []),
  ].join(' ');

  return `
    <div class="export-block">
      <div class="card-header-row">
        <div class="field-label">Build Loot Filter · ${escapeHtml(res.filename || 'poe2lab.filter')}</div>
        <span class="badge badge-good">${Number(res.rule_blocks_count || 0)} rules · Lv ${Number(res.level || 1)}</span>
      </div>
      ${chips ? `<div class="filter-meta-chips">${chips}</div>` : ''}
    </div>
    ${res.output_path ? `<div class="export-block"><div class="field-label">Saved Locally</div><code>${escapeHtml(res.output_path)}</code></div>` : ''}
    ${res.installed_path ? `<div class="export-block"><div class="field-label">Installed to PoE 2 Folder</div><code>${escapeHtml(res.installed_path)}</code></div>` : ''}
    <div class="export-block">
      <div class="field-label">PoE 2 .filter Preview</div>
      <textarea class="textarea mono" rows="10" readonly data-filter-export-text>${escapeHtml(res.filter_text || '')}</textarea>
    </div>
    <div class="modal-footer">
      <button type="button" class="btn btn-sm" data-action="copy-filter-text">Copy .filter</button>
      ${canInstall ? `<button type="button" class="btn btn-sm btn-gold" data-action="install-filter-file">${res.installed_path ? 'Re-Install to PoE 2' : 'Install to PoE 2'}</button>` : ''}
    </div>
  `;
}
