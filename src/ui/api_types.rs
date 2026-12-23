use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::{CharacterProfile, CharacterSummary};
use crate::copilot::{ItemEvalReport, LootEvalRecord, LootEvalVerdict, QuestTrackerView};
use crate::export::ExportWarning;
use crate::guardrails::AuditReport;
use crate::pob::OutputScalar;
use crate::pob::headline::HeadlineStats;
use crate::ui::companion::PendingTreeResync;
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
pub struct GeometryQuery {
    pub class: Option<String>,
    pub ascendancy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OverviewQuery {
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
    pub jewels: BTreeMap<String, String>,
    pub allocation_order: Vec<u32>,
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
pub struct UnconfirmedAttribute {
    pub node_id: u32,
    pub string_id: String,
    pub pool: String,
    pub current: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverviewResponse {
    pub character: CharacterProfile,
    pub milestone: String,
    pub spec: BuildSpec,
    pub tree_state: OverviewTreeState,
    pub staged_milestones: Vec<StagedMilestoneView>,
    pub skill_roadmap: SkillRoadmapView,
    pub tree_progression: TreeProgressionView,
    pub eval: OverviewEvalBlock,
    pub audit: Option<AuditReport>,
    pub quest_tracker: QuestTrackerView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_spirit_gap: Option<LiveSpiritGap>,
    pub unconfirmed_attributes: Vec<UnconfirmedAttribute>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_tree_out_of_sync: Option<PendingTreeResync>,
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
