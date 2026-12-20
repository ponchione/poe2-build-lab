use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::{CharacterProfile, CharacterSummary};
use crate::copilot::{
    DeathLogEntry, ItemEvalReport, LootEvalRecord, LootEvalVerdict, QuestTrackerView,
};
use crate::export::ExportWarning;
use crate::guardrails::AuditReport;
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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateCharacterRequest {
    pub slug: String,
    pub display_name: Option<String>,
    pub class: Option<String>,
    pub ascendancy: Option<String>,
    pub league: Option<String>,
    pub current_level: Option<u8>,
    pub current_milestone: Option<String>,
    pub guardrail_profile: Option<String>,
    pub from: Option<String>,
    pub tags: Vec<String>,
    pub notes: Option<String>,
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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PatchCharacterRequest {
    pub display_name: Option<String>,
    pub in_game_name: Option<String>,
    pub ascendancy: Option<String>,
    pub league: Option<String>,
    pub current_level: Option<u8>,
    pub current_milestone: Option<String>,
    pub guardrail_profile: Option<String>,
    pub active_spec: Option<String>,
    pub tags: Option<Vec<String>>,
    pub notes: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SearchQuery {
    pub q: String,
    pub kind: Option<String>,
    pub limit: Option<usize>,
    pub milestone: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SynergyQuery {
    pub mechanic: Option<String>,
    pub include_unverified: Option<bool>,
    pub limit: Option<usize>,
    pub milestone: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct GeometryQuery {
    pub class: Option<String>,
    pub ascendancy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OverviewQuery {
    pub milestone: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TreeStateAttributeChoices {
    pub str: Vec<u32>,
    pub dex: Vec<u32>,
    pub int: Vec<u32>,
}

pub type TreeSaveAttributes = TreeStateAttributeChoices;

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
    pub has_override: bool,
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    pub attributes: TreeStateAttributeChoices,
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
pub struct LiveSpiritGap {
    pub spirit: f64,
    pub reserved: f64,
    pub missing: f64,
    pub quests: Vec<SpiritQuestCandidate>,
    pub groups: Vec<SpiritGroupCandidate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpiritQuestCandidate {
    pub quest_id: String,
    pub info: String,
    pub area: String,
    pub act: u8,
    pub spirit: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpiritGroupCandidate {
    pub group_index: usize,
    pub label: String,
    pub spirit_cost: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub character: CharacterProfile,
    pub milestone: String,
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
    pub quest_tracker: QuestTrackerView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_spirit_gap: Option<LiveSpiritGap>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PreviewAddNode {
    pub id: u32,
    pub weapon_set: u8,
    pub attribute: Option<String>,
    pub variant_effect_id: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct EvalPreviewRequest {
    pub add_nodes: Vec<PreviewAddNode>,
    pub remove_nodes: Vec<u32>,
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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TreeSaveRequest {
    pub set0: Vec<u32>,
    pub weapon_set_1: Vec<u32>,
    pub weapon_set_2: Vec<u32>,
    pub weapon_set_3: Vec<u32>,
    pub ascendancy: Vec<u32>,
    pub attributes: Option<TreeSaveAttributes>,
    pub variants: BTreeMap<String, u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ItemEvalRequest {
    pub raw_text: String,
    pub slot: Option<String>,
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
    pub gem_id: Option<String>,
    pub gem_level: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SensitivityRequest {
    pub weapon_set: Option<u8>,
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
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PatchDeathLogRequest {
    pub damage_type: Option<String>,
    pub kind: Option<String>,
    pub source: Option<String>,
    pub area_mods: Option<Vec<String>>,
    pub notes: Option<String>,
}

fn default_hit_kind() -> String {
    "hit".to_string()
}
