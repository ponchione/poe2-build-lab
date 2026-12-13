use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::character::{CharacterSummary, get_active_character, list_characters, validate_slug};
use crate::config::WorkspacePaths;

use super::api::{AppState, OverviewResponse, compute_overview_sync};
use super::geometry::TreeGeometryResponse;
use super::tree_assets::{OfflineTreeAssets, load_offline_tree_assets};

const MODULE_ORDER: &[&str] = &[
    "core.js",
    "api.js",
    "tree-sprite-spec.js",
    "tree-sprites.js",
    "tree-canvas.js",
    "panels/header.js",
    "panels/stats.js",
    "panels/skills_gear.js",
    "panels/copilot.js",
    "panels/explorer.js",
    "app.js",
];

#[derive(Debug, Clone, Serialize)]
pub struct OfflineBootstrapPayload {
    pub offline: bool,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
    pub geometry: Option<TreeGeometryResponse>,
    pub overview: Option<OverviewResponse>,
    pub geometries: BTreeMap<String, TreeGeometryResponse>,
    pub overviews: BTreeMap<String, OverviewResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_assets: Option<OfflineTreeAssets>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportHtmlReport {
    pub output_path: String,
    pub bytes: usize,
    pub active_slug: Option<String>,
    pub characters_embedded: usize,
}

/// Escape JSON for safe embedding inside an HTML `<script>` element (`</script>` / `<!--` safe).
pub fn escape_json_for_html_script(raw_json: &str) -> String {
    let mut out = String::with_capacity(raw_json.len() + 32);
    for ch in raw_json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escape closing `</script` sequences inside bundled inline JS (case-insensitive).
fn escape_inline_script_closing_tags(js: &str) -> String {
    let mut out = String::with_capacity(js.len());
    let bytes = js.as_bytes();
    let needle = b"</script";
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len()
            && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle)
        {
            out.push_str("<\\/");
            out.push_str(&js[i + 2..i + needle.len()]);
            i += needle.len();
        } else {
            let ch = js[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Escape closing `</style` sequences inside inlined CSS (case-insensitive).
fn escape_inline_style_closing_tags(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let needle = b"</style";
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len()
            && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle)
        {
            out.push_str("\\3c /style");
            i += needle.len();
        } else {
            let ch = css[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Transform an ES module file from `web/` into classic non-module JS by stripping top-level
/// `import ... from '...';` declarations and leading `export ` modifiers.
pub fn strip_es_module_syntax(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_import = false;

    for line in source.lines() {
        let trimmed = line.trim();
        if in_import {
            if trimmed.ends_with("';") || trimmed.ends_with("\";") || trimmed.contains("} from ") {
                in_import = false;
            }
            continue;
        }

        if trimmed.starts_with("import ") {
            if !(trimmed.ends_with("';") || trimmed.ends_with("\";")) {
                in_import = true;
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("export ") {
            out.push_str(rest);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }

    out
}

/// Bundle all `web/` static assets (`styles.css` + topological ES modules + `index.html`) and
/// inject `window.__POE2LAB_BOOTSTRAP__` into a single `file://`-safe self-contained HTML string.
pub fn render_standalone_html(
    paths: &WorkspacePaths,
    bootstrap: &OfflineBootstrapPayload,
) -> Result<String> {
    let web_dir = paths.web_dir();
    let index_path = web_dir.join("index.html");
    let styles_path = web_dir.join("styles.css");

    let index_html = fs::read_to_string(&index_path)
        .with_context(|| format!("failed to read {}", index_path.display()))?;
    let styles_css = fs::read_to_string(&styles_path)
        .with_context(|| format!("failed to read {}", styles_path.display()))?;

    let mut bundled_js = String::from("(function () {\n  'use strict';\n");
    for rel in MODULE_ORDER {
        let mod_path = web_dir.join(rel);
        let mod_src = fs::read_to_string(&mod_path)
            .with_context(|| format!("failed to read frontend module {}", mod_path.display()))?;
        bundled_js.push_str("\n  // --- ");
        bundled_js.push_str(rel);
        bundled_js.push_str(" ---\n");
        bundled_js.push_str(&strip_es_module_syntax(&mod_src));
    }
    bundled_js.push_str("\n})();\n");

    let safe_css = escape_inline_style_closing_tags(&styles_css);
    let safe_js = escape_inline_script_closing_tags(&bundled_js);

    let bootstrap_json =
        serde_json::to_string(bootstrap).context("failed to serialize offline UI bootstrap")?;
    let safe_bootstrap_json = escape_json_for_html_script(&bootstrap_json);

    let style_tag = format!("<style>\n{safe_css}\n</style>");
    let script_tags = format!(
        "<script>window.__POE2LAB_BOOTSTRAP__ = {safe_bootstrap_json};</script>\n    <script>\n{safe_js}\n    </script>"
    );

    let css_needle = r#"<link rel="stylesheet" href="styles.css" />"#;
    if !index_html.contains(css_needle) {
        bail!(
            "{} is missing expected stylesheet link `{css_needle}`",
            index_path.display()
        );
    }
    let js_needle = r#"<script type="module" src="app.js"></script>"#;
    if !index_html.contains(js_needle) {
        bail!(
            "{} is missing expected module script tag `{js_needle}`",
            index_path.display()
        );
    }

    let with_css = index_html.replacen(css_needle, &style_tag, 1);
    let full_html = with_css.replacen(js_needle, &script_tags, 1);

    Ok(full_html)
}

/// Compute offline bootstrap state via `AppState` (evaluating characters with `PobSupervisor`) and
/// write a single self-contained offline `.html` snapshot to `out_path`.
pub fn export_standalone_html(
    state: &AppState,
    out_path: &Path,
    char_override: Option<&str>,
) -> Result<ExportHtmlReport> {
    let characters = list_characters(&state.paths, false)?;

    let active_slug = if let Some(explicit) = char_override.map(str::trim).filter(|s| !s.is_empty())
    {
        let clean = validate_slug(explicit)?;
        if !characters.iter().any(|c| c.slug == clean) {
            bail!("character '{clean}' not found in builds/");
        }
        Some(clean)
    } else if let Some(active) = get_active_character(&state.paths)? {
        Some(active)
    } else {
        characters.first().map(|c| c.slug.clone())
    };

    let mut geometries: BTreeMap<String, Arc<TreeGeometryResponse>> = BTreeMap::new();
    let mut overviews: BTreeMap<String, OverviewResponse> = BTreeMap::new();

    for summary in &characters {
        let asc_str = summary.ascendancy.as_deref().unwrap_or("");
        let geom_key = format!("{}:{asc_str}", summary.class);
        if let std::collections::btree_map::Entry::Vacant(e) = geometries.entry(geom_key) {
            let geom = state.geometry_cache.get_or_build(
                &state.graph,
                &summary.class,
                summary.ascendancy.as_deref(),
            )?;
            e.insert(geom);
        }
        let ov = compute_overview_sync(
            state,
            &summary.slug,
            "planned",
            Some(&summary.current_milestone),
        )
        .map_err(|e| anyhow::anyhow!("failed to build overview for '{}': {:?}", summary.slug, e))?;
        overviews.insert(summary.slug.clone(), ov);
    }

    let geometries: BTreeMap<String, TreeGeometryResponse> = geometries
        .into_iter()
        .map(|(k, v)| (k, (*v).clone()))
        .collect();

    let primary_overview = active_slug
        .as_deref()
        .and_then(|s| overviews.get(s))
        .cloned();
    let primary_geometry = active_slug
        .as_deref()
        .and_then(|s| characters.iter().find(|c| c.slug == s))
        .and_then(|c| {
            let key = format!("{}:{}", c.class, c.ascendancy.as_deref().unwrap_or(""));
            geometries.get(&key).cloned()
        });

    let class_names: Vec<&str> = characters.iter().map(|c| c.class.as_str()).collect();
    let tree_assets = load_offline_tree_assets(&state.paths, &class_names)?;

    let bootstrap = OfflineBootstrapPayload {
        offline: true,
        pob2_rev: state.upstream.pob2_rev.clone(),
        skilltree_rev: state.upstream.skilltree_rev.clone(),
        active_slug: active_slug.clone(),
        characters: characters.clone(),
        geometry: primary_geometry,
        overview: primary_overview,
        geometries,
        overviews,
        tree_assets,
    };

    let html = render_standalone_html(&state.paths, &bootstrap)?;

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    fs::write(out_path, html.as_bytes())
        .with_context(|| format!("failed to write offline HTML {}", out_path.display()))?;

    Ok(ExportHtmlReport {
        output_path: out_path.display().to_string(),
        bytes: html.len(),
        active_slug,
        characters_embedded: characters.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_script_escaping_neutralizes_script_breakout() {
        let raw = r#"{"notes":"hello </script><script>alert(1)</script> <!-- comment -->"}"#;
        let escaped = escape_json_for_html_script(raw);
        assert!(!escaped.contains("</script>"));
        assert!(!escaped.contains("<script>"));
        assert!(!escaped.contains("<!--"));
        let decoded: serde_json::Value = serde_json::from_str(&escaped).expect("valid JSON");
        assert_eq!(
            decoded["notes"].as_str().unwrap(),
            "hello </script><script>alert(1)</script> <!-- comment -->"
        );
    }

    #[test]
    fn inline_script_closing_tag_escaping_is_case_insensitive() {
        let js = r#"const s = "</SCRIPT><ScRiPt>";"#;
        let escaped = escape_inline_script_closing_tags(js);
        assert!(!escaped.to_ascii_lowercase().contains("</script"));
        assert!(escaped.contains("<\\/SCRIPT>"));
    }
}
