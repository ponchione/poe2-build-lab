use std::collections::BTreeMap;
use std::path::PathBuf;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::buildspec::BuildSpec;
use crate::character::{CharacterProfile, CharacterSummary};
use crate::copilot::{DeathLogEntry, ItemEvalReport, LootEvalRecord, LootEvalVerdict};
use crate::export::ExportWarning;
use crate::guardrails::{AuditReport, MilestoneVariantSource};
use crate::pob::OutputScalar;
use crate::tree::TreeViolation;
use crate::ui::skill_roadmap::SkillRoadmapView;
use crate::ui::tree_progression::TreeProgressionView;

#[derive(Debug, Clone)]
pub(crate) struct LoggedApiError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    TreeIllegal {
        message: String,
        violations: Vec<TreeViolation>,
    },
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

fn json_error_response(status: StatusCode, code: &'static str, message: String) -> Response {
    let mut resp = (
        status,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response();
    resp.extensions_mut()
        .insert(LoggedApiError { code, message });
    resp
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(msg) => {
                json_error_response(StatusCode::BAD_REQUEST, "BAD_REQUEST", msg)
            }
            Self::NotFound(msg) => json_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", msg),
            Self::Conflict(msg) => json_error_response(StatusCode::CONFLICT, "CONFLICT", msg),
            Self::TreeIllegal {
                message,
                violations,
            } => {
                let mut resp = (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({ "error": message, "code": "TREE_ILLEGAL", "legal": false, "violations": violations })),
                )
                    .into_response();
                resp.extensions_mut().insert(LoggedApiError {
                    code: "TREE_ILLEGAL",
                    message,
                });
                resp
            }
            Self::Internal(err) => json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                format!("{err:#}"),
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub pob2_rev: String,
    pub skilltree_rev: String,
    pub active_character: Option<String>,
    pub server_version: String,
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
pub struct GeometryQuery {
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OverviewQuery {
    #[serde(default)]
    pub spec: Option<String>,
    #[serde(default)]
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

#[derive(Debug, Deserialize)]
pub struct SupportsRequest {
    #[serde(default)]
    pub group_index: Option<usize>,
    #[serde(default)]
    pub top: Option<usize>,
    #[serde(default)]
    pub milestone: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SensitivityRequest {
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub struct ExportRequest {
    #[serde(default)]
    pub install: bool,
    #[serde(default)]
    pub create_dir: bool,
    #[serde(default)]
    pub install_dir: Option<PathBuf>,
    #[serde(default)]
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
