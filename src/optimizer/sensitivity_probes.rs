use super::sensitivity::{ProbeCategory, SensitivityProbe};

const DEFAULT_PROBES: &[(&str, &str, ProbeCategory, &str, f64)] = &[
    (
        "life_100",
        "+100 Life",
        ProbeCategory::Defence,
        "+100 to maximum Life",
        100.0,
    ),
    (
        "es_50",
        "+50 Energy Shield",
        ProbeCategory::Defence,
        "+50 to maximum Energy Shield",
        50.0,
    ),
    (
        "armour_100",
        "+100 Armour",
        ProbeCategory::Defence,
        "+100 to Armour",
        100.0,
    ),
    (
        "evasion_100",
        "+100 Evasion",
        ProbeCategory::Defence,
        "+100 to Evasion Rating",
        100.0,
    ),
    (
        "deflection_10",
        "+10% Evasion as Deflection",
        ProbeCategory::Defence,
        "Gain Deflection Rating equal to 10% of Evasion Rating",
        10.0,
    ),
    (
        "all_elem_res_10",
        "+10% All Elemental Resistances",
        ProbeCategory::Defence,
        "+10% to all Elemental Resistances",
        10.0,
    ),
    (
        "chaos_res_10",
        "+10% Chaos Resistance",
        ProbeCategory::Defence,
        "+10% to Chaos Resistance",
        10.0,
    ),
    (
        "skill_level_1",
        "+1 Skill Level",
        ProbeCategory::Offence,
        "+1 to Level of all Skills",
        1.0,
    ),
    (
        "crit_chance_20",
        "+20% Critical Hit Chance",
        ProbeCategory::Offence,
        "20% increased Critical Hit Chance",
        20.0,
    ),
    (
        "crit_damage_20",
        "+20% Critical Damage Bonus",
        ProbeCategory::Offence,
        "20% increased Critical Damage Bonus",
        20.0,
    ),
    (
        "ailment_magnitude_15",
        "+15% Ailment Magnitude",
        ProbeCategory::Offence,
        "15% increased Magnitude of Ailments you inflict",
        15.0,
    ),
    (
        "spell_damage_20",
        "+20% Spell Damage",
        ProbeCategory::Offence,
        "20% increased Spell Damage",
        20.0,
    ),
    (
        "attack_damage_20",
        "+20% Attack Damage",
        ProbeCategory::Offence,
        "20% increased Attack Damage",
        20.0,
    ),
    (
        "elemental_damage_20",
        "+20% Elemental Damage",
        ProbeCategory::Offence,
        "20% increased Elemental Damage",
        20.0,
    ),
    (
        "physical_damage_20",
        "+20% Global Physical Damage",
        ProbeCategory::Offence,
        "20% increased Global Physical Damage",
        20.0,
    ),
    (
        "chaos_damage_20",
        "+20% Chaos Damage",
        ProbeCategory::Offence,
        "20% increased Chaos Damage",
        20.0,
    ),
    (
        "minion_damage_20",
        "+20% Minion Damage",
        ProbeCategory::Offence,
        "Minions deal 20% increased Damage",
        20.0,
    ),
    (
        "cast_speed_10",
        "+10% Cast Speed",
        ProbeCategory::Offence,
        "10% increased Cast Speed",
        10.0,
    ),
    (
        "attack_speed_10",
        "+10% Attack Speed",
        ProbeCategory::Offence,
        "10% increased Attack Speed",
        10.0,
    ),
    (
        "flat_phys_attacks_15",
        "+10-20 Flat Physical Damage to Attacks",
        ProbeCategory::Offence,
        "Adds 10 to 20 Physical Damage to Attacks",
        15.0,
    ),
    (
        "spirit_30",
        "+30 Spirit",
        ProbeCategory::Resource,
        "+30 to Spirit",
        30.0,
    ),
    (
        "mana_100",
        "+100 Mana",
        ProbeCategory::Resource,
        "+100 to maximum Mana",
        100.0,
    ),
    (
        "all_attributes_20",
        "+20 All Attributes",
        ProbeCategory::Resource,
        "+20 to all Attributes",
        20.0,
    ),
];

/// Returns the default PoE 2 v1.0 sensitivity probe set covering offensive, defensive, and
/// resource gear affixes (`+100 Armour`, `+100 Life`, `+1 Skill Level`, `+20% Crit`,
/// `+15% Ailment Magnitude`, and core PoE 2 1.0 scaling axes).
pub fn default_sensitivity_probes() -> Vec<SensitivityProbe> {
    DEFAULT_PROBES
        .iter()
        .map(
            |&(id, label, category, mod_line, unit_magnitude)| SensitivityProbe {
                id: id.to_string(),
                label: label.to_string(),
                category,
                mod_line: mod_line.to_string(),
                unit_magnitude,
            },
        )
        .collect()
}
