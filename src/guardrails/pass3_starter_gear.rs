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
    run_pass5_resources_probed,
};
use super::profiles::{GuardrailProfile, MilestoneProfile, StarterGearProfileFile};
use super::starter_catalog::{DbBaseEntry, StarterGearCatalog};
pub use super::starter_craft::roll_mod_line;
use super::starter_craft::{
    craft_deterministic_rare, default_base_type_for_slot, is_ranged_charm_slot_implicit,
    select_starter_base, supports_quality,
};
use super::types::{
    AuditFinding, EvalMetricsSummary, FindingSeverity, item_matches_target,
    jewel_slots_for_item_key, no_errors, parse_charm_slot_index, parse_raw_item_header,
    resolve_primary_ws, strip_canonical_entity_prefix,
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

impl GeneratedStarterItem {
    fn new(item: &ItemSpec, kind: &str, base_name: String) -> Self {
        Self {
            key: item.key.clone(),
            slot: item.slot.clone(),
            kind: kind.to_string(),
            base_name,
            kept_build_enabler: false,
            mod_ids: Vec::new(),
            mod_lines: Vec::new(),
        }
    }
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
    pub(crate) enabler_jewel_slots: Vec<String>,
}

/// Shared read-only resources and profile settings for [`run_pass3_starter_gear`].
#[derive(Clone, Copy)]
pub struct Pass3Env<'a> {
    pub milestone: &'a MilestoneProfile,
    pub profile: &'a GuardrailProfile,
    pub starter_profiles: &'a StarterGearProfileFile,
    pub keys: &'a OutputKeyRegistry,
    pub graph: &'a PassiveGraph,
    pub db: &'a IndexDb,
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
                .any(|l| is_ranged_charm_slot_implicit(l));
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

    let mut out = StarterItems::default();
    let mut kept_charms = 0usize;
    let mut equip_slot_counter = 0usize;

    for (idx, item) in headline_spec.items.iter().enumerate() {
        if valid_enabler_indices.contains(&idx) {
            let (_r, title, base) = parse_raw_item_header(&item.raw);
            let name = title.or(base).unwrap_or_else(|| item.key.clone());
            out.items.push(item.clone());
            out.kept_verbatim.push(item);
            out.generated.push(GeneratedStarterItem {
                kept_build_enabler: true,
                ..GeneratedStarterItem::new(item, "build_enabler_unique", name)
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
            out.items.push(new_item);
            out.generated.push(GeneratedStarterItem {
                mod_ids: bench.mod_ids.clone(),
                mod_lines: bench
                    .raw
                    .lines()
                    .skip(4)
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToString::to_string)
                    .collect(),
                ..GeneratedStarterItem::new(item, "benchmark_jewel", bench.base_name.clone())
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
            out.push_normal(item, "flask", &rarity, base_name, raw);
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
            out.push_normal(item, "charm", &rarity, base_name, raw);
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
            out.push_normal(item, "special_slot", &rarity, base_name, raw);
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
            let base_name = chosen_base.name.clone();
            out.push_normal(item, "starter_normal_body", "NORMAL", base_name, raw);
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

        out.items.push(ItemSpec {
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
        });
        out.generated.push(GeneratedStarterItem {
            mod_ids,
            mod_lines,
            ..GeneratedStarterItem::new(item, "starter_rare", chosen_base.name.clone())
        });
    }

    let enabler_jewel_slots: Vec<String> = valid_enabler_indices
        .iter()
        .flat_map(|&i| jewel_slots_for_item_key(headline_spec, &headline_spec.items[i].key))
        .collect();

    let mut starter_spec = headline_spec.clone();
    starter_spec.runes.clear();
    starter_spec.items = out.items;
    let (retained_claims, dropped_claims): (Vec<_>, Vec<_>) =
        starter_spec.uptime_claims.into_iter().partition(|claim| {
            let kind = claim.source.kind.trim().to_ascii_lowercase();
            if !matches!(
                kind.as_str(),
                "item" | "unique" | "flask" | "charm" | "jewel"
            ) {
                return true;
            }
            let sid = strip_canonical_entity_prefix(&kind, &claim.source.id);
            kept_build_enablers
                .iter()
                .chain(&enabler_jewel_slots)
                .any(|name| name.eq_ignore_ascii_case(sid))
                || out
                    .kept_verbatim
                    .iter()
                    .any(|it| item_matches_target(it, sid))
        });
    for claim in dropped_claims {
        if !retained_claims.iter().any(|kept| kept.var == claim.var) {
            starter_spec.config.remove(&claim.var);
        }
    }
    starter_spec.uptime_claims = retained_claims;

    Ok(GeneratedStarterBuild {
        starter_spec,
        generated_items: out.generated,
        kept_build_enabler,
        build_enablers_declared,
        findings,
        enabler_jewel_slots,
    })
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

/// Starter items built so far, their report entries, and the headline items a claim may still cite.
#[derive(Default)]
struct StarterItems<'a> {
    items: Vec<ItemSpec>,
    generated: Vec<GeneratedStarterItem>,
    kept_verbatim: Vec<&'a ItemSpec>,
}

impl<'a> StarterItems<'a> {
    /// Replaces `item` with the Normal-rarity `raw`, switching it off when its headline `rarity`
    /// gave it effects the replacement lacks.
    fn push_normal(
        &mut self,
        item: &'a ItemSpec,
        kind: &str,
        rarity: &str,
        base_name: String,
        raw: String,
    ) {
        let mut new_item = item.clone();
        new_item.build_enabler = false;
        new_item.variant = None;
        new_item.variant_alts.clear();
        if rarity == "NORMAL" || matches!((kind, rarity), ("flask" | "charm", "MAGIC" | "RARE")) {
            self.kept_verbatim.push(item);
        } else {
            new_item.active = false;
        }
        new_item.raw = raw;
        self.items.push(new_item);
        self.generated
            .push(GeneratedStarterItem::new(item, kind, base_name));
    }
}

/// Pass 3 — Starter-gear gate (§6.6).
///
/// Generates deterministic milestone starter rares from `profiles/starter_gear.toml` +
/// `data/poe2.db`, loads them into PoB2 via Tier C `load`, verifies 0 unparsed lines on generated
/// items / kept build_enabler, and checks starter survivability (Pass 4) & resources (Pass 5).
/// Returns the report with the starter `BuildSpec` it judged.
pub fn run_pass3_starter_gear(
    headline_spec: &BuildSpec,
    env: &Pass3Env<'_>,
    sup: &mut PobSupervisor,
) -> Result<(Pass3StarterGearReport, BuildSpec)> {
    let Pass3Env {
        milestone,
        profile,
        starter_profiles,
        keys,
        graph,
        db,
    } = *env;
    let template = starter_profiles.for_milestone(&milestone.name)?;
    let generated =
        generate_starter_build(headline_spec, milestone, profile, starter_profiles, db)?;
    let starter_spec = generated.starter_spec;
    let mut report = Pass3StarterGearReport {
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
        findings: generated.findings,
    };

    let ctx = milestone.to_milestone_context();
    let starter_xml = buildspec_to_xml(&starter_spec, &ctx)
        .context("failed to render deterministic starter-gear XML")?;

    let load_res = match sup.ensure_loaded_xml(&starter_xml) {
        Ok(r) => r,
        Err(err) => {
            report.findings.push(AuditFinding::error(
                3,
                "STARTER_GEAR_LOAD_FAILED",
                format!("starter-gear build failed to load cleanly in PoB2: {err}"),
            ));
            return Ok((report, starter_spec));
        }
    };

    let enabler_entries: Vec<(u32, Option<&str>, Option<String>)> = starter_spec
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
        }) || generated
            .enabler_jewel_slots
            .iter()
            .any(|js| ic.slot.eq_ignore_ascii_case(js))
            || report
                .kept_build_enabler
                .as_deref()
                .is_some_and(|u| coverage_name_matches_title(&ic.name, u));
        if is_enabler {
            report.findings.push(AuditFinding::error(
                3,
                "UNPARSED_BUILD_ENABLER_UNIQUE",
                format!(
                    "build_enabler unique '{}' has unparsed/partial lines at runtime in PoB2: unparsed={:?}, partial={:?}",
                    ic.name, ic.unparsed_lines, ic.partial_lines
                ),
            ));
            continue;
        }
        if parse_charm_slot_index(&ic.slot).is_some()
            || ic.slot.to_ascii_lowercase().contains("charm")
        {
            continue;
        }
        report.findings.push(AuditFinding::warning(
            3,
            "STARTER_ITEM_UNPARSED_LINE",
            format!(
                "generated starter item '{}' [{}] had unparsed/partial lines: unparsed={:?}, partial={:?}",
                ic.name, ic.slot, ic.unparsed_lines, ic.partial_lines
            ),
        ));
    }

    let mut ws_evals: BTreeMap<u8, EvalOutput> = BTreeMap::new();
    let eval_opts = EvalRequestOptions {
        include_coverage: Some(false),
        output_keys: Some(super::output_keys::AUDIT_EVAL_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        ..Default::default()
    };
    for ws in active_weapon_sets_for_spec(&starter_spec) {
        let main_group = primary_skill_group_for_ws(&starter_spec, ws);
        let eval_out = sup
            .eval_with_options(Some(ws), Some(main_group), &eval_opts)
            .with_context(|| format!("starter-gear PoB2 eval failed on weapon set {ws}"))?;
        ws_evals.insert(ws, eval_out);
    }

    let primary_eval = &ws_evals[&resolve_primary_ws(&starter_spec, &ws_evals)];

    let metrics = EvalMetricsSummary::extract(keys, primary_eval)
        .map_err(|e| anyhow::anyhow!("Pass 3 output key check failed: {e}"))?;

    let floors = profile.survivability_for_milestone(&milestone.name)?;
    let starter_surv =
        run_pass4_survivability(&starter_spec, floors, keys, primary_eval, graph, db)?;
    let starter_res = run_pass5_resources_probed(sup, &starter_spec, profile, keys, &ws_evals)?;

    for (enforce, ok, sub_findings, code, label) in [
        (
            profile.starter_gear.enforce_survivability_floors,
            starter_surv.passed,
            starter_surv.findings.as_slice(),
            "STARTER_GEAR_SURVIVABILITY_FAILED",
            "survivability floors",
        ),
        (
            profile.starter_gear.enforce_resource_checks,
            starter_res.passed,
            starter_res.findings.as_slice(),
            "STARTER_GEAR_RESOURCES_FAILED",
            "resource/weapon-set checks",
        ),
    ] {
        if enforce && !ok {
            let err_codes: Vec<&str> = sub_findings
                .iter()
                .filter(|f| f.severity == FindingSeverity::Error)
                .map(|f| f.code.as_str())
                .collect();
            report.findings.push(AuditFinding::error(
                3,
                code,
                format!(
                    "starter-gear build failed '{}' {label} (codes: {:?})",
                    milestone.name, err_codes
                ),
            ));
        }
    }

    report.passed = no_errors(&report.findings);
    report.metrics = Some(metrics);
    report.survivability = Some(starter_surv);
    report.resources = Some(starter_res);
    Ok((report, starter_spec))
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
    let sel = crate::tree::item_effects::parse_item_variant_selection(item);
    let has_variant_sel = sel.has_variant_selection();
    let bad_lines: Vec<String> = cov
        .into_iter()
        .filter(|c| c.status != "full")
        .filter(|c| {
            !(has_variant_sel && c.line.contains("{variant:") && !sel.is_line_active(&c.line))
        })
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
    let (ic, title) = (ic_name.trim(), title.trim());
    !ic.is_empty()
        && !title.is_empty()
        && (ic.eq_ignore_ascii_case(title)
            || ic
                .rsplit_once(',')
                .is_some_and(|(t, _)| t.trim().eq_ignore_ascii_case(title)))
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
