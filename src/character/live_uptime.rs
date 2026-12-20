use anyhow::{Result, bail};

use crate::buildspec::{BuildSpec, ClaimSource, ConfigValue, UptimeClaim};
use crate::copilot::display_name_from_header;
use crate::guardrails::pass2_config::claim_matches_item;
use crate::guardrails::types::is_flask_or_charm_slot;

fn item_slot_matches(item_slot: Option<&str>, slot: &str) -> bool {
    item_slot.is_some_and(|s| s.eq_ignore_ascii_case(slot.trim()))
}

fn canonical_kind_for_slot(slot: &str) -> Option<&'static str> {
    if slot.starts_with("Flask ") {
        Some("flask")
    } else if slot.starts_with("Charm ") {
        Some("charm")
    } else {
        None
    }
}

/// Turns the flask or charm in `slot` off (`None`) or on with the uptime the player claims, replacing
/// every claim that already backs that item. Returns the item's display name.
pub fn apply_live_uptime_claim(
    spec: &mut BuildSpec,
    slot: &str,
    uptime: Option<f64>,
) -> Result<String> {
    let trimmed = slot.trim();
    if !is_flask_or_charm_slot(trimmed) {
        bail!("slot '{trimmed}' is not a flask or charm slot");
    }
    if let Some(u) = uptime
        && (!u.is_finite() || u <= 0.0 || u > 1.0)
    {
        bail!("uptime must be finite and within (0, 1], got {u}");
    }

    let Some(idx) = spec
        .items
        .iter()
        .position(|it| item_slot_matches(it.slot.as_deref(), trimmed))
    else {
        bail!("slot '{trimmed}' is empty");
    };

    let stored_slot = spec.items[idx].slot.clone().unwrap_or_default();
    let Some(kind) = canonical_kind_for_slot(&stored_slot) else {
        bail!("stored slot '{stored_slot}' must start with 'Flask ' or 'Charm '");
    };
    let item_key = spec.items[idx].key.clone();
    let display_name = {
        let name = display_name_from_header(&spec.items[idx].raw);
        if name.trim().is_empty() {
            item_key.clone()
        } else {
            name
        }
    };

    spec.uptime_claims
        .retain(|c| !claim_matches_item(c, &item_key, &stored_slot));
    spec.items[idx].active = uptime.is_some();

    if let Some(u) = uptime {
        spec.uptime_claims.push(UptimeClaim {
            var: stored_slot,
            value: ConfigValue::Bool(true),
            source: ClaimSource {
                kind: kind.to_string(),
                id: item_key,
            },
            uptime: u,
        });
    }

    Ok(display_name)
}

pub(crate) fn slot_uptime_claim(spec: &BuildSpec, slot: &str) -> Option<f64> {
    let trimmed = slot.trim();
    if !is_flask_or_charm_slot(trimmed) {
        return None;
    }
    let item = spec
        .items
        .iter()
        .find(|it| item_slot_matches(it.slot.as_deref(), trimmed))?;
    let stored_slot = item.slot.as_deref()?;
    spec.uptime_claims
        .iter()
        .find(|c| claim_matches_item(c, &item.key, stored_slot))
        .map(|c| c.uptime)
}

pub(crate) fn clear_slot_uptime_claims(spec: &mut BuildSpec, slot: &str) {
    let trimmed = slot.trim();
    if !is_flask_or_charm_slot(trimmed) {
        return;
    }
    let targets: Vec<(String, String)> = spec
        .items
        .iter()
        .filter(|it| item_slot_matches(it.slot.as_deref(), trimmed))
        .filter_map(|it| Some((it.key.clone(), it.slot.clone()?)))
        .collect();
    if targets.is_empty() {
        return;
    }
    spec.uptime_claims.retain(|c| {
        !targets
            .iter()
            .any(|(key, stored_slot)| claim_matches_item(c, key, stored_slot))
    });
}
