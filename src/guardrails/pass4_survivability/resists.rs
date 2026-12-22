use serde::{Deserialize, Serialize};

use crate::guardrails::profiles::SurvivabilityFloors;
use crate::guardrails::types::AuditFinding;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResistCheck {
    pub damage_type: String,
    pub resist: f64,
    pub cap: f64,
    pub missing_resist: f64,
    pub overcap: f64,
    pub capped: bool,
    /// Lowest resistance the milestone accepts, set by [`check_resist_floors`] with `passed`.
    pub floor: f64,
    pub passed: bool,
}

pub(crate) fn check_resist_floors(
    pass: u8,
    swap_ws: Option<u8>,
    resists: &mut [ResistCheck],
    chaos_inoculation: bool,
    floors: &SurvivabilityFloors,
    findings: &mut Vec<AuditFinding>,
) -> bool {
    let before = findings.len();
    let (prefix, verb) = match swap_ws {
        Some(ws) => (format!("Weapon Set {ws}: "), "drops to"),
        None => (String::new(), "is"),
    };
    let code_for = |normal: &'static str| {
        if swap_ws.is_some() {
            "SWAP_RESIST_FLOOR_FAILED"
        } else {
            normal
        }
    };

    let check_one = |rc: &ResistCheck,
                     require_cap: bool,
                     min_floor: f64,
                     uncapped_code: &'static str,
                     floor_code: &'static str,
                     tail: &str|
     -> Option<AuditFinding> {
        if require_cap {
            (!rc.capped).then(|| {
                AuditFinding::error(
                    pass,
                    code_for(uncapped_code),
                    format!(
                        "{prefix}{} Resistance {verb} {:.0}% (missing {:.0}% to engine cap {:.0}%){tail}",
                        rc.damage_type, rc.resist, rc.missing_resist, rc.cap
                    ),
                )
            })
        } else {
            (rc.resist + 1e-6 < min_floor).then(|| {
                AuditFinding::error(
                    pass,
                    code_for(floor_code),
                    format!(
                        "{prefix}{} Resistance {verb} {:.0}%, below milestone floor {:.0}%",
                        rc.damage_type, rc.resist, min_floor
                    ),
                )
            })
        }
    };

    for rc in &mut resists[..3] {
        let rc_before = findings.len();
        findings.extend(check_one(
            rc,
            floors.elem_capped,
            floors.elem_resist_min,
            "UNCAPPED_ELEMENTAL_RESIST",
            "BELOW_ELEMENTAL_RESIST_FLOOR",
            "",
        ));
        if floors.elem_overcap_min > 0.0 && rc.overcap + 1e-6 < floors.elem_overcap_min {
            findings.push(AuditFinding::error(
                pass,
                code_for("BELOW_ELEMENTAL_OVERCAP_FLOOR"),
                format!(
                    "{prefix}{} Resistance overcap {verb} +{:.0}%, below required +{:.0}%",
                    rc.damage_type, rc.overcap, floors.elem_overcap_min
                ),
            ));
        }
        rc.floor = if floors.elem_capped {
            rc.cap
        } else {
            floors.elem_resist_min
        };
        rc.passed = findings.len() == rc_before;
    }

    if !chaos_inoculation {
        let tail = if swap_ws.is_some() {
            ""
        } else {
            " without Chaos Inoculation"
        };
        let rc = &mut resists[3];
        let rc_before = findings.len();
        findings.extend(check_one(
            rc,
            floors.chaos_capped_or_ci,
            floors.chaos_resist_min,
            "UNCAPPED_CHAOS_RESIST",
            "BELOW_CHAOS_RESIST_FLOOR",
            tail,
        ));
        rc.floor = if floors.chaos_capped_or_ci {
            rc.cap
        } else {
            floors.chaos_resist_min
        };
        rc.passed = findings.len() == rc_before;
    }
    findings.len() == before
}

pub(crate) fn build_resist_check(
    damage_type: &str,
    resist: f64,
    missing_resist: f64,
    overcap: f64,
    force_capped: bool,
) -> ResistCheck {
    ResistCheck {
        damage_type: damage_type.to_string(),
        resist,
        cap: resist + missing_resist,
        missing_resist,
        overcap,
        capped: force_capped || missing_resist <= 1e-6,
        floor: 0.0,
        passed: true,
    }
}
