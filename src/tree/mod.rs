pub mod graph;
mod graph_types;
pub(crate) mod item_effects;
pub mod legality;
mod pob_tree_sync;
pub mod steiner;
mod steiner_kmb;
pub mod weapon_set;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::buildspec::{InputFormat, load_buildspec_input};
use crate::config::{UpstreamPins, WorkspacePaths};

pub use graph::{
    AscendancyTreeInfo, ClassTreeInfo, GraphStats, PassiveGraph, PassiveNode, SkillOverride,
    VariantEffect, VariantRequirement,
};
pub use legality::{
    EngineTreeGrants, PointBudgetSummary, TreeValidationReport, TreeViolation, ViolationCode,
    validate_tree, validate_tree_inferred,
};
pub use steiner::{
    SteinerBackbone, SteinerError, SteinerOptions, solve_kmb_steiner_subgraph,
    solve_steiner_backbone,
};
pub use weapon_set::{
    LeafBranchCandidate, WeaponSetMoveKind, WeaponSetSplitMove, WeaponSetSplitOptions,
    WeaponSetSplitReport, WsExpansionBundle, enumerate_set0_leaf_branches,
    optimize_weapon_set_split,
};

/// Top-level JSON report emitted by `poe2lab check-tree <spec> [--milestone M] --json`
/// and shared with the MCP `check_tree` tool (`docs/AUDIT.md` L3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckTreeCliReport {
    pub input: String,
    pub input_format: InputFormat,
    pub upstream: UpstreamPins,
    pub engine_grants: EngineTreeGrants,
    #[serde(flatten)]
    pub report: TreeValidationReport,
}

/// Reusable tree legality check over any build input (TOML/JSON BuildSpec, PoB2 XML, or
/// PoB2 share code), loading milestone definitions from `profiles/milestones.toml` via
/// [`load_buildspec_input`] (`docs/AUDIT.md` M10, L3).
pub fn check_tree(
    paths: &WorkspacePaths,
    graph: &PassiveGraph,
    input: &str,
    milestone: Option<&str>,
    strict_ws_pool: bool,
) -> Result<CheckTreeCliReport> {
    let lock = paths.load_vendor_lock()?;
    let upstream = UpstreamPins::from_lock(&lock);
    let loaded = load_buildspec_input(input, milestone, Some(paths))?;
    let (engine_grants, report) = validate_tree_inferred(
        graph,
        &loaded.spec,
        &loaded.milestone_context,
        strict_ws_pool,
    );
    Ok(CheckTreeCliReport {
        input: loaded.source,
        input_format: loaded.format,
        upstream,
        engine_grants,
        report,
    })
}

pub(crate) mod raw_tree {
    use std::borrow::Cow;
    use std::collections::{BTreeMap, HashMap};
    use std::fmt;

    use serde::de::{self, IgnoredAny, MapAccess, Visitor};
    use serde::{Deserialize, Deserializer};

    #[derive(Debug, Deserialize)]
    pub(crate) struct RawSkilltreeExport {
        pub(crate) classes: Vec<RawSkilltreeClass>,
        #[serde(default)]
        pub(crate) groups: HashMap<u32, RawSkilltreeGroup>,
        #[serde(deserialize_with = "deserialize_real_nodes")]
        pub(crate) nodes: Vec<(u32, RawPassiveNode)>,
        #[serde(default, rename = "skillOverrides")]
        pub(crate) skill_overrides: HashMap<u32, RawSkillOverride>,
    }

    #[derive(Debug, Deserialize)]
    pub(crate) struct RawSkilltreeGroup {
        pub(crate) x: f64,
        pub(crate) y: f64,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub(crate) struct RawSkillOverride {
        pub(crate) id: Option<String>,
        pub(crate) name: Option<String>,
        pub(crate) ascendancy_id: Option<String>,
        pub(crate) is_notable: Option<bool>,
        pub(crate) is_multiple_choice_option: Option<bool>,
        pub(crate) granted_passive_points: Option<FlexU32>,
        pub(crate) stats: Vec<String>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub(crate) struct RawVariantEffect {
        pub(crate) effect: Option<FlexU32>,
        pub(crate) name: Option<String>,
        pub(crate) stats: Option<Vec<String>>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub(crate) struct RawUnlockConstraint {
        pub(crate) ascendancy: Option<String>,
        pub(crate) nodes: Vec<FlexU32>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub(crate) struct RawPassiveNode {
        pub(crate) id: Option<String>,
        pub(crate) name: String,
        pub(crate) ascendancy_id: Option<String>,
        pub(crate) class_start_index: Option<FlexU32List>,
        pub(crate) is_ascendancy_start: bool,
        pub(crate) is_notable: bool,
        pub(crate) is_keystone: bool,
        pub(crate) is_jewel_socket: bool,
        pub(crate) is_mastery: bool,
        pub(crate) is_generic_attribute: bool,
        pub(crate) is_blighted: bool,
        pub(crate) is_free: bool,
        pub(crate) is_multiple_choice: bool,
        pub(crate) is_multiple_choice_option: bool,
        pub(crate) multiple_choice_parent: Option<FlexU32>,
        pub(crate) is_multiple_choice_variant: bool,
        pub(crate) variant_effects: Vec<RawVariantEffect>,
        pub(crate) unlock_constraint: Option<RawUnlockConstraint>,
        pub(crate) granted_passive_points: Option<FlexU32>,
        pub(crate) weapon_passive_points_granted: Option<FlexU32>,
        pub(crate) passive_points_granted: Option<i32>,
        pub(crate) stats: Vec<String>,
        pub(crate) recipe: Vec<String>,
        pub(crate) x: Option<f64>,
        pub(crate) y: Option<f64>,
        #[serde(rename = "in")]
        pub(crate) in_edges: Vec<FlexU32>,
        #[serde(rename = "out")]
        pub(crate) out_edges: Vec<FlexU32>,
        pub(crate) group: Option<FlexU32>,
        pub(crate) orbit: Option<FlexU32>,
        pub(crate) orbit_index: Option<FlexU32>,
    }

    #[derive(Debug, Deserialize)]
    pub(crate) struct RawSkilltreeClass {
        pub(crate) name: String,
        #[serde(default)]
        pub(crate) base_str: u32,
        #[serde(default)]
        pub(crate) base_dex: u32,
        #[serde(default)]
        pub(crate) base_int: u32,
        #[serde(default)]
        pub(crate) ascendancies: Vec<RawSkilltreeAscendancy>,
        #[serde(default, rename = "overridePairs")]
        pub(crate) override_pairs: Option<FlexOverridePairs>,
    }

    #[derive(Debug, Deserialize)]
    pub(crate) struct RawSkilltreeAscendancy {
        pub(crate) id: String,
        #[serde(default)]
        pub(crate) name: Option<String>,
        #[serde(default, rename = "overridePairs")]
        pub(crate) override_pairs: Option<FlexOverridePairs>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    pub(crate) enum FlexU32 {
        Num(u64),
        Str(String),
    }

    impl FlexU32 {
        #[inline]
        pub(crate) fn to_u32(&self) -> Option<u32> {
            match self {
                Self::Num(n) => u32::try_from(*n).ok(),
                Self::Str(s) => s.parse::<u32>().ok(),
            }
        }
    }

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    pub(crate) enum FlexU32List {
        One(FlexU32),
        Many(Vec<FlexU32>),
    }

    impl FlexU32List {
        pub(crate) fn into_vec(self) -> Vec<u32> {
            match self {
                Self::One(v) => v.to_u32().into_iter().collect(),
                Self::Many(vs) => vs.into_iter().filter_map(|v| v.to_u32()).collect(),
            }
        }
    }

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    pub(crate) enum FlexOverridePairs {
        Map(BTreeMap<String, FlexU32>),
        Empty(Vec<IgnoredAny>),
    }

    impl FlexOverridePairs {
        pub(crate) fn into_pairs(self) -> anyhow::Result<BTreeMap<String, u32>> {
            match self {
                Self::Map(m) => {
                    let mut out = BTreeMap::new();
                    for (k, v) in m {
                        let id = v
                            .to_u32()
                            .ok_or_else(|| anyhow::anyhow!("invalid override id for '{k}'"))?;
                        out.insert(k, id);
                    }
                    Ok(out)
                }
                Self::Empty(v) if v.is_empty() => Ok(BTreeMap::new()),
                Self::Empty(_) => {
                    anyhow::bail!("expected object or empty array for overridePairs")
                }
            }
        }
    }

    fn deserialize_real_nodes<'de, D>(
        deserializer: D,
    ) -> std::result::Result<Vec<(u32, RawPassiveNode)>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct NodesVisitor;
        impl<'de> Visitor<'de> for NodesVisitor {
            type Value = Vec<(u32, RawPassiveNode)>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of passive nodes")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut out = Vec::with_capacity(map.size_hint().unwrap_or(5600));
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "root" {
                        let _ = map.next_value::<IgnoredAny>()?;
                        continue;
                    }
                    let node = map.next_value::<RawPassiveNode>()?;
                    if node.id.is_none() {
                        continue;
                    }
                    let skill_id: u32 = key.parse().map_err(|_| {
                        de::Error::custom(format!("non-numeric real passive node key '{key}'"))
                    })?;
                    out.push((skill_id, node));
                }
                Ok(out)
            }
        }
        deserializer.deserialize_map(NodesVisitor)
    }

    pub(crate) const POB_ORBIT_RADII: [f64; 10] = [
        0.0, 82.0, 162.0, 335.0, 493.0, 662.0, 846.0, 251.0, 1080.0, 1322.0,
    ];

    pub(crate) const POB_JEWEL_DISTANCE_MULTIPLIER: f64 = 0.84;

    pub(crate) const POB_JEWEL_RADII: [(f64, f64); 16] = [
        (0.0, 1000.0),
        (0.0, 1150.0),
        (0.0, 1300.0),
        (0.0, 1500.0),
        (650.0, 950.0),
        (800.0, 1100.0),
        (950.0, 1250.0),
        (1100.0, 1400.0),
        (1250.0, 1550.0),
        (1400.0, 1700.0),
        (1650.0, 1950.0),
        (1800.0, 2100.0),
        (0.0, 1400.0),
        (0.0, 1610.0),
        (0.0, 1820.0),
        (0.0, 2100.0),
    ];

    pub(crate) const VOICES_SINISTER_SOCKET_ALIASES: [&str; 5] = [
        "voices_jewel_slot1",
        "voices_jewel_slot2",
        "voices_jewel_slot3__",
        "voices_jewel_slot4",
        "voices_jewel_slot5",
    ];

    pub(crate) fn calc_orbit_angles(nodes_in_orbit: u32) -> Vec<f64> {
        match nodes_in_orbit {
            16 => [
                0.0_f64, 30.0, 45.0, 60.0, 90.0, 120.0, 135.0, 150.0, 180.0, 210.0, 225.0, 240.0,
                270.0, 300.0, 315.0, 330.0,
            ]
            .into_iter()
            .map(f64::to_radians)
            .collect(),
            40 => [
                0.0_f64, 10.0, 20.0, 30.0, 40.0, 45.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0,
                120.0, 130.0, 135.0, 140.0, 150.0, 160.0, 170.0, 180.0, 190.0, 200.0, 210.0, 220.0,
                225.0, 230.0, 240.0, 250.0, 260.0, 270.0, 280.0, 290.0, 300.0, 310.0, 315.0, 320.0,
                330.0, 340.0, 350.0,
            ]
            .into_iter()
            .map(f64::to_radians)
            .collect(),
            n => (0..=n)
                .map(|i| (360.0 * f64::from(i) / f64::from(n)).to_radians())
                .collect(),
        }
    }

    pub(crate) fn has_additional_weapon_set_stat(clean_stats: &[String]) -> bool {
        clean_stats.iter().any(|entry| {
            entry.lines().any(|line| {
                line.trim()
                    .eq_ignore_ascii_case("Gain an additional Weapon Set")
            })
        })
    }

    pub(crate) fn extract_allocate_from_keystone_radius(clean_stats: &[String]) -> Option<usize> {
        const PREFIX: &str = "non-keystone passive skills in ";
        const SUFFIX: &str = " radius of allocated keystone passive skills can be allocated without being connected to your tree";
        for entry in clean_stats {
            for raw_line in entry.lines() {
                let line = raw_line.trim();
                if line.len() <= PREFIX.len() + SUFFIX.len()
                    || !line.as_bytes()[0].eq_ignore_ascii_case(&b'n')
                {
                    continue;
                }
                let suffix_start = line.len() - SUFFIX.len();
                if line.is_char_boundary(PREFIX.len())
                    && line.is_char_boundary(suffix_start)
                    && line[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
                    && line[suffix_start..].eq_ignore_ascii_case(SUFFIX)
                    && let Some(idx) = super::PassiveGraph::jewel_radius_index_for_label(
                        &line[PREFIX.len()..suffix_start],
                    )
                {
                    return Some(idx);
                }
            }
        }
        None
    }

    pub(crate) fn extract_alternate_class_starts(clean_stats: &[String]) -> Vec<String> {
        const P1: &str = "can allocate passive skills from the ";
        const P2: &str = "can allocate passives from the ";
        const SUF: &str = "'s starting point";
        let mut out = Vec::new();
        for entry in clean_stats {
            for raw_line in entry.lines() {
                let line = raw_line.trim();
                if line.len() <= P2.len() + SUF.len()
                    || !line.as_bytes()[0].eq_ignore_ascii_case(&b'c')
                {
                    continue;
                }
                let suffix_start = line.len() - SUF.len();
                if !line.is_char_boundary(suffix_start)
                    || !line[suffix_start..].eq_ignore_ascii_case(SUF)
                {
                    continue;
                }
                let prefix_len = if line.len() > P1.len() + SUF.len()
                    && line.is_char_boundary(P1.len())
                    && line[..P1.len()].eq_ignore_ascii_case(P1)
                {
                    P1.len()
                } else if line.is_char_boundary(P2.len())
                    && line[..P2.len()].eq_ignore_ascii_case(P2)
                {
                    P2.len()
                } else {
                    continue;
                };
                let class_raw = &line[prefix_len..suffix_start];
                if !class_raw.is_empty() {
                    let class_lower = class_raw.to_ascii_lowercase();
                    let mut chars = class_lower.chars();
                    if let Some(first) = chars.next() {
                        let cap = first.to_uppercase().to_string() + chars.as_str();
                        if !out.contains(&cap) {
                            out.push(cap);
                        }
                    }
                }
            }
        }
        out
    }
}
