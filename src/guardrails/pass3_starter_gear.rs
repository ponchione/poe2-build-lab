use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::buildspec::{BuildSpec, ItemSpec, buildspec_to_xml};
use crate::db::IndexDb;
use crate::pob::{EvalOutput, EvalRequestOptions, PobSupervisor};
use crate::tree::PassiveGraph;

use super::output_keys::OutputKeyRegistry;
use super::pass4_survivability::{Pass4SurvivabilityReport, run_pass4_survivability};
use super::pass5_resources::{
    Pass5ResourcesReport, active_weapon_sets_for_spec, primary_skill_group_for_ws,
    run_pass5_resources_with_db,
};
use super::profiles::{GuardrailProfile, MilestoneProfile, StarterGearProfileFile};
use super::starter_catalog::{DbBaseEntry, StarterGearCatalog};
pub use super::starter_craft::roll_mod_line;
use super::starter_craft::{
    craft_deterministic_rare, default_base_type_for_slot, select_starter_base, supports_quality,
};
use super::types::{
    AuditFinding, EvalMetricsSummary, FindingSeverity, item_matches_target,
    jewel_slots_for_item_key, parse_charm_slot_index, parse_raw_item_header, resolve_primary_ws,
    strip_canonical_entity_prefix,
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
    generate_starter_build_with_enabler_slots(
        headline_spec,
        milestone,
        guardrail_profile,
        starter_profiles,
        db,
    )
    .map(|(built, _)| built)
}

fn generate_starter_build_with_enabler_slots(
    headline_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    guardrail_profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    db: &IndexDb,
) -> Result<(GeneratedStarterBuild, Vec<String>)> {
    let template = starter_profiles.for_milestone(&milestone.name)?;
    let mut findings: Vec<AuditFinding> = Vec::new();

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

    let mut valid_enabler_indices: BTreeSet<usize> = BTreeSet::new();
    let mut kept_build_enablers: Vec<String> = Vec::new();
    for &idx in enabler_indices
        .iter()
        .take(guardrail_profile.starter_gear.max_build_enabler_uniques)
    {
        match verify_build_enabler_unique(&headline_spec.items[idx], db)? {
            Ok(unique_name) => {
                valid_enabler_indices.insert(idx);
                kept_build_enablers.push(unique_name);
            }
            Err((code, msg)) => findings.push(AuditFinding::error(3, code, msg)),
        }
    }
    let kept_build_enabler = kept_build_enablers.first().cloned();

    let catalog = StarterGearCatalog::load_or_cached(db)?;
    let socketed_jewel_keys: BTreeSet<&str> = headline_spec
        .tree
        .jewels
        .values()
        .map(String::as_str)
        .collect();
    let has_smiths_masterwork = headline_spec.tree.nodes.contains(&9988);
    let has_oasis = headline_spec.tree.nodes.contains(&25100);
    let belt_charm_cap = headline_spec
        .items
        .iter()
        .find(|it| {
            it.slot
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("Belt"))
        })
        .and_then(|belt| parse_raw_item_header(&belt.raw).2)
        .and_then(|bn| catalog.find_base_by_name(&bn))
        .and_then(|b| {
            let fixed_one = b
                .implicit_lines
                .iter()
                .any(|l| l.trim().eq_ignore_ascii_case("Has 1 Charm Slot"));
            let has_ranged = b
                .implicit_lines
                .iter()
                .any(|l| l.contains("Charm Slot") && l.contains('(') && l.contains('-'));
            if fixed_one && !has_ranged {
                Some(1usize)
            } else {
                b.charm_limit.filter(|&n| n > 0)
            }
        });
    let effective_max_charms = if has_oasis {
        0
    } else if let Some(cap) = belt_charm_cap {
        template.max_charms.min(cap)
    } else {
        template.max_charms
    };

    let mut starter_spec = headline_spec.clone();
    starter_spec.runes.clear();
    starter_spec.items.clear();

    let mut generated_items: Vec<GeneratedStarterItem> = Vec::new();
    let mut kept_charms = 0usize;
    let mut equip_slot_counter = 0usize;
    let mut kept_verbatim_items: Vec<&ItemSpec> = Vec::new();

    for (idx, item) in headline_spec.items.iter().enumerate() {
        if valid_enabler_indices.contains(&idx) {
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
            continue;
        };
        let slot_lower = slot.trim().to_ascii_lowercase();

        if slot_lower.starts_with("flask ") {
            let (rarity, _title, base) = parse_raw_item_header(&item.raw);
            let want_sub = if slot_lower == "flask 2" {
                "Mana"
            } else {
                "Life"
            };
            let resolved = catalog
                .resolve_special_base_entry(base.as_deref(), "Flask")
                .filter(|b| b.req_level <= template.item_level)
                .or_else(|| {
                    select_special_base_for_ilvl(
                        &catalog,
                        "Flask",
                        Some(want_sub),
                        template.item_level,
                    )
                })
                .or_else(|| catalog.resolve_special_base_entry(base.as_deref(), "Flask"));
            let base_name = resolved
                .map(|b| b.name.clone())
                .or(base)
                .unwrap_or_else(|| format!("Ultimate {want_sub} Flask"));
            let raw = format!("Rarity: NORMAL\n{base_name}\nQuality: {}", template.quality);
            push_normalized_special_item(
                item,
                (slot, "flask", &rarity),
                (base_name, raw),
                (
                    &mut starter_spec.items,
                    &mut generated_items,
                    &mut kept_verbatim_items,
                ),
            );
            continue;
        }

        if parse_charm_slot_index(slot).is_some() || slot_lower.contains("charm") {
            if kept_charms >= effective_max_charms {
                continue;
            }
            kept_charms += 1;
            let (rarity, _title, base) = parse_raw_item_header(&item.raw);
            let resolved_base = catalog
                .resolve_special_base_entry(base.as_deref(), "Charm")
                .filter(|b| b.req_level <= template.item_level)
                .or_else(|| catalog.resolve_special_base_entry(base.as_deref(), "Charm"))
                .or_else(|| {
                    select_special_base_for_ilvl(&catalog, "Charm", None, template.item_level)
                });
            let base_name = resolved_base
                .map(|b| b.name.clone())
                .or(base)
                .unwrap_or_else(|| "Thawing Charm".to_string());
            let raw = format_normal_base_with_implicits(
                &base_name,
                resolved_base,
                0,
                template.roll_fraction,
            );
            push_normalized_special_item(
                item,
                (slot, "charm", &rarity),
                (base_name, raw),
                (
                    &mut starter_spec.items,
                    &mut generated_items,
                    &mut kept_verbatim_items,
                ),
            );
            continue;
        }

        if matches!(
            slot_lower.as_str(),
            "arm 1" | "arm 2" | "leg 1" | "leg 2" | "prospero's coin 1" | "prospero's coin 2"
        ) {
            let (rarity, _title, base) = parse_raw_item_header(&item.raw);
            let itype = default_base_type_for_slot(slot);
            let resolved = catalog
                .resolve_special_base_entry(base.as_deref(), itype)
                .or_else(|| catalog.bases_of_type(itype).find(|b| !b.hidden));
            let base_name = resolved
                .map(|b| b.name.clone())
                .or(base)
                .unwrap_or_else(|| itype.to_string());
            let raw =
                format_normal_base_with_implicits(&base_name, resolved, 0, template.roll_fraction);
            push_normalized_special_item(
                item,
                (slot, "special_slot", &rarity),
                (base_name, raw),
                (
                    &mut starter_spec.items,
                    &mut generated_items,
                    &mut kept_verbatim_items,
                ),
            );
            continue;
        }

        let slot_idx = equip_slot_counter;
        equip_slot_counter += 1;

        let chosen_base = select_starter_base(item, slot, template.item_level, &catalog)?;
        if has_smiths_masterwork && slot.eq_ignore_ascii_case("Body Armour") {
            let qual = if supports_quality(&chosen_base.item_type) {
                template.quality
            } else {
                0
            };
            let raw = format_normal_base_with_implicits(
                &chosen_base.name,
                Some(chosen_base),
                qual,
                template.roll_fraction,
            );
            push_normalized_special_item(
                item,
                (slot, "starter_normal_body", "NORMAL"),
                (chosen_base.name.clone(), raw),
                (
                    &mut starter_spec.items,
                    &mut generated_items,
                    &mut kept_verbatim_items,
                ),
            );
            continue;
        }

        let (raw_text, mod_ids, mod_lines) = craft_deterministic_rare(
            slot,
            slot_idx,
            chosen_base,
            headline_spec,
            template,
            starter_profiles,
            &catalog,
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
            mod_ranges: BTreeMap::new(),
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

    let enabler_jewel_slots: Vec<String> = valid_enabler_indices
        .iter()
        .flat_map(|&i| jewel_slots_for_item_key(headline_spec, &headline_spec.items[i].key))
        .collect();

    let mut retained_claims = Vec::with_capacity(starter_spec.uptime_claims.len());
    let mut dropped_claim_vars: BTreeSet<String> = BTreeSet::new();
    let mut retained_claim_vars: BTreeSet<String> = BTreeSet::new();

    for claim in starter_spec.uptime_claims {
        let kind = claim.source.kind.trim().to_ascii_lowercase();
        let keep = if matches!(
            kind.as_str(),
            "item" | "unique" | "flask" | "charm" | "jewel"
        ) {
            let sid = strip_canonical_entity_prefix(&kind, &claim.source.id);
            kept_build_enablers
                .iter()
                .any(|u| u.eq_ignore_ascii_case(sid))
                || enabler_jewel_slots
                    .iter()
                    .any(|js| js.eq_ignore_ascii_case(sid))
                || kept_verbatim_items
                    .iter()
                    .any(|it| item_matches_target(it, sid))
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

    Ok((
        GeneratedStarterBuild {
            starter_spec,
            generated_items,
            kept_build_enabler,
            build_enablers_declared,
            findings,
        },
        enabler_jewel_slots,
    ))
}

fn select_special_base_for_ilvl<'a>(
    catalog: &'a StarterGearCatalog,
    item_type: &str,
    sub_type: Option<&str>,
    item_level: u32,
) -> Option<&'a DbBaseEntry> {
    catalog
        .bases_of_type(item_type)
        .filter(|b| {
            !b.hidden
                && !b.tags.contains("not_for_sale")
                && b.req_level <= item_level
                && sub_type.is_none_or(|st| b.sub_type.as_deref() == Some(st))
        })
        .max_by_key(|b| (b.req_level, Reverse(b.name.as_str())))
}

fn format_normal_base_with_implicits(
    base_name: &str,
    resolved: Option<&DbBaseEntry>,
    quality: u32,
    roll_fraction: f64,
) -> String {
    let implicits: Vec<String> = resolved
        .map(|b| {
            b.implicit_lines
                .iter()
                .filter(|l| !l.contains("{variant:"))
                .map(|l| roll_mod_line(l, roll_fraction))
                .collect()
        })
        .unwrap_or_default();
    let mut raw = format!("Rarity: NORMAL\n{base_name}\n");
    if quality > 0 {
        raw.push_str(&format!("Quality: {quality}\n"));
    }
    raw.push_str(&format!("Implicits: {}\n", implicits.len()));
    for imp in &implicits {
        raw.push_str(imp);
        raw.push('\n');
    }
    raw
}

fn push_normalized_special_item<'a>(
    item: &'a ItemSpec,
    meta: (&str, &str, &str),
    built: (String, String),
    dst: (
        &mut Vec<ItemSpec>,
        &mut Vec<GeneratedStarterItem>,
        &mut Vec<&'a ItemSpec>,
    ),
) {
    let (slot, kind, rarity) = meta;
    let (base_name, raw) = built;
    let mut new_item = item.clone();
    new_item.build_enabler = false;
    new_item.variant = None;
    new_item.variant_alts.clear();
    if rarity != "NORMAL" {
        new_item.active = false;
    } else {
        dst.2.push(item);
    }
    new_item.raw = raw;
    dst.0.push(new_item);
    dst.1.push(GeneratedStarterItem {
        key: item.key.clone(),
        slot: Some(slot.to_string()),
        kind: kind.to_string(),
        base_name,
        kept_build_enabler: false,
        mod_ids: Vec::new(),
        mod_lines: Vec::new(),
    });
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
    let (report, _starter_spec) = run_pass3_starter_gear_with_spec(
        headline_spec,
        milestone,
        profile,
        starter_profiles,
        keys,
        graph,
        db,
        sup,
    )?;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass3_starter_gear_with_spec(
    headline_spec: &BuildSpec,
    milestone: &MilestoneProfile,
    profile: &GuardrailProfile,
    starter_profiles: &StarterGearProfileFile,
    keys: &OutputKeyRegistry,
    graph: &PassiveGraph,
    db: &IndexDb,
    sup: &mut PobSupervisor,
) -> Result<(Pass3StarterGearReport, BuildSpec)> {
    let template = starter_profiles.for_milestone(&milestone.name)?;
    let (generated, enabler_jewel_slots) = generate_starter_build_with_enabler_slots(
        headline_spec,
        milestone,
        profile,
        starter_profiles,
        db,
    )?;
    let mut findings = generated.findings;

    let ctx = milestone.to_milestone_context();
    let starter_xml = buildspec_to_xml(&generated.starter_spec, &ctx)
        .context("failed to render deterministic starter-gear XML")?;

    let load_res = match sup.ensure_loaded_xml(&starter_xml) {
        Ok(r) => r,
        Err(err) => {
            findings.push(AuditFinding::error(
                3,
                "STARTER_GEAR_LOAD_FAILED",
                format!("starter-gear build failed to load cleanly in PoB2: {err}"),
            ));
            return Ok((
                Pass3StarterGearReport {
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
                },
                generated.starter_spec,
            ));
        }
    };

    let enabler_entries: Vec<(u32, Option<&str>, Option<String>)> = generated
        .starter_spec
        .items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.build_enabler)
        .map(|(idx, it)| {
            (
                (idx + 1) as u32,
                it.slot.as_deref(),
                parse_raw_item_header(&it.raw).1,
            )
        })
        .collect();

    for ic in &load_res.applied_state.coverage.items {
        let is_enabler = enabler_entries.iter().any(|(id, slot, title)| {
            ic.item_id == Some(*id)
                || slot.is_some_and(|s| ic.slot.eq_ignore_ascii_case(s))
                || title
                    .as_deref()
                    .is_some_and(|t| coverage_name_matches_title(&ic.name, t))
        }) || enabler_jewel_slots
            .iter()
            .any(|js| ic.slot.eq_ignore_ascii_case(js))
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

    let used_ws = active_weapon_sets_for_spec(&generated.starter_spec);
    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    let eval_opts = EvalRequestOptions {
        include_coverage: Some(false),
        ..Default::default()
    };
    for &ws in &used_ws {
        let main_group = primary_skill_group_for_ws(&generated.starter_spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(main_group), &eval_opts)
            .with_context(|| format!("starter-gear PoB2 eval failed on weapon set {ws}"))?;
        ws_evals.insert(ws, eval_out);
    }

    let primary_ws = resolve_primary_ws(&generated.starter_spec, &ws_evals);
    let primary_eval = ws_evals
        .get(&primary_ws)
        .expect("primary weapon set evaluated");

    let metrics = EvalMetricsSummary::extract(keys, primary_eval)
        .map_err(|e| anyhow::anyhow!("Pass 3 output key check failed: {e}"))?;

    let floors = profile.survivability_for_milestone(&milestone.name)?;
    let starter_surv = run_pass4_survivability(
        &generated.starter_spec,
        floors,
        keys,
        primary_eval,
        graph,
        db,
    )?;
    let starter_res =
        run_pass5_resources_with_db(&generated.starter_spec, profile, keys, &ws_evals, Some(db))?;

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

    Ok((
        Pass3StarterGearReport {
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
        },
        generated.starter_spec,
    ))
}

fn verify_build_enabler_unique(
    item: &ItemSpec,
    db: &IndexDb,
) -> Result<std::result::Result<String, (&'static str, String)>> {
    let (rarity, title, base) = parse_raw_item_header(&item.raw);
    if rarity != "UNIQUE" && rarity != "RELIC" {
        return Ok(Err((
            "BUILD_ENABLER_NOT_UNIQUE",
            format!(
                "item '{}' is tagged build_enabler but has rarity '{}' (expected UNIQUE or RELIC)",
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

    let mut stmt = db.connection().prepare_cached(
        "SELECT id, name, scope FROM entities WHERE kind = 'unique' AND name = ?1 COLLATE NOCASE LIMIT 1",
    )?;
    let found: Option<(String, String, String)> = stmt
        .query_map([&unique_name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .next()
        .transpose()?;
    let Some((uid, uname, uscope)) = found else {
        return Ok(Err((
            "UNKNOWN_BUILD_ENABLER_UNIQUE",
            format!(
                "build_enabler unique '{}' ('{}') does not exist in data/poe2.db (upstream or overlay)",
                unique_name, item.key
            ),
        )));
    };

    let cov = db.entity_coverage("unique", &uid, &uscope)?;
    let has_variant_sel = item.variant.is_some()
        || !item.variant_alts.is_empty()
        || item
            .raw
            .lines()
            .any(|l| l.trim().starts_with("Selected Variant:"));
    let bad_lines: Vec<String> = cov
        .into_iter()
        .filter(|c| c.status != "full")
        .filter(|c| !(has_variant_sel && c.line.contains("{variant:")))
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

fn coverage_name_matches_title(ic_name: &str, title: &str) -> bool {
    let ic_trimmed = ic_name.trim();
    let title_trimmed = title.trim();
    if ic_trimmed.is_empty() || title_trimmed.is_empty() {
        return false;
    }
    if ic_trimmed.eq_ignore_ascii_case(title_trimmed) {
        return true;
    }
    if let Some((ic_title, _base)) = ic_trimmed.rsplit_once(',')
        && ic_title.trim().eq_ignore_ascii_case(title_trimmed)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::WorkspacePaths;
    use crate::db::{IndexDb, default_db_path};
    use crate::guardrails::{GuardrailsFile, MilestonesFile, StarterGearProfileFile};

    #[test]
    fn starter_gear_catalog_cached_matches_fresh_and_is_deterministic() {
        let paths = WorkspacePaths::discover(None).expect("discover workspace");
        let db = IndexDb::open_readonly(&default_db_path(&paths)).expect("open readonly db");

        let c1 = StarterGearCatalog::load_or_cached(&db).expect("load cached catalog 1");
        let c2 = StarterGearCatalog::load_or_cached(&db).expect("load cached catalog 2");
        assert!(Arc::ptr_eq(&c1, &c2));

        let fresh = StarterGearCatalog::load(&db).expect("load fresh catalog");
        assert_eq!(c1.bases.len(), fresh.bases.len());
        assert_eq!(c1.mods_by_group.len(), fresh.mods_by_group.len());

        let milestones = MilestonesFile::load_from_workspace(&paths).expect("load milestones");
        let guardrails = GuardrailsFile::load_from_workspace(&paths).expect("load guardrails");
        let starters =
            StarterGearProfileFile::load_from_workspace(&paths).expect("load starter profiles");
        let spec = BuildSpec::from_file(
            &paths
                .root
                .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"),
        )
        .expect("load endgame fixture");
        let endgame = milestones.get("endgame").expect("endgame milestone");
        let balanced = guardrails.get("balanced").expect("balanced profile");

        let gen1 = generate_starter_build(&spec, endgame, balanced, &starters, &db).expect("gen 1");
        let gen2 = generate_starter_build(&spec, endgame, balanced, &starters, &db).expect("gen 2");
        assert_eq!(gen1.starter_spec, gen2.starter_spec);
        assert_eq!(gen1.generated_items, gen2.generated_items);
    }
}
