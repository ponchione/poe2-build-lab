use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::buildspec::{BuildSpec, ItemSpec};
use crate::pob::{DeltaOverride, DeltaRequestOptions, EvalOutput, PobSupervisor};

use super::output_keys::OutputKeyRegistry;
use super::pass5_resources::{Pass5ResourcesReport, run_pass5_resources_with_rates};
use super::profiles::GuardrailProfile;
use super::types::{item_matches_target, parse_raw_item_header, strip_canonical_entity_prefix};

const MANA_FLASK_PERSIST_MOD: &str = "effect is not removed when unreserved mana is filled";
const LIFE_FLASK_PERSIST_MOD: &str =
    "life flask effects are not removed when unreserved life is filled";
const PROBE_OUTPUT_KEYS: &[&str] = &["ManaRegenRecovery", "LifeRegenRecovery"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SustainResource {
    Mana,
    Life,
}

impl SustainResource {
    fn flask_class(self) -> &'static str {
        match self {
            Self::Mana => "Mana Flasks",
            Self::Life => "Life Flasks",
        }
    }

    fn base_needle(self) -> &'static str {
        match self {
            Self::Mana => "mana flask",
            Self::Life => "life flask",
        }
    }

    fn persist_mod(self) -> &'static str {
        match self {
            Self::Mana => MANA_FLASK_PERSIST_MOD,
            Self::Life => LIFE_FLASK_PERSIST_MOD,
        }
    }

    fn recovery_key(self) -> &'static str {
        match self {
            Self::Mana => "ManaRegenRecovery",
            Self::Life => "LifeRegenRecovery",
        }
    }
}

/// PoB2-measured flask recovery rates (per second) weighted by claimed uptime for one weapon set.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClaimedSustainRates {
    pub mana: f64,
    pub life: f64,
}

impl ClaimedSustainRates {
    fn set(&mut self, resource: SustainResource, rate: f64) {
        match resource {
            SustainResource::Mana => self.mana = rate,
            SustainResource::Life => self.life = rate,
        }
    }
}

fn item_matches_flask_resource(item: &ItemSpec, resource: SustainResource) -> bool {
    let first_line = item.raw.lines().map(str::trim).find(|l| !l.is_empty());
    if let Some(line) = first_line
        && line.len() >= "item class:".len()
        && line[.."item class:".len()].eq_ignore_ascii_case("item class:")
    {
        return line["item class:".len()..]
            .trim()
            .eq_ignore_ascii_case(resource.flask_class());
    }
    let (_, _, base) = parse_raw_item_header(&item.raw);
    base.is_some_and(|b| b.to_ascii_lowercase().contains(resource.base_needle()))
}

pub(crate) fn claimed_flask_slots(
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    resource: SustainResource,
) -> Vec<(String, f64)> {
    let min_uptime = profile.config.headline_min_uptime;
    let mut by_slot: BTreeMap<String, f64> = BTreeMap::new();
    for claim in &spec.uptime_claims {
        if !claim.uptime.is_finite() || claim.uptime < min_uptime {
            continue;
        }
        if claim
            .var
            .trim()
            .to_ascii_lowercase()
            .starts_with("multiplier")
        {
            continue;
        }
        let kind_lower = claim.source.kind.trim().to_ascii_lowercase();
        if !matches!(kind_lower.as_str(), "flask" | "item") {
            continue;
        }
        let src_id = strip_canonical_entity_prefix(&kind_lower, &claim.source.id);
        if src_id.is_empty() {
            continue;
        }
        let Some(item) = spec.items.iter().find(|it| {
            it.active
                && it
                    .slot
                    .as_deref()
                    .is_some_and(|s| s.trim().to_ascii_lowercase().starts_with("flask "))
                && item_matches_target(it, src_id)
                && item_matches_flask_resource(it, resource)
        }) else {
            continue;
        };
        let slot = item.slot.clone().unwrap_or_default();
        by_slot
            .entry(slot)
            .and_modify(|u| *u = u.min(claim.uptime))
            .or_insert(claim.uptime);
    }
    by_slot.into_iter().collect()
}

fn min_claimed_uptime(slots: &[(String, f64)]) -> Option<f64> {
    slots
        .iter()
        .map(|(_, u)| *u)
        .reduce(f64::min)
        .filter(|u| u.is_finite())
}

pub(crate) fn probe_claimed_sustain_rates(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    ws_evals: &BTreeMap<u8, EvalOutput>,
) -> Result<BTreeMap<u8, ClaimedSustainRates>> {
    let mana_uptime =
        min_claimed_uptime(&claimed_flask_slots(spec, profile, SustainResource::Mana));
    let life_uptime =
        min_claimed_uptime(&claimed_flask_slots(spec, profile, SustainResource::Life));
    let active_resources: Vec<(SustainResource, f64)> = [
        mana_uptime.map(|u| (SustainResource::Mana, u)),
        life_uptime.map(|u| (SustainResource::Life, u)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if active_resources.is_empty() || ws_evals.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut meta: Vec<(u8, SustainResource, f64, f64)> = Vec::new();
    let mut overrides: Vec<DeltaOverride> = Vec::new();
    for (&ws, eval) in ws_evals {
        for &(resource, uptime) in &active_resources {
            let base_val = keys.require_f64(eval, resource.recovery_key())?;
            meta.push((ws, resource, base_val, uptime));
            overrides.push(DeltaOverride {
                weapon_set: Some(ws),
                main_socket_group: Some(eval.main_socket_group),
                use_full_dps: Some(false),
                skip_ehp: Some(true),
                extra_mods: Some(vec![resource.persist_mod().to_string()]),
                ..Default::default()
            });
        }
    }

    let opts = DeltaRequestOptions {
        output_keys: Some(PROBE_OUTPUT_KEYS),
        include_skill_dps: Some(false),
        include_minion_outputs: Some(false),
        include_requirement_warnings: Some(false),
    };
    let results = sup.delta_with_options(&overrides, &opts)?;
    if results.len() != meta.len() {
        bail!(
            "PoB2 worker returned {} results for {} claimed flask sustain probes",
            results.len(),
            meta.len()
        );
    }

    let mut rates: BTreeMap<u8, ClaimedSustainRates> = BTreeMap::new();
    for ((ws, resource, base_val, uptime), res) in meta.into_iter().zip(results.iter()) {
        if let Some(cov) = res.extra_mods_coverage.as_ref()
            && (!cov.unparsed_lines.is_empty() || !cov.partial_lines.is_empty())
        {
            bail!(
                "PoB2 failed to parse flask sustain probe '{}': unparsed={:?}, partial={:?}",
                resource.persist_mod(),
                cov.unparsed_lines,
                cov.partial_lines
            );
        }
        let probe_val = keys.require_delta_f64(res, resource.recovery_key())?;
        let claimed_rate = (probe_val - base_val).max(0.0) * uptime;
        rates.entry(ws).or_default().set(resource, claimed_rate);
    }
    Ok(rates)
}

/// Runs Pass 5 after probing any qualifying claimed mana or life flasks in PoB2.
pub fn run_pass5_resources_probed(
    sup: &mut PobSupervisor,
    spec: &BuildSpec,
    profile: &GuardrailProfile,
    keys: &OutputKeyRegistry,
    ws_evals: &BTreeMap<u8, EvalOutput>,
) -> Result<Pass5ResourcesReport> {
    let claimed_rates = probe_claimed_sustain_rates(sup, spec, profile, keys, ws_evals)?;
    run_pass5_resources_with_rates(spec, profile, keys, ws_evals, &claimed_rates)
}
