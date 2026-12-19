use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::character::{CharacterSummary, get_active_character, list_characters, validate_slug};
use crate::config::WorkspacePaths;

use super::api::{AppState, OverviewResponse, compute_overview_sync};
use super::game_assets_offline::{OfflineGameAssets, load_offline_game_assets};
use super::geometry::TreeGeometryResponse;
use super::tree_assets::{OfflineTreeAssets, load_offline_tree_assets};

const MODULE_ORDER: &[&str] = &[
    "milestones.js",
    "core.js",
    "live_state.js",
    "hot_reload.js",
    "game_assets.js",
    "client_log.js",
    "api.js",
    "companion_api.js",
    "tree-sprite-spec.js",
    "tree-render-passes.js",
    "tree-spatial.js",
    "tree-sprites.js",
    "tree-scene.js",
    "tree-hud.js",
    "tree-canvas.js",
    "panels/act_bar.js",
    "panels/live_dialogs.js",
    "panels/copilot_quests.js",
    "panels/companion_zone.js",
    "panels/header_export.js",
    "panels/header.js",
    "panels/stats.js",
    "panels/item_tooltip.js",
    "panels/gear_paperdoll.js",
    "panels/tree_progression_view.js",
    "panels/tree_progression.js",
    "panels/copilot_insights.js",
    "panels/skills_gear_reports.js",
    "panels/live_skills_controls.js",
    "panels/skill_roadmap_options.js",
    "panels/skill_roadmap.js",
    "panels/skills_gear.js",
    "panels/copilot_death_card.js",
    "panels/copilot.js",
    "panels/explorer.js",
    "panels/companion_hud_controls.js",
    "panels/companion_view.js",
    "panels/companion_bar.js",
    "app_chrome.js",
    "app.js",
];

#[derive(Debug, Clone, Serialize)]
pub struct OfflineBootstrapPayload {
    pub offline: bool,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
    pub geometries: BTreeMap<String, TreeGeometryResponse>,
    pub overviews: BTreeMap<String, OverviewResponse>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overviews_by_milestone: BTreeMap<String, BTreeMap<String, OverviewResponse>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_assets: Option<OfflineTreeAssets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_assets: Option<OfflineGameAssets>,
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
    let bytes = raw_json.as_bytes();
    let mut out = String::with_capacity(raw_json.len() + 32);
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        let replacement = match bytes[i] {
            b'<' => Some(("\\u003c", 1)),
            b'>' => Some(("\\u003e", 1)),
            b'&' => Some(("\\u0026", 1)),
            0xE2 if i + 2 < bytes.len() && bytes[i + 1] == 0x80 => match bytes[i + 2] {
                0xA8 => Some(("\\u2028", 3)),
                0xA9 => Some(("\\u2029", 3)),
                _ => None,
            },
            _ => None,
        };
        if let Some((esc, width)) = replacement {
            out.push_str(&raw_json[last..i]);
            out.push_str(esc);
            i += width;
            last = i;
        } else {
            i += 1;
        }
    }
    if last == 0 {
        return raw_json.to_string();
    }
    out.push_str(&raw_json[last..]);
    out
}

/// Escape closing `</script` sequences inside bundled inline JS (case-insensitive).
fn escape_inline_script_closing_tags(js: &str) -> String {
    let bytes = js.as_bytes();
    let needle = b"</script";
    let mut out = String::with_capacity(js.len());
    let mut last = 0;
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i] == b'<' && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            out.push_str(&js[last..i]);
            out.push_str("<\\/");
            out.push_str(&js[i + 2..i + needle.len()]);
            i += needle.len();
            last = i;
        } else {
            i += 1;
        }
    }
    if last == 0 {
        return js.to_string();
    }
    out.push_str(&js[last..]);
    out
}

/// Escape closing `</style` sequences inside inlined CSS (case-insensitive).
fn escape_inline_style_closing_tags(css: &str) -> String {
    let bytes = css.as_bytes();
    let needle = b"</style";
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i] == b'<' && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            out.push_str(&css[last..i]);
            out.push_str("\\3c /style");
            i += needle.len();
            last = i;
        } else {
            i += 1;
        }
    }
    if last == 0 {
        return css.to_string();
    }
    out.push_str(&css[last..]);
    out
}

fn strip_modulepreload_links(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    for line in html.split_inclusive('\n') {
        if line.contains(r#"rel="modulepreload""#) || line.contains("rel='modulepreload'") {
            continue;
        }
        out.push_str(line);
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

    let index_html = strip_modulepreload_links(&index_html);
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

    let res = state.resources();
    let mut geometries: BTreeMap<String, Arc<TreeGeometryResponse>> = BTreeMap::new();
    let mut overviews: BTreeMap<String, OverviewResponse> = BTreeMap::new();
    let mut overviews_by_milestone: BTreeMap<String, BTreeMap<String, OverviewResponse>> =
        BTreeMap::new();

    for summary in &characters {
        let asc_str = summary.ascendancy.as_deref().unwrap_or("");
        let geom_key = format!("{}:{asc_str}", summary.class);
        if let std::collections::btree_map::Entry::Vacant(e) = geometries.entry(geom_key) {
            let geom = res.geometry_cache.get_or_build(
                &res.graph,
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
        let mut by_ms = BTreeMap::new();
        let staged_names: Vec<String> = ov
            .staged_milestones
            .iter()
            .map(|m| m.milestone.clone())
            .collect();
        by_ms.insert(ov.milestone.clone(), ov.clone());
        for ms_name in staged_names {
            if by_ms.contains_key(&ms_name) {
                continue;
            }
            if let Ok(stage_ov) =
                compute_overview_sync(state, &summary.slug, "planned", Some(&ms_name))
            {
                by_ms.insert(ms_name, stage_ov);
            }
        }
        overviews.insert(summary.slug.clone(), ov);
        overviews_by_milestone.insert(summary.slug.clone(), by_ms);
    }

    let geometries: BTreeMap<String, TreeGeometryResponse> = geometries
        .into_iter()
        .map(|(k, v)| (k, (*v).clone()))
        .collect();

    let class_names: Vec<&str> = characters.iter().map(|c| c.class.as_str()).collect();
    let tree_assets = load_offline_tree_assets(&state.paths, &class_names)?;
    let game_assets = load_offline_game_assets(&state.paths, &overviews, &overviews_by_milestone)?;

    let bootstrap = OfflineBootstrapPayload {
        offline: true,
        pob2_rev: res.upstream.pob2_rev.clone(),
        skilltree_rev: res.upstream.skilltree_rev.clone(),
        active_slug: active_slug.clone(),
        characters: characters.clone(),
        geometries,
        overviews,
        overviews_by_milestone,
        tree_assets,
        game_assets,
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
    fn json_script_escaping_neutralizes_script_breakout_and_separators() {
        let raw = "{\"notes\":\"caf\u{00e9} </script><script>alert(1)</script> <!-- a&b -->\u{2028}x\u{2029}\"}";
        let escaped = escape_json_for_html_script(raw);
        assert!(!escaped.contains("</script>"));
        assert!(!escaped.contains("<script>"));
        assert!(!escaped.contains("<!--"));
        assert!(escaped.contains("\\u0026"));
        assert!(escaped.contains("\\u2028"));
        assert!(escaped.contains("\\u2029"));
        let decoded: serde_json::Value = serde_json::from_str(&escaped).expect("valid JSON");
        assert_eq!(
            decoded["notes"].as_str().unwrap(),
            "caf\u{00e9} </script><script>alert(1)</script> <!-- a&b -->\u{2028}x\u{2029}"
        );
    }

    #[test]
    fn inline_script_and_style_closing_tag_escaping_is_case_insensitive() {
        let js = r#"const s = "</SCRIPT><ScRiPt>café</script>";"#;
        let escaped = escape_inline_script_closing_tags(js);
        assert!(!escaped.to_ascii_lowercase().contains("</script"));
        assert!(escaped.contains("<\\/SCRIPT>"));
        assert!(escaped.contains("café<\\/script>"));

        let css = "body::after { content: '</StYlE>'; }";
        let escaped_css = escape_inline_style_closing_tags(css);
        assert!(!escaped_css.to_ascii_lowercase().contains("</style"));
        assert!(escaped_css.contains("\\3c /style"));
    }

    #[test]
    fn modulepreload_links_are_stripped_and_compact_manifest_drops_unused_fields() {
        let html = "<head>\n  <link rel=\"icon\" href=\"data:,\" />\n  <link rel=\"modulepreload\" href=\"app.js\" />\n  <link rel=\"stylesheet\" href=\"styles.css\" />\n</head>\n";
        let stripped = strip_modulepreload_links(html);
        assert!(!stripped.contains("modulepreload"));
        assert!(stripped.contains(r#"rel="icon""#));
        assert!(stripped.contains(r#"rel="stylesheet""#));

        let raw_manifest = br#"{
            "frames": {
                "frame:Keystone": {
                    "frame": {"x": 1, "y": 2, "w": 64, "h": 64},
                    "rotated": false,
                    "trimmed": true,
                    "spriteSourceSize": {"x": 0, "y": 0, "w": 64, "h": 64},
                    "sourceSize": {"w": 64, "h": 64}
                }
            },
            "meta": {"image": "frame.webp"}
        }"#;
        let compact =
            super::super::tree_assets::compact_atlas_manifest(raw_manifest).expect("compact");
        assert!(compact.get("meta").is_none());
        assert!(compact["frames"]["frame:Keystone"].get("rotated").is_none());
        assert_eq!(compact["frames"]["frame:Keystone"]["frame"]["w"], 64);
    }
}
