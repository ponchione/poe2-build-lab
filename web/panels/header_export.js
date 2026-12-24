import { escapeHtml, readStorage, writeStorage } from '../core.js';

const STRICTNESS_KEY = 'poe2lab.filterStrictness';
const STRICTNESS_LABELS = { relaxed: 'Nothing', regular: 'Plain gear', strict: 'All weak gear' };

export function readFilterStrictness(storage) {
  const saved = readStorage(STRICTNESS_KEY, storage);
  return Object.hasOwn(STRICTNESS_LABELS, saved ?? '') ? saved : 'regular';
}

export function renderFilterStrictnessHtml(id, disabledAttr = '') {
  const current = readFilterStrictness();
  const options = Object.entries(STRICTNESS_LABELS)
    .map(([value, label]) => `<option value="${value}" ${value === current ? 'selected' : ''}>${label}</option>`)
    .join('');
  return `<label class="filter-strictness" for="${id}">Filter hides</label><select id="${id}" class="select select-sm" data-filter-strictness title="Currency, gems, uniques, waystones and keys always show" ${disabledAttr}>${options}</select>`;
}

export function bindFilterStrictness(root, onChange) {
  root.querySelector('[data-filter-strictness]')?.addEventListener('change', (ev) => {
    writeStorage(STRICTNESS_KEY, ev.target.value);
    if (!onChange) return;
    ev.target.disabled = true;
    onChange();
  });
}

function describeAlert({ sound, beam, icon }) {
  return [sound && 'sound', beam && `${beam.toLowerCase()} beam`, icon && `${icon[1]} ${icon[2]} on the map`.toLowerCase()]
    .filter(Boolean)
    .join(', ');
}

export function renderFilterLegendHtml(legend) {
  const rows = (legend || []).map(({ title, hidden, look }) => {
    if (hidden) {
      return `<li><span class="loot-hidden">${escapeHtml(title)}</span><span class="muted">hidden</span></li>`;
    }
    const css = (channels) => channels.map(Number).join(' ');
    const [r, g, b, a] = look.fill.map(Number);
    const style = `--loot-size:${Number(look.size)};color:rgb(${css(look.text)});border-color:rgb(${css(look.border)});background:rgb(${r} ${g} ${b} / ${(a / 255).toFixed(2)})`;
    return `<li><span class="loot-label" style="${style}">${escapeHtml(title)}</span><span class="muted">${escapeHtml(describeAlert(look))}</span></li>`;
  });
  return rows.length ? `<ul class="loot-legend">${rows.join('')}</ul>` : '';
}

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
      ${canInstall ? `<div class="filter-strictness-row">${renderFilterStrictnessHtml('export-filter-strictness')}</div>` : ''}
    </div>
    ${res.output_path ? `<div class="export-block"><div class="field-label">Saved Locally</div><code>${escapeHtml(res.output_path)}</code></div>` : ''}
    ${res.installed_path ? `<div class="export-block"><div class="field-label">Installed to PoE 2 Folder</div><code>${escapeHtml(res.installed_path)}</code></div>` : ''}
    <div class="export-block">
      <div class="field-label">What You Will See in Game</div>
      ${renderFilterLegendHtml(res.legend)}
    </div>
    <details class="export-block">
      <summary class="field-label">Filter Text</summary>
      <textarea class="textarea mono" rows="10" readonly aria-label="Filter text" data-filter-export-text>${escapeHtml(res.filter_text || '')}</textarea>
    </details>
    <div class="modal-footer">
      <button type="button" class="btn btn-sm" data-action="copy-filter-text">Copy .filter</button>
      ${canInstall ? `<button type="button" class="btn btn-sm btn-gold" data-action="install-filter-file">${res.installed_path ? 'Re-Install to PoE 2' : 'Install to PoE 2'}</button>` : ''}
    </div>
  `;
}
