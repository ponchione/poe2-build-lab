use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ItemSpec, buildspec_to_xml};
use crate::db::IndexDb;
use crate::pob::{EvalOutput, PobSupervisor};
use crate::tree::PassiveGraph;

use super::output_keys::OutputKeyRegistry;
use super::pass4_survivability::{Pass4SurvivabilityReport, run_pass4_survivability};
use super::pass5_resources::{
    Pass5ResourcesReport, active_weapon_sets_for_spec, primary_skill_group_for_ws,
    run_pass5_resources,
};
use super::profiles::{
    GuardrailProfile, MilestoneProfile, StarterGearMilestoneTemplate, StarterGearProfileFile,
};
use super::types::{
    AuditFinding, EvalMetricsSummary, FindingSeverity, parse_charm_slot_index,
    parse_raw_item_header,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedStarterItem {
    pub key: String,
    pub slot: Option<String>,
    pub kind: String,
    pub base_name: String,
    pub kept_build_enabler: bool,
    #[serde(default)]
    pub mod_ids: Vec<String>,
    #[serde(default)]
    pub mod_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pass3StarterGearReport {
    pub passed: bool,
    pub milestone: String,
    pub item_level: u32,
    pub affix_count: usize,
    pub tier_offset_from_top: usize,
    pub roll_fraction: f64,
    pub build_enablers_declared: usize,
    #[serde(default)]
    pub kept_build_enabler: Option<String>,
    #[serde(default)]
    pub generated_items: Vec<GeneratedStarterItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<EvalMetricsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub survivability: Option<Pass4SurvivabilityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Pass5ResourcesReport>,
    #[serde(default)]
    pub findings: Vec<AuditFinding>,
}

#[derive(Debug, Clone)]
struct DbBaseEntry {
    name: String,
    item_type: String,
    sub_type: Option<String>,
    req_level: u32,
    hidden: bool,
    tags: BTreeSet<String>,
    implicit_lines: Vec<String>,
    unparsed_implicit_count: usize,
}

#[derive(Debug, Clone)]
struct DbModEntry {
    id: String,
    mod_type: String,
    level: u32,
    weight_key: Vec<String>,
    weight_val: Vec<i64>,
    lines: Vec<String>,
}

impl DbModEntry {
    /// Mirrors PoB2 `ItemClass:GetModSpawnWeight` (`Classes/Item.lua:1990`): first matching tag
    /// in `weight_key` that appears in `base_tags` determines the spawn weight.
    fn spawn_weight(&self, base_tags: &BTreeSet<String>) -> i64 {
        for (key, &val) in self.weight_key.iter().zip(self.weight_val.iter()) {
            if base_tags.contains(key) {
                return val;
            }
        }
        0
    }
}

/// Deterministic starter-gear generation result (exposed for tests and M5).
#[derive(Debug, Clone)]
pub struct GeneratedStarterBuild {
    pub starter_spec: BuildSpec,
    pub generated_items: Vec<GeneratedStarterItem>,
    pub kept_build_enabler: Option<String>,
    pub build_enablers_declared: usize,
    pub findings: Vec<AuditFinding>,
}

/// Deterministically generates a starter-gear `BuildSpec` for `milestone` using
/// `profiles/starter_gear.toml` + `data/poe2.db` (`Data/ModItem.lua` & `Data/Bases/*.lua`).
pub fn generate_starter_build(
    headline_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    db: &IndexDb,
) -> Result<GeneratedStarterBuild> {
    let template = starter_profiles.for_milestone(&milestone.name)?;
    let mut findings: Vec<AuditFinding> = Vec::new();

    // 1. Validate `build_enabler` unique items (<= max_build_enabler_uniques, exists in DB, 100% parsed).
    let enabler_indices: Vec<usize> = headline_spec
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.build_enabler)
        .map(|(idx, _)| idx)
        .collect();
    let build_enablers_declared = enabler_indices.len();

    if build_enablers_declared > guardrail_profile.starter_gear.max_build_enabler_uniques {
        findings.push(AuditFinding::error(
            3,
            "TOO_MANY_BUILD_ENABLER_UNIQUES",
            format!(
                "spec tags {} items as build_enabler, exceeding maximum of {}",
                build_enablers_declared, guardrail_profile.starter_gear.max_build_enabler_uniques
            ),
        ));
    }

    let mut valid_enabler_idx: Option<usize> = None;
    let mut kept_build_enabler: Option<String> = None;
    for &idx in enabler_indices
        .iter()
        .take(guardrail_profile.starter_gear.max_build_enabler_uniques)
    {
        let item = &headline_spec.items[idx];
        match verify_build_enabler_unique(item, db)? {
            Ok(unique_name) => {
                valid_enabler_idx = Some(idx);
                kept_build_enabler = Some(unique_name);
            }
            Err((code, msg)) => {
                findings.push(AuditFinding::error(3, code, msg));
            }
        }
    }

    // 2. Load base catalog & full-coverage Item mod pool from `data/poe2.db`.
    let bases = load_bases_from_db(db)?;
    let mods_by_group = load_full_coverage_item_mods_from_db(db)?;

    // 3. Build deterministic starter item list.
    let socketed_jewel_keys: BTreeSet<&str> = headline_spec
        .tree
        .jewels
        .values()
        .map(String::as_str)
        .collect();

    let mut starter_spec = headline_spec.clone();
    starter_spec.runes.clear();
    starter_spec.items.clear();

    let mut generated_items: Vec<GeneratedStarterItem> = Vec::new();
    let mut kept_charms = 0usize;
    let mut equip_slot_counter = 0usize;
    let mut kept_verbatim_items: Vec<&ItemSpec> = Vec::new();

    for (idx, item) in headline_spec.items.iter().enumerate() {
        // Keep the single verified build_enabler unique verbatim.
        if valid_enabler_idx == Some(idx) {
            let (_r, title, base) = parse_raw_item_header(&item.raw);
            starter_spec.items.push(item.clone());
            kept_verbatim_items.push(item);
            generated_items.push(GeneratedStarterItem {
                key: item.key.clone(),
                slot: item.slot.clone(),
                kind: "build_enabler_unique".to_string(),
                base_name: title.or(base).unwrap_or_else(|| item.key.clone()),
                kept_build_enabler: true,
                mod_ids: Vec::new(),
                mod_lines: Vec::new(),
            });
            continue;
        }

        // Socketed passive-tree jewels -> fixed benchmark rare jewel from starter_gear.toml.
        if socketed_jewel_keys.contains(item.key.as_str()) {
            let (_r, _title, base) = parse_raw_item_header(&item.raw);
            let jewel_base = base.as_deref().unwrap_or("Ruby");
            let bench = starter_profiles
                .benchmark_jewel_for_base(jewel_base)
                .ok_or_else(|| {
                    anyhow::anyhow!("starter_gear.toml has no benchmark jewel for '{jewel_base}'")
                })?;
            let mut new_item = item.clone();
            new_item.raw = bench.raw.trim().to_string();
            new_item.variant = None;
            new_item.variant_alts.clear();
            new_item.build_enabler = false;
            starter_spec.items.push(new_item);
            generated_items.push(GeneratedStarterItem {
                key: item.key.clone(),
                slot: item.slot.clone(),
                kind: "benchmark_jewel".to_string(),
                base_name: bench.base_name.clone(),
                kept_build_enabler: false,
                mod_ids: bench.mod_ids.clone(),
                mod_lines: bench
                    .raw
                    .lines()
                    .skip(4)
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToString::to_string)
                    .collect(),
            });
            continue;
        }

        let Some(slot) = item.slot.as_deref().filter(|s| !s.is_empty()) else {
            // Unequipped non-jewel item: omit in starter spec.
            continue;
        };

        // Flasks: normalize to baseline `Rarity: NORMAL` flask.
        if slot.trim().to_ascii_lowercase().starts_with("flask ") {
            let (rarity, _title, base) = parse_raw_item_header(&item.raw);
            let base_name = resolve_special_base_entry(base.as_deref(), "Flask", &bases)
                .map(|b| b.name.clone())
                .or(base)
                .unwrap_or_else(|| "Ultimate Life Flask".to_string());
            let mut new_item = item.clone();
            new_item.build_enabler = false;
            new_item.variant = None;
            new_item.variant_alts.clear();
            if rarity != "NORMAL" {
                new_item.active = false;
            } else {
                kept_verbatim_items.push(item);
            }
            new_item.raw = format!(
                "Rarity: NORMAL\n{base_name}\nQuality: {}",
                template.quality
            );
            starter_spec.items.push(new_item);
            generated_items.push(GeneratedStarterItem {
                key: item.key.clone(),
                slot: Some(slot.to_string()),
                kind: "flask".to_string(),
                base_name,
                kept_build_enabler: false,
                mod_ids: Vec::new(),
                mod_lines: Vec::new(),
            });
            continue;
        }

        // Charms: normalize non-enabler charms (including Unique/Magic) to `Rarity: NORMAL`
        // up to milestone `max_charms`.
        if parse_charm_slot_index(slot).is_some()
            || slot.trim().to_ascii_lowercase().contains("charm")
        {
            if kept_charms >= template.max_charms {
                continue;
            }
            kept_charms += 1;
            let (rarity, _title, base) = parse_raw_item_header(&item.raw);
            let resolved_base = resolve_special_base_entry(base.as_deref(), "Charm", &bases);
            let base_name = resolved_base
                .map(|b| b.name.clone())
                .or(base)
                .unwrap_or_else(|| "Thawing Charm".to_string());
            let implicits: Vec<String> = resolved_base
                .map(|b| {
                    b.implicit_lines
                        .iter()
                        .filter(|l| !l.contains("{variant:"))
                        .map(|l| roll_mod_line(l, template.roll_fraction))
                        .collect()
                })
                .unwrap_or_default();

            let mut raw = format!("Rarity: NORMAL\n{base_name}\n");
            if !implicits.is_empty() {
                raw.push_str(&format!("Implicits: {}\n", implicits.len()));
                for imp in &implicits {
                    raw.push_str(imp);
                    raw.push('\n');
                }
            } else {
                raw.push_str("Implicits: 0\n");
            }

            let mut new_item = item.clone();
            new_item.build_enabler = false;
            new_item.variant = None;
            new_item.variant_alts.clear();
            if rarity != "NORMAL" {
                new_item.active = false;
            } else {
                kept_verbatim_items.push(item);
            }
            new_item.raw = raw;
            starter_spec.items.push(new_item);
            generated_items.push(GeneratedStarterItem {
                key: item.key.clone(),
                slot: Some(slot.to_string()),
                kind: "charm".to_string(),
                base_name,
                kept_build_enabler: false,
                mod_ids: Vec::new(),
                mod_lines: Vec::new(),
            });
            continue;
        }

        // Standard equipment slot -> deterministic rare from `data/poe2.db`.
        let slot_idx = equip_slot_counter;
        equip_slot_counter += 1;

        let chosen_base = select_starter_base(item, slot, template.item_level, &bases)?;
        let (raw_text, mod_ids, mod_lines) = craft_deterministic_rare(
            slot,
            slot_idx,
            &chosen_base,
            headline_spec,
            template,
            starter_profiles,
            &mods_by_group,
        );

        let new_item = ItemSpec {
            key: item.key.clone(),
            slot: Some(slot.to_string()),
            raw: raw_text,
            active: false,
            note: Some(format!(
                "Deterministic starter rare (milestone={}, ilvl={}, affixes={}, tier_offset={})",
                milestone.name,
                template.item_level,
                mod_ids.len(),
                template.tier_offset_from_top
            )),
            variant: None,
            variant_alts: Vec::new(),
            build_enabler: false,
        };
        starter_spec.items.push(new_item);

        generated_items.push(GeneratedStarterItem {
            key: item.key.clone(),
            slot: Some(slot.to_string()),
            kind: "starter_rare".to_string(),
            base_name: chosen_base.name.clone(),
            kept_build_enabler: false,
            mod_ids,
            mod_lines,
        });
    }

    // Drop uptime claims whose source was a replaced target item (non-enabler, replaced jewel,
    // normalized Unique/Magic flask or charm, or omitted charm beyond `max_charms`) and strip
    // their config vars from `starter_spec.config` so conditional target buffs never leak into
    // starter-gear evaluation.
    let enabler_jewel_slots: Vec<String> = valid_enabler_idx
        .map(|i| {
            let key = &headline_spec.items[i].key;
            headline_spec
                .tree
                .jewels
                .iter()
                .filter(|(_, jk)| jk.as_str() == key)
                .map(|(nid, _)| format!("Jewel {nid}"))
                .collect()
        })
        .unwrap_or_default();

    let mut retained_claims = Vec::with_capacity(starter_spec.uptime_claims.len());
    let mut dropped_claim_vars: BTreeSet<String> = BTreeSet::new();
    let mut retained_claim_vars: BTreeSet<String> = BTreeSet::new();

    for claim in starter_spec.uptime_claims {
        let kind = claim.source.kind.trim().to_ascii_lowercase();
        let keep = if matches!(
            kind.as_str(),
            "item" | "unique" | "flask" | "charm" | "jewel"
        ) {
            kept_build_enabler
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&claim.source.id))
                || enabler_jewel_slots
                    .iter()
                    .any(|js| js.eq_ignore_ascii_case(&claim.source.id))
                || kept_verbatim_items
                    .iter()
                    .any(|it| item_matches_claim_target(it, &claim.source.id))
        } else {
            true
        };
        if keep {
            retained_claim_vars.insert(claim.var.clone());
            retained_claims.push(claim);
        } else {
            dropped_claim_vars.insert(claim.var.clone());
        }
    }
    starter_spec.uptime_claims = retained_claims;
    for var in dropped_claim_vars {
        if !retained_claim_vars.contains(&var) {
            starter_spec.config.remove(&var);
        }
    }

    Ok(GeneratedStarterBuild {
        starter_spec,
        generated_items,
        kept_build_enabler,
        build_enablers_declared,
        findings,
    })
}

/// Pass 3 — Starter-gear gate (§6.6).
///
/// Generates deterministic milestone starter rares from `profiles/starter_gear.toml` +
/// `data/poe2.db`, loads them into PoB2 via Tier C `load`, verifies 0 unparsed lines on generated
/// items / kept build_enabler, and checks starter survivability (Pass 4) & resources (Pass 5).
#[allow(clippy::too_many_arguments)]
pub fn run_pass3_starter_gear(
    headline_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    graph: &PassiveGraph,
    db: &IndexDb,
    sup: &mut PobSupervisor,
) -> Result<Pass3StarterGearReport> {
    let template = starter_profiles.for_milestone(&milestone.name)?;
    let generated =
        generate_starter_build(headline_spec, milestone, profile, starter_profiles, db)?;
    let mut findings = generated.findings;

    let ctx = milestone.to_milestone_context();
    let starter_xml = buildspec_to_xml(&generated.starter_spec, &ctx)
        .context("failed to render deterministic starter-gear XML")?;

    let load_res = match sup.load_xml(&starter_xml) {
        Ok(r) => r,
        Err(err) => {
            findings.push(AuditFinding::error(
                3,
                "STARTER_GEAR_LOAD_FAILED",
                format!("starter-gear build failed to load cleanly in PoB2: {err}"),
            ));
            return Ok(Pass3StarterGearReport {
                passed: false,
                milestone: milestone.name.clone(),
                item_level: template.item_level,
                affix_count: template.affix_count,
                tier_offset_from_top: template.tier_offset_from_top,
                roll_fraction: template.roll_fraction,
                build_enablers_declared: generated.build_enablers_declared,
                kept_build_enabler: generated.kept_build_enabler,
                generated_items: generated.generated_items,
                metrics: None,
                survivability: None,
                resources: None,
                findings,
            });
        }
    };

    // Check runtime coverage of kept build_enabler unique & generated starter rares.
    let enabler_starter_entry = generated
        .starter_spec
        .items
        .iter()
        .enumerate()
        .find(|(_, it)| it.build_enabler);
    let enabler_xml_id: Option<u32> = enabler_starter_entry.map(|(idx, _)| (idx + 1) as u32);
    let enabler_slot: Option<&str> = enabler_starter_entry.and_then(|(_, it)| it.slot.as_deref());
    let enabler_jewel_slots: Vec<String> = enabler_starter_entry
        .map(|(_, it)| {
            generated
                .starter_spec
                .tree
                .jewels
                .iter()
                .filter(|(_, k)| k.as_str() == it.key)
                .map(|(nid, _)| format!("Jewel {nid}"))
                .collect()
        })
        .unwrap_or_default();
    let enabler_title: Option<String> = enabler_starter_entry
        .and_then(|(_, it)| parse_raw_item_header(&it.raw).1)
        .or_else(|| generated.kept_build_enabler.clone());

    for ic in &load_res.applied_state.coverage.items {
        let is_enabler = enabler_xml_id.is_some_and(|id| ic.item_id == Some(id))
            || enabler_slot.is_some_and(|s| ic.slot.eq_ignore_ascii_case(s))
            || enabler_jewel_slots
                .iter()
                .any(|js| ic.slot.eq_ignore_ascii_case(js))
            || enabler_title
                .as_deref()
                .is_some_and(|title| coverage_name_matches_title(&ic.name, title))
            || generated
                .kept_build_enabler
                .as_deref()
                .is_some_and(|u| coverage_name_matches_title(&ic.name, u));
        if is_enabler {
            findings.push(AuditFinding::error(
                3,
                "UNPARSED_BUILD_ENABLER_UNIQUE",
                format!(
                    "build_enabler unique '{}' has unparsed/partial lines at runtime in PoB2: unparsed={:?}, partial={:?}",
                    ic.name, ic.unparsed_lines, ic.partial_lines
                ),
            ));
            continue;
        }
        let is_charm = parse_charm_slot_index(&ic.slot).is_some()
            || ic.slot.to_ascii_lowercase().contains("charm");
        if is_charm {
            continue;
        }
        findings.push(AuditFinding::warning(
            3,
            "STARTER_ITEM_UNPARSED_LINE",
            format!(
                "generated starter item '{}' [{}] had unparsed/partial lines: unparsed={:?}, partial={:?}",
                ic.name, ic.slot, ic.unparsed_lines, ic.partial_lines
            ),
        ));
    }

    // Evaluate all used weapon sets in starter gear.
    let used_ws = active_weapon_sets_for_spec(&generated.starter_spec);
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    for &ws in &used_ws {
        let main_group = primary_skill_group_for_ws(&generated.starter_spec, ws);
        let eval_out = sup
            .eval(Some(ws), Some(main_group))
            .with_context(|| format!("starter-gear PoB2 eval failed on weapon set {ws}"))?;
        ws_evals.insert(ws, eval_out);
    }

    let primary_ws = if ws_evals.contains_key(&generated.starter_spec.character.weapon_set) {
        generated.starter_spec.character.weapon_set
    } else {
        used_ws[0]
    };
    let primary_eval = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated");

    let metrics = EvalMetricsSummary::extract(keys, primary_eval)
        .map_err(|e| anyhow::anyhow!("Pass 3 output key check failed: {e}"))?;

    // Run Pass 4 survivability & Pass 5 resource checks on starter gear.
    let floors = profile.survivability_for_milestone(&milestone.name)?;
    let starter_surv = run_pass4_survivability(
        &generated.starter_spec,
        floors,
        keys,
        primary_eval,
        graph,
        db,
    )?;
    let starter_res = run_pass5_resources(
        &generated.starter_spec,
        profile,
        keys,
        &ws_evals,
    )?;

    if profile.starter_gear.enforce_survivability_floors && !starter_surv.passed {
        let err_codes: Vec<&str> = starter_surv
            .findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .map(|f| f.code.as_str())
            .collect();
        findings.push(AuditFinding::error(
            3,
            "STARTER_GEAR_SURVIVABILITY_FAILED",
            format!(
                "starter-gear build failed '{}' survivability floors (codes: {:?})",
                milestone.name, err_codes
            ),
        ));
    }

    if profile.starter_gear.enforce_resource_checks && !starter_res.passed {
        let err_codes: Vec<&str> = starter_res
            .findings
            .iter()
            .filter(|f| f.severity == FindingSeverity::Error)
            .map(|f| f.code.as_str())
            .collect();
        findings.push(AuditFinding::error(
            3,
            "STARTER_GEAR_RESOURCES_FAILED",
            format!(
                "starter-gear build failed '{}' resource/weapon-set checks (codes: {:?})",
                milestone.name, err_codes
            ),
        ));
    }

    let passed = findings
        .iter()
        .all(|f| f.severity != FindingSeverity::Error);

    Ok(Pass3StarterGearReport {
        passed,
        milestone: milestone.name.clone(),
        item_level: template.item_level,
        affix_count: template.affix_count,
        tier_offset_from_top: template.tier_offset_from_top,
        roll_fraction: template.roll_fraction,
        build_enablers_declared: generated.build_enablers_declared,
        kept_build_enabler: generated.kept_build_enabler,
        generated_items: generated.generated_items,
        metrics: Some(metrics),
        survivability: Some(starter_surv),
        resources: Some(starter_res),
        findings,
    })
}

fn verify_build_enabler_unique(
    item: &ItemSpec,
    db: &IndexDb,
) -> Result<std::result::Result<String, (&'static str, String)>> {
    let (rarity, title, base) = parse_raw_item_header(&item.raw);
    if rarity != "UNIQUE" {
        return Ok(Err((
            "BUILD_ENABLER_NOT_UNIQUE",
            format!(
                "item '{}' is tagged build_enabler but has rarity '{}' (expected UNIQUE)",
                item.key, rarity
            ),
        )));
    }
    let Some(unique_name) = title.or(base) else {
        return Ok(Err((
            "UNKNOWN_BUILD_ENABLER_UNIQUE",
            format!(
                "item '{}' tagged build_enabler has no parseable unique name",
                item.key
            ),
        )));
    };

    let mut stmt = db.connection().prepare(
        "SELECT id, name, scope FROM entities WHERE kind = 'unique' AND LOWER(name) = LOWER(?1) LIMIT 1",
    )?;
    let mut rows = stmt.query_map([&unique_name], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let Some(row_res) = rows.next() else {
        return Ok(Err((
            "UNKNOWN_BUILD_ENABLER_UNIQUE",
            format!(
                "build_enabler unique '{}' ('{}') does not exist in data/poe2.db (upstream or overlay)",
                unique_name, item.key
            ),
        )));
    };
    let (uid, uname, uscope) = row_res?;

    let cov = db.entity_coverage("unique", &uid, &uscope)?;
    let bad_lines: Vec<String> = cov
        .into_iter()
        .filter(|c| c.status != "full")
        .map(|c| format!("[{}] {}", c.status, c.line))
        .collect();
    if !bad_lines.is_empty() {
        return Ok(Err((
            "UNPARSED_BUILD_ENABLER_UNIQUE",
            format!(
                "build_enabler unique '{}' is not fully parsed in PoB2: {}",
                uname,
                bad_lines.join("; ")
            ),
        )));
    }

    Ok(Ok(uname))
}

fn load_bases_from_db(db: &IndexDb) -> Result<Vec<DbBaseEntry>> {
    let mut stmt = db
        .connection()
        .prepare("SELECT name, json FROM entities WHERE kind = 'base' ORDER BY name")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (name, json_str) = row?;
        let val: serde_json::Value = serde_json::from_str(&json_str)?;
        let item_type = val
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let sub_type = val
            .get("sub_type")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        let req_level = val
            .get("req")
            .and_then(|r| r.get("level"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let hidden = val
            .get("hidden")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let tags: BTreeSet<String> = val
            .get("tags")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let implicit_lines: Vec<String> = val
            .get("implicit_lines")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let unparsed_implicit_count = val
            .get("coverage_lines")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|c| c.get("status").and_then(serde_json::Value::as_str) != Some("full"))
                    .count()
            })
            .unwrap_or(0);
        out.push(DbBaseEntry {
            name,
            item_type,
            sub_type,
            req_level,
            hidden,
            tags,
            implicit_lines,
            unparsed_implicit_count,
        });
    }
    Ok(out)
}

fn load_full_coverage_item_mods_from_db(
    db: &IndexDb,
) -> Result<BTreeMap<String, Vec<DbModEntry>>> {
    let mut stmt = db.connection().prepare(
        "SELECT id, json FROM entities WHERE kind = 'mod' AND scope = 'Item' ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out: BTreeMap<String, Vec<DbModEntry>> = BTreeMap::new();
    for row in rows {
        let (id, json_str) = row?;
        let val: serde_json::Value = serde_json::from_str(&json_str)?;
        let Some(group) = val.get("group").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let cov = val
            .get("coverage_lines")
            .and_then(serde_json::Value::as_array);
        let all_full = cov.is_some_and(|arr| {
            !arr.is_empty()
                && arr.iter().all(|c| {
                    c.get("status")
                        .and_then(serde_json::Value::as_str)
                        == Some("full")
                })
        });
        if !all_full {
            continue;
        }
        let weight_key: Vec<String> = val
            .get("weight_key")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let weight_val: Vec<i64> = val
            .get("weight_val")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_i64)
                    .collect()
            })
            .unwrap_or_default();
        if !weight_val.iter().any(|&v| v > 0) {
            continue;
        }
        let lines: Vec<String> = val
            .get("lines")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if lines.is_empty() {
            continue;
        }
        let mod_type = val
            .get("mod_type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Prefix")
            .to_string();
        let level = val
            .get("level")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1) as u32;

        out.entry(group.to_string()).or_default().push(DbModEntry {
            id,
            mod_type,
            level,
            weight_key,
            weight_val,
            lines,
        });
    }
    Ok(out)
}

fn is_selectable_base(b: &DbBaseEntry) -> bool {
    !b.hidden
        && !b.tags.contains("not_for_sale")
        && !b.tags.contains("demigods")
        && !b.tags.contains("runeforged")
        && !b.implicit_lines.iter().any(|l| l.contains("{variant:"))
}

fn is_clean_base(b: &DbBaseEntry) -> bool {
    is_selectable_base(b) && b.unparsed_implicit_count == 0
}

fn item_matches_claim_target(item: &ItemSpec, target: &str) -> bool {
    let (_rarity, title, base) = parse_raw_item_header(&item.raw);
    item.key.eq_ignore_ascii_case(target)
        || item
            .slot
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(target))
        || title
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(target))
        || base
            .as_deref()
            .is_some_and(|b| b.eq_ignore_ascii_case(target))
}

fn coverage_name_matches_title(ic_name: &str, title: &str) -> bool {
    let ic_trimmed = ic_name.trim();
    let title_trimmed = title.trim();
    if ic_trimmed.is_empty() || title_trimmed.is_empty() {
        return false;
    }
    if ic_trimmed.eq_ignore_ascii_case(title_trimmed) {
        return true;
    }
    // PoB2 `Classes/Item.lua:1453` sets `self.name = self.title .. ", " .. self.baseName`.
    if let Some((ic_title, _base)) = ic_trimmed.rsplit_once(',')
        && ic_title.trim().eq_ignore_ascii_case(title_trimmed)
    {
        return true;
    }
    false
}

fn contains_word_bounded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let right_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = idx + needle.len().max(1);
    }
    false
}

fn resolve_special_base_entry<'a>(
    raw_base: Option<&str>,
    item_type: &str,
    bases: &'a [DbBaseEntry],
) -> Option<&'a DbBaseEntry> {
    let bn = raw_base?.trim();
    if bn.is_empty() {
        return None;
    }
    let candidates = || {
        bases
            .iter()
            .filter(|b| !b.hidden && !b.tags.contains("not_for_sale") && b.item_type == item_type)
    };
    if let Some(exact) = candidates().find(|b| b.name.eq_ignore_ascii_case(bn)) {
        return Some(exact);
    }
    let lower = bn.to_ascii_lowercase();
    candidates()
        .filter(|b| contains_word_bounded(&lower, &b.name.to_ascii_lowercase()))
        .max_by(|a, b| a.name.len().cmp(&b.name.len()).then_with(|| b.name.cmp(&a.name)))
}

fn select_starter_base(
    orig_item: &ItemSpec,
    slot: &str,
    item_level: u32,
    bases: &[DbBaseEntry],
) -> Result<DbBaseEntry> {
    let (_rarity, _title, orig_base_name) = parse_raw_item_header(&orig_item.raw);
    let orig_base = orig_base_name.as_deref().and_then(|bn| {
        bases
            .iter()
            .find(|b| !b.hidden && !b.tags.contains("not_for_sale") && b.name.eq_ignore_ascii_case(bn))
            .or_else(|| bases.iter().find(|b| b.name.eq_ignore_ascii_case(bn)))
    });

    let target_type = orig_base
        .map(|b| b.item_type.as_str())
        .unwrap_or_else(|| default_base_type_for_slot(slot));
    let target_sub = orig_base.and_then(|b| b.sub_type.as_deref());

    let has_clean_same_sub = bases.iter().any(|b| {
        is_clean_base(b)
            && b.item_type == target_type
            && b.sub_type.as_deref() == target_sub
            && b.req_level <= item_level
    });

    // Preserve the exact base when it is selectable and within the milestone item level
    // (preserves archetype-defining implicits like Solar Amulet, Amethyst Ring, Heavy Belt,
    // Invoking Belt, Striking Spear, etc.). Reject unparsed orig_base whenever a clean base of
    // the same `(type, sub_type)` exists within `item_level`, while preserving types like
    // Spears where every base carries an unparsed implicit skill (`Grants Skill: Spear Throw`).
    if let Some(ob) = orig_base
        && is_selectable_base(ob)
        && ob.req_level <= item_level
        && (ob.unparsed_implicit_count == 0 || !has_clean_same_sub)
    {
        return Ok(ob.clone());
    }

    // 1. Clean base matching exact (type, sub_type) with req_level <= item_level, picking highest req_level.
    if let Some(b) = bases
        .iter()
        .filter(|b| is_clean_base(b))
        .filter(|b| b.item_type == target_type && b.sub_type.as_deref() == target_sub)
        .filter(|b| b.req_level <= item_level)
        .max_by(|a, b| a.req_level.cmp(&b.req_level).then_with(|| b.name.cmp(&a.name)))
    {
        return Ok(b.clone());
    }

    // 2. Selectable base matching exact (type, sub_type) with req_level <= item_level ignoring
    //    `has_unparsed_implicit` (e.g. Spears whose implicit `Grants Skill: Spear Throw` is
    //    unparsed), picking highest req_level and fewest unparsed implicits instead of Lv1.
    if let Some(b) = bases
        .iter()
        .filter(|b| is_selectable_base(b))
        .filter(|b| b.item_type == target_type && b.sub_type.as_deref() == target_sub)
        .filter(|b| b.req_level <= item_level)
        .max_by(|a, b| {
            a.req_level
                .cmp(&b.req_level)
                .then_with(|| b.unparsed_implicit_count.cmp(&a.unparsed_implicit_count))
                .then_with(|| b.name.cmp(&a.name))
        })
    {
        return Ok(b.clone());
    }

    // 3. Clean fallback: same type (relaxing sub_type) with req_level <= item_level.
    if let Some(b) = bases
        .iter()
        .filter(|b| is_clean_base(b))
        .filter(|b| b.item_type == target_type)
        .filter(|b| b.req_level <= item_level)
        .max_by(|a, b| a.req_level.cmp(&b.req_level).then_with(|| b.name.cmp(&a.name)))
    {
        return Ok(b.clone());
    }

    // 4. Selectable fallback: same type (relaxing sub_type) with req_level <= item_level.
    if let Some(b) = bases
        .iter()
        .filter(|b| is_selectable_base(b))
        .filter(|b| b.item_type == target_type)
        .filter(|b| b.req_level <= item_level)
        .max_by(|a, b| {
            a.req_level
                .cmp(&b.req_level)
                .then_with(|| b.unparsed_implicit_count.cmp(&a.unparsed_implicit_count))
                .then_with(|| b.name.cmp(&a.name))
        })
    {
        return Ok(b.clone());
    }

    // 5. Final fallback when no base of `target_type` satisfies `req_level <= item_level`.
    if let Some(b) = bases
        .iter()
        .filter(|b| is_selectable_base(b) && b.item_type == target_type)
        .min_by(|a, b| a.req_level.cmp(&b.req_level).then_with(|| a.name.cmp(&b.name)))
        .or_else(|| {
            bases
                .iter()
                .filter(|b| b.item_type == target_type)
                .min_by(|a, b| a.req_level.cmp(&b.req_level).then_with(|| a.name.cmp(&b.name)))
        })
    {
        return Ok(b.clone());
    }
    if let Some(ob) = orig_base {
        return Ok(ob.clone());
    }

    anyhow::bail!("could not find any PoE 2 base item in data/poe2.db for slot '{slot}'")
}

fn default_base_type_for_slot(slot: &str) -> &'static str {
    match slot {
        "Helmet" => "Helmet",
        "Body Armour" => "Body Armour",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Amulet" => "Amulet",
        "Ring 1" | "Ring 2" => "Ring",
        "Belt" => "Belt",
        "Weapon 1" | "Weapon 1 Swap" | "Weapon 1 Set 3" => "One Hand Sword",
        "Weapon 2" | "Weapon 2 Swap" | "Weapon 2 Set 3" => "Shield",
        _ => "Ring",
    }
}

fn craft_deterministic_rare(
    slot: &str,
    slot_idx: usize,
    base: &DbBaseEntry,
    spec: &BuildSpec,
    template: &StarterGearMilestoneTemplate,
    starter_profiles: &StarterGearProfileFile,
    mods_by_group: &BTreeMap<String, Vec<DbModEntry>>,
) -> (String, Vec<String>, Vec<String>) {
    // 1. Build ordered candidate mod groups from `spec.starter_gear.priorities` + slot fallbacks.
    let mut candidate_groups: Vec<String> = Vec::new();
    let mut seen_groups: BTreeSet<String> = BTreeSet::new();

    // For boots, always prioritize MovementVelocity first if not already listed, so starter boots are playable.
    if base.item_type == "Boots" && !spec.starter_gear.priorities.iter().any(|p| p.to_ascii_lowercase().contains("movement")) {
        seen_groups.insert("MovementVelocity".to_string());
        candidate_groups.push("MovementVelocity".to_string());
    }

    for prio in &spec.starter_gear.priorities {
        let mut expanded = expand_priority_groups(prio, starter_profiles);
        // Rotate single elemental resistances deterministically across slots so starter gear
        // balances Fire/Cold/Lightning rather than stacking one element on every piece.
        rotate_elemental_resist_groups(&mut expanded, slot_idx);
        rotate_attribute_groups(&mut expanded, slot_idx, &spec.character.class);
        for g in expanded {
            if seen_groups.insert(g.clone()) {
                candidate_groups.push(g);
            }
        }
    }

    let fallback_key = fallback_category_for_base(base);
    if let Some(fallbacks) = starter_profiles.slot_fallback_groups.get(fallback_key) {
        let mut fb = fallbacks.clone();
        rotate_elemental_resist_groups(&mut fb, slot_idx);
        rotate_attribute_groups(&mut fb, slot_idx, &spec.character.class);
        for g in fb {
            if seen_groups.insert(g.clone()) {
                candidate_groups.push(g);
            }
        }
    }

    // 2. Select up to `template.affix_count` mods respecting Prefix/Suffix caps & unique groups.
    let max_prefixes = template.max_prefixes.min(3);
    let max_suffixes = template.max_suffixes.min(3);
    let mut prefix_count = 0usize;
    let mut suffix_count = 0usize;
    let mut picked_groups: BTreeSet<String> = BTreeSet::new();
    let mut mod_ids: Vec<String> = Vec::new();
    let mut mod_lines: Vec<String> = Vec::new();

    for group in &candidate_groups {
        if mod_ids.len() >= template.affix_count {
            break;
        }
        if picked_groups.contains(group) {
            continue;
        }
        let Some(group_mods) = mods_by_group.get(group) else {
            continue;
        };

        let allow_prefix = prefix_count < max_prefixes;
        let allow_suffix = suffix_count < max_suffixes;
        let mut eligible: Vec<&DbModEntry> = group_mods
            .iter()
            .filter(|m| m.level <= template.item_level && m.spawn_weight(&base.tags) > 0)
            .filter(|m| {
                if m.mod_type.eq_ignore_ascii_case("Prefix") {
                    allow_prefix
                } else {
                    allow_suffix
                }
            })
            .collect();
        if eligible.is_empty() {
            continue;
        }

        // Sort tiers deterministically ascending by (level, max numeric value, id).
        eligible.sort_by(|a, b| {
            a.level
                .cmp(&b.level)
                .then_with(|| {
                    max_line_roll_upper(&a.lines)
                        .total_cmp(&max_line_roll_upper(&b.lines))
                })
                .then_with(|| a.id.cmp(&b.id))
        });

        let tier_idx = eligible
            .len()
            .saturating_sub(1 + template.tier_offset_from_top);
        let chosen = eligible[tier_idx];

        picked_groups.insert(group.clone());
        if chosen.mod_type.eq_ignore_ascii_case("Prefix") {
            prefix_count += 1;
        } else {
            suffix_count += 1;
        }
        mod_ids.push(chosen.id.clone());
        for line in &chosen.lines {
            mod_lines.push(roll_mod_line(line, template.roll_fraction));
        }
    }

    // 3. Roll base implicits deterministically (respecting milestone charm slot budget on belts).
    let mut rolled_implicits: Vec<String> = Vec::new();
    for imp in &base.implicit_lines {
        if imp.contains("{variant:") {
            continue;
        }
        if base.item_type == "Belt" && is_ranged_charm_slot_implicit(imp) {
            let slots = template.max_charms.clamp(1, 3);
            if slots == 1 {
                rolled_implicits.push("Has 1 Charm Slot".to_string());
            } else {
                rolled_implicits.push(format!("Has {slots} Charm Slots"));
            }
        } else {
            rolled_implicits.push(roll_mod_line(imp, template.roll_fraction));
        }
    }

    // 4. Emit PoB2-compatible Rare item text.
    let title = format!("Starter {}", slot.replace(' ', ""));
    let mut raw = String::new();
    raw.push_str("Rarity: RARE\n");
    raw.push_str(&title);
    raw.push('\n');
    raw.push_str(&base.name);
    raw.push('\n');
    if template.quality > 0 && supports_quality(&base.item_type) {
        raw.push_str(&format!("Quality: {}\n", template.quality));
    }
    raw.push_str(&format!("Item Level: {}\n", template.item_level));
    raw.push_str(&format!("Implicits: {}\n", rolled_implicits.len()));
    for imp in &rolled_implicits {
        raw.push_str(imp);
        raw.push('\n');
    }
    for line in &mod_lines {
        raw.push_str(line);
        raw.push('\n');
    }

    (raw, mod_ids, mod_lines)
}

fn supports_quality(item_type: &str) -> bool {
    !matches!(item_type, "Amulet" | "Ring" | "Belt" | "Quiver" | "Jewel" | "Charm")
}

fn expand_priority_groups(
    priority: &str,
    starter_profiles: &StarterGearProfileFile,
) -> Vec<String> {
    let key = priority.trim().to_ascii_lowercase();
    if let Some(groups) = starter_profiles.priority_mappings.get(&key) {
        return groups.clone();
    }
    // Partial substring match against configured priority keys (deterministic BTreeMap order).
    let mut matched = Vec::new();
    for (k, groups) in &starter_profiles.priority_mappings {
        if key.contains(k.as_str()) || k.contains(key.as_str()) {
            matched.extend(groups.iter().cloned());
        }
    }
    matched
}

fn rotate_elemental_resist_groups(groups: &mut [String], slot_idx: usize) {
    let ele_positions: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| {
            matches!(
                g.as_str(),
                "FireResistance" | "ColdResistance" | "LightningResistance"
            )
        })
        .map(|(i, _)| i)
        .collect();
    if ele_positions.len() == 3 {
        let shift = slot_idx % 3;
        let orig = [
            groups[ele_positions[0]].clone(),
            groups[ele_positions[1]].clone(),
            groups[ele_positions[2]].clone(),
        ];
        for k in 0..3 {
            groups[ele_positions[k]] = orig[(k + shift) % 3].clone();
        }
    }
}

fn rotate_attribute_groups(groups: &mut [String], slot_idx: usize, class_name: &str) {
    let attr_positions: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| matches!(g.as_str(), "Strength" | "Dexterity" | "Intelligence"))
        .map(|(i, _)| i)
        .collect();
    if attr_positions.len() == 3 {
        let class_bias = match class_name.to_ascii_lowercase().as_str() {
            "warrior" | "duelist" | "druid" => 0,
            "ranger" | "huntress" | "mercenary" => 1,
            _ => 2,
        };
        let shift = (slot_idx + class_bias) % 3;
        let orig = [
            groups[attr_positions[0]].clone(),
            groups[attr_positions[1]].clone(),
            groups[attr_positions[2]].clone(),
        ];
        for k in 0..3 {
            groups[attr_positions[k]] = orig[(k + shift) % 3].clone();
        }
    }
}

fn is_ranged_charm_slot_implicit(imp: &str) -> bool {
    imp.contains("Charm Slot") && imp.contains('(') && imp.contains('-')
}

fn fallback_category_for_base(base: &DbBaseEntry) -> &'static str {
    match (base.item_type.as_str(), base.sub_type.as_deref()) {
        ("Staff", Some("Warstaff")) => "weapon_attack",
        ("Wand" | "Staff", _) => "weapon_spell",
        ("Sceptre", _) => "weapon_sceptre",
        ("Focus", _) => "offhand_focus",
        ("Quiver", _) => "offhand_quiver",
        ("Shield", _) => "offhand_shield",
        ("Boots", _) => "boots",
        ("Helmet" | "Body Armour" | "Gloves", _) => "armour",
        ("Amulet" | "Ring" | "Belt", _) => "jewellery",
        _ if base.tags.contains("weapon") => "weapon_attack",
        _ => "armour",
    }
}

/// Deterministically rolls every `(min-max)` range inside a `ModItem.lua` stat line using
/// `roll_fraction` (`0.0..=1.0`, default `0.5` midpoint).
pub fn roll_mod_line(line: &str, roll_fraction: f64) -> String {
    let frac = roll_fraction.clamp(0.0, 1.0);
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_end) = line[i + 1..].find(')')
        {
            let inner = &line[i + 1..i + 1 + rel_end];
            if let Some(rolled) = try_roll_range_expr(inner, frac) {
                out.push_str(&rolled);
                i += rel_end + 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().expect("valid UTF-8 char");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn try_roll_range_expr(inner: &str, frac: f64) -> Option<String> {
    let dash_pos = inner.find('-')?;
    if dash_pos == 0 {
        return None;
    }
    let left = inner[..dash_pos].trim();
    let right = inner[dash_pos + 1..].trim();
    let min_v: f64 = left.parse().ok()?;
    let max_v: f64 = right.parse().ok()?;
    let val = min_v + (max_v - min_v) * frac;

    let decimals = decimal_places(left).max(decimal_places(right));
    if decimals == 0 {
        Some(format!("{}", val.floor() as i64))
    } else {
        let factor = 10_f64.powi(decimals as i32);
        let rounded = (val * factor).round() / factor;
        let formatted = format!("{rounded:.prec$}", prec = decimals);
        // Trim trailing `.0` if exact integer? Keep clean decimal formatting without trailing zeros.
        Some(trim_trailing_decimal_zeros(&formatted))
    }
}

fn decimal_places(s: &str) -> usize {
    match s.find('.') {
        Some(idx) => s.len().saturating_sub(idx + 1),
        None => 0,
    }
}

fn trim_trailing_decimal_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

fn max_line_roll_upper(lines: &[String]) -> f64 {
    let mut best = 0.0_f64;
    for line in lines {
        let mut rest = line.as_str();
        while let Some(open) = rest.find('(') {
            let after = &rest[open + 1..];
            let Some(close) = after.find(')') else {
                break;
            };
            let inner = &after[..close];
            if let Some(dash) = inner.find('-')
                && let Ok(upper) = inner[dash + 1..].trim().parse::<f64>()
            {
                best = best.max(upper);
            }
            rest = &after[close + 1..];
        }
    }
    best
}
