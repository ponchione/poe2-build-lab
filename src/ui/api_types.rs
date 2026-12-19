use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::{CharacterProfile, CharacterSummary};
use crate::copilot::{
    DeathLogEntry, ItemEvalReport, LootEvalRecord, LootEvalVerdict, QuestTrackerView,
};
use crate::export::ExportWarning;
use crate::guardrails::{AuditReport, MilestoneVariantSource};
use crate::pob::OutputScalar;
use crate::tree::TreeViolation;
use crate::ui::skill_roadmap::SkillRoadmapView;
use crate::ui::tree_progression::TreeProgressionView;

#[derive(Debug, Clone, Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_character: Option<String>,
    pub server_version: String,
    pub boot_id: String,
    pub asset_rev: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CharactersListResponse {
    pub active_slug: Option<String>,
    pub characters: Vec<CharacterSummary>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCharacterRequest {
    pub slug: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    #[serde(default)]
    pub current_level: Option<u8>,
    #[serde(default)]
    pub current_milestone: Option<String>,
    #[serde(default)]
    pub guardrail_profile: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub activate: bool,
}

#[derive(Debug, Deserialize)]
pub struct SetActiveRequest {
    pub slug: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetActiveResponse {
    pub active_slug: String,
    pub character: CharacterProfile,
}

#[derive(Debug, Deserialize)]
pub struct PatchCharacterRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub in_game_name: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    #[serde(default)]
    pub current_level: Option<u8>,
    #[serde(default)]
    pub current_milestone: Option<String>,
    #[serde(default)]
    pub guardrail_profile: Option<String>,
    #[serde(default)]
    pub active_spec: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SynergyQuery {
    #[serde(default)]
    pub mechanic: Option<String>,
    #[serde(default)]
    pub include_unverified: Option<bool>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GeometryQuery {
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OverviewQuery {
    pub spec: Option<String>,
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TreeStateAttributeChoices {
    pub str: Vec<u32>,
    pub dex: Vec<u32>,
    pub int: Vec<u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OverviewTreeState {
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    pub anointed: Vec<u32>,
    pub attributes: TreeStateAttributeChoices,
    pub variants: BTreeMap<String, u32>,
    #[serde(default)]
    pub jewels: BTreeMap<String, String>,
    pub allocation_order: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveTreeDiffResponse {
    pub only_in_planned: Vec<u32>,
    pub only_in_live: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedMilestoneView {
    pub milestone: String,
    pub level: u8,
    #[serde(default)]
    pub has_override: bool,
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    #[serde(default)]
    pub attributes: TreeStateAttributeChoices,
    #[serde(default)]
    pub variants: BTreeMap<String, u32>,
    pub point_count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HeadlineStats {
    pub full_dps: f64,
    pub total_dps: f64,
    pub combined_dps: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub mana: f64,
    pub total_ehp: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: Option<f64>,
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
    pub mana_regen: f64,
    pub life_regen: f64,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    pub crit_chance: f64,
    pub crit_multi: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OverviewEvalBlock {
    pub headline: HeadlineStats,
    pub raw_outputs: BTreeMap<String, OutputScalar>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub character: CharacterProfile,
    pub spec_source: String,
    pub milestone: String,
    pub milestone_source: MilestoneVariantSource,
    pub spec: BuildSpec,
    pub tree_state: OverviewTreeState,
    pub live_tree_diff: Option<LiveTreeDiffResponse>,
    pub staged_milestones: Vec<StagedMilestoneView>,
    pub skill_roadmap: SkillRoadmapView,
    pub tree_progression: TreeProgressionView,
    pub eval: OverviewEvalBlock,
    pub audit: Option<AuditReport>,
    pub deaths: Vec<DeathLogEntry>,
    pub loot_evals: Vec<LootEvalRecord>,
    #[serde(default)]
    pub quest_tracker: QuestTrackerView,
}

#[derive(Debug, Deserialize)]
pub struct PreviewAddNode {
    pub id: u32,
    #[serde(default)]
    pub weapon_set: u8,
    #[serde(default)]
    pub attribute: Option<String>,
    #[serde(default)]
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct EvalPreviewRequest {
    #[serde(default)]
    pub add_nodes: Vec<PreviewAddNode>,
    #[serde(default)]
    pub remove_nodes: Vec<u32>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub spec_source: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EvalPreviewDeltas {
    pub full_dps: f64,
    pub full_dps_pct: f64,
    pub total_ehp: f64,
    pub total_ehp_pct: f64,
    pub phys_max_hit: f64,
    pub fire_max_hit: f64,
    pub cold_max_hit: f64,
    pub lightning_max_hit: f64,
    pub chaos_max_hit: f64,
    pub life: f64,
    pub energy_shield: f64,
    pub spirit_unreserved: f64,
    pub mana_unreserved: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalPreviewResponse {
    pub legal: bool,
    pub violations: Vec<TreeViolation>,
    pub points_delta: i64,
    pub deltas: EvalPreviewDeltas,
}

#[derive(Debug, Deserialize)]
pub struct TreeSaveAttributes {
    #[serde(default)]
    pub str: Vec<u32>,
    #[serde(default)]
    pub dex: Vec<u32>,
    #[serde(default)]
    pub int: Vec<u32>,
}

#[derive(Debug, Deserialize)]
pub struct TreeSaveRequest {
    #[serde(default)]
    pub set0: Vec<u32>,
    #[serde(default)]
    pub weapon_set_1: Vec<u32>,
    #[serde(default)]
    pub weapon_set_2: Vec<u32>,
    #[serde(default)]
    pub weapon_set_3: Vec<u32>,
    #[serde(default)]
    pub ascendancy: Vec<u32>,
    #[serde(default)]
    pub attributes: Option<TreeSaveAttributes>,
    #[serde(default)]
    pub variants: BTreeMap<String, u32>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub spec_source: Option<String>,
    #[serde(default)]
    pub auto_install: bool,
}

#[derive(Debug, Deserialize)]
pub struct ItemEvalRequest {
    pub raw_text: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub spec_source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemEvalUiResponse {
    pub verdict: LootEvalVerdict,
    pub report: ItemEvalReport,
    pub record: LootEvalRecord,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SupportsRequest {
    pub group_index: Option<usize>,
    pub replace_gem_index: Option<usize>,
    pub stat_set: Option<u32>,
    pub top: Option<usize>,
    pub milestone: Option<String>,
    pub spec_source: Option<String>,
    pub gem_id: Option<String>,
    pub gem_level: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SensitivityRequest {
    pub milestone: Option<String>,
    pub weapon_set: Option<u8>,
    pub spec_source: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExportRequest {
    pub install: bool,
    pub create_dir: bool,
    pub install_dir: Option<PathBuf>,
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportUiResponse {
    pub share_code: String,
    pub files: Vec<String>,
    pub installed_paths: Vec<String>,
    pub warnings: Vec<ExportWarning>,
}

#[derive(Debug, Deserialize)]
pub struct DeathLogRequest {
    pub damage_type: String,
    #[serde(default = "default_hit_kind")]
    pub kind: String,
    pub source: String,
    #[serde(default)]
    pub area_mods: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub spec_source: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PatchDeathLogRequest {
    #[serde(default)]
    pub damage_type: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub area_mods: Option<Vec<String>>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_hit_kind() -> String {
    "hit".to_string()
}
