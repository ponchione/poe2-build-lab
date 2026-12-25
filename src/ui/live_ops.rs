use std::sync::MutexGuard;

use anyhow::Context;
use serde_json::{Value, json};

use crate::buildspec::{BuildSpec, MilestoneContext, buildspec_to_xml};
use crate::character::validate::non_empty_trimmed;
use crate::character::{
    CharacterProfile, LiveInitMode, LiveSkillAction, LiveTreeToggleParams, LoggedAllocation,
    apply_live_skill_action, apply_live_tree_toggle, apply_logged_passive_allocations,
    build_fresh_live_spec, build_from_planned_live_spec, character_dir, live_spec_file_path,
    load_live_spec, write_live_spec_atomic,
};
use crate::guardrails::fit_derived_spirit;
use crate::pob::{ValidSlotsResult, WorkerError};
use crate::tree::{PassiveGraph, validate_tree_inferred};

use super::api::{
    ApiError, AppState, OverviewResponse, compute_overview_sync, lock_scan_supervisor,
    resolve_character, resolve_live_spec, resolve_ui_milestone_spec,
};
use super::live_attributes::update_confirmed_attributes;
use super::live_routes::{LiveInitRequest, LiveSkillsRequest, LiveTreeRequest};

/// One edit of a character's `live.toml`, holding [`AppState::lock_live_writes`] from read to
/// write.
pub(super) struct LiveEdit<'a> {
    state: &'a AppState,
    guard: MutexGuard<'a, ()>,
    pub(super) slug: String,
    pub(super) profile: CharacterProfile,
    pub(super) ms_ctx: MilestoneContext,
}

impl<'a> LiveEdit<'a> {
    /// Starts an edit of the live sheet, creating a fresh one when it is missing.
    pub(super) fn open(state: &'a AppState, slug: &str) -> Result<Self, ApiError> {
        let guard = state.lock_live_writes();
        let (slug, profile, _) = resolve_live_spec(state, slug)?;
        Self::new(state, guard, slug, profile)
    }

    fn new(
        state: &'a AppState,
        guard: MutexGuard<'a, ()>,
        slug: String,
        profile: CharacterProfile,
    ) -> Result<Self, ApiError> {
        let ms_ctx = state
            .resources()
            .milestones
            .get(&profile.current_milestone)
            .map_err(ApiError::bad_request)?
            .to_milestone_context();
        Ok(Self {
            state,
            guard,
            slug,
            profile,
            ms_ctx,
        })
    }

    pub(super) fn read_spec(&self) -> Result<BuildSpec, ApiError> {
        let live_path = live_spec_file_path(&self.state.paths, &self.slug)?;
        let mut spec = BuildSpec::from_file(&live_path).map_err(ApiError::bad_request)?;
        self.ms_ctx.strip_milestone_env_config(&mut spec.config);
        Ok(spec)
    }

    pub(super) fn require_legal_tree(
        &self,
        graph: &PassiveGraph,
        spec: &BuildSpec,
    ) -> Result<(), ApiError> {
        let (_, validation) = validate_tree_inferred(graph, spec, &self.ms_ctx, false);
        let violations = validation.violations;
        match violations.first().map(|v| v.message.clone()) {
            Some(message) => Err(ApiError::TreeIllegal {
                message,
                violations,
            }),
            None => Ok(()),
        }
    }

    /// Loads the edited sheet into PoB2 and rejects the edit when PoB2 drops any of it.
    pub(super) fn validate(&self, spec: &BuildSpec, label: &str) -> Result<(), ApiError> {
        let xml = buildspec_to_xml(spec, &self.ms_ctx)
            .with_context(|| format!("failed to render XML for {label}"))?;
        let mut sup = lock_scan_supervisor(self.state)?;
        sup.ensure_loaded_xml(&xml).map_err(|e| match e {
            WorkerError::AppliedStateMismatch { report, .. } => ApiError::BadRequest(format!(
                "PoB2 rejected {label}: {}",
                report.mismatch_summary()
            )),
            other => ApiError::Internal(anyhow::anyhow!(
                "PoB2 worker failed validating {label}: {other}"
            )),
        })?;
        Ok(())
    }

    /// Asks PoB2 which slots of the live sheet can hold `item_raw`.
    pub(super) fn valid_slots(
        &self,
        spec: &BuildSpec,
        item_raw: &str,
        purpose: &str,
    ) -> Result<ValidSlotsResult, ApiError> {
        let xml = buildspec_to_xml(spec, &self.ms_ctx)
            .with_context(|| format!("failed to render live XML before {purpose}"))?;
        let mut sup = lock_scan_supervisor(self.state)?;
        sup.ensure_loaded_xml(&xml)
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("PoB2 load failed: {e}")))?;
        sup.valid_slots(item_raw)
            .map_err(|e| ApiError::BadRequest(format!("PoB2 failed to parse item: {e}")))
    }

    pub(super) fn save(&self, spec: &BuildSpec) -> Result<(), ApiError> {
        let _guard = self.state.builds_gate.begin_internal_write();
        write_live_spec_atomic(&self.state.paths, &self.slug, spec)?;
        Ok(())
    }

    /// Saves a validated edit and tells open pages about it.
    pub(super) fn publish(self, spec: &BuildSpec, mut event: Value) -> Result<String, ApiError> {
        self.save(spec)?;
        drop(self.guard);
        self.state.invalidate_character_caches(&self.slug);
        event["slug"] = json!(self.slug);
        self.state.companion.broadcast_json("live_updated", &event);
        Ok(self.slug)
    }

    /// Publishes the edit and returns the recomputed overview.
    pub(super) fn finish(
        self,
        spec: &BuildSpec,
        compare_milestone: Option<&str>,
        event: Value,
    ) -> Result<OverviewResponse, ApiError> {
        let state = self.state;
        let slug = self.publish(spec, event)?;
        compute_overview_sync(state, &slug, compare_milestone)
    }
}

pub(crate) fn init_live_spec_sync(
    state: &AppState,
    slug: &str,
    body: LiveInitRequest,
) -> Result<OverviewResponse, ApiError> {
    let guard = state.lock_live_writes();
    let (slug, profile) = resolve_character(&state.paths, slug)?;
    let edit = LiveEdit::new(state, guard, slug, profile)?;
    let live_milestone = &edit.profile.current_milestone;
    let res = state.resources();
    let planned_path = character_dir(&state.paths, &edit.slug)?.join("spec.toml");

    let mut live_spec = match body.mode {
        LiveInitMode::Fresh => {
            build_fresh_live_spec(&edit.profile, live_milestone).map_err(ApiError::bad_request)?
        }
        LiveInitMode::FromPlanned => {
            if !planned_path.is_file() {
                return Err(ApiError::NotFound(format!(
                    "planned spec '{}' not found for character '{}'",
                    planned_path.display(),
                    edit.slug
                )));
            }
            let resolved = resolve_ui_milestone_spec(
                state,
                &res,
                &edit.profile,
                &planned_path,
                "planned",
                live_milestone,
            )?;
            let live_ascendancy = load_live_spec(&state.paths, &edit.slug)
                .ok()
                .flatten()
                .map(|live| live.character.ascendancy)
                .unwrap_or_default();
            let mut live_spec = build_from_planned_live_spec(
                &edit.profile,
                &live_ascendancy,
                &resolved.spec,
                res.milestones
                    .get(live_milestone)
                    .map_err(ApiError::bad_request)?,
                &res.graph,
            )
            .map_err(ApiError::bad_request)?;
            if resolved.skills_derived {
                let db = res.db_pool.checkout()?;
                let mut sup = lock_scan_supervisor(state)?;
                fit_derived_spirit(&mut sup, &res.keys, &mut live_spec, &edit.ms_ctx, &db)
                    .map_err(ApiError::bad_request)?;
            }
            live_spec
        }
    };
    edit.ms_ctx
        .strip_milestone_env_config(&mut live_spec.config);
    edit.validate(&live_spec, "initialized live spec")?;
    let event = json!({
        "kind": "init",
        "mode": body.mode,
        "level": live_spec.character.level,
        "milestone": live_milestone,
    });
    edit.finish(&live_spec, body.milestone.as_deref(), event)
}

pub(crate) fn save_live_tree_sync(
    state: &AppState,
    slug: &str,
    body: LiveTreeRequest,
) -> Result<OverviewResponse, ApiError> {
    let edit = LiveEdit::open(state, slug)?;
    let res = state.resources();
    let mut spec = edit.read_spec()?;

    let planned_path = character_dir(&state.paths, &edit.slug)?.join("spec.toml");
    let pending_retry = state.companion.pending_tree_resync_for(&edit.slug);
    let planned = BuildSpec::from_file(&planned_path).ok();
    let toggle = body.toggle_node;
    apply_live_tree_toggle(
        &mut spec,
        planned.as_ref(),
        &res.graph,
        LiveTreeToggleParams {
            node_id: toggle.node_id,
            allocated: toggle.allocated,
            pool: toggle.pool.as_deref(),
            attribute: toggle.attribute.as_deref(),
            variant_effect_id: toggle.variant_effect_id,
        },
    )
    .map_err(ApiError::bad_request)?;
    let confirmed_attribute =
        toggle.allocated && non_empty_trimmed(toggle.attribute.as_deref()).is_some();

    let (placed_retry_sids, retry_provisional) = if let Some(pending) = pending_retry {
        let logged: Vec<LoggedAllocation> = pending
            .passives
            .into_iter()
            .map(|p| LoggedAllocation {
                string_id: p.string_id,
                after_cursor: false,
            })
            .collect();
        let outcome = apply_logged_passive_allocations(
            &mut spec,
            planned.as_ref(),
            &res.graph,
            &edit.ms_ctx,
            &logged,
        );
        (outcome.applied, outcome.provisional)
    } else {
        (Vec::new(), Vec::new())
    };

    edit.require_legal_tree(&res.graph, &spec)?;
    edit.validate(&spec, "live passive tree")?;
    if confirmed_attribute || !toggle.allocated || !retry_provisional.is_empty() {
        let add_ids: &[u32] = if confirmed_attribute {
            &[toggle.node_id]
        } else {
            &[]
        };
        update_confirmed_attributes(
            state,
            &edit.slug,
            add_ids,
            &retry_provisional,
            &spec,
            &res.graph,
        )?;
    }
    if !placed_retry_sids.is_empty() {
        state
            .companion
            .remove_placed_tree_resync_passives(&edit.slug, &placed_retry_sids);
    }
    edit.finish(&spec, body.milestone.as_deref(), json!({ "kind": "tree" }))
}

pub(crate) fn update_live_skills_sync(
    state: &AppState,
    slug: &str,
    body: LiveSkillsRequest,
) -> Result<OverviewResponse, ApiError> {
    let clean_slug = save_live_skills_sync(state, slug, body.action)?;
    compute_overview_sync(state, &clean_slug, body.milestone.as_deref())
}

/// Applies a live skill edit without recomputing the overview, and returns the character's slug.
pub(crate) fn save_live_skills_sync(
    state: &AppState,
    slug: &str,
    action: LiveSkillAction,
) -> Result<String, ApiError> {
    let edit = LiveEdit::open(state, slug)?;
    let live_milestone = edit.profile.current_milestone.as_str();
    let res = state.resources();
    let step_ms = match &action {
        LiveSkillAction::ApplyRoadmapStep {
            step_id, milestone, ..
        } => non_empty_trimmed(milestone.as_deref())
            .or_else(|| step_id.trim().split(':').next())
            .filter(|m| res.milestones.get(m).is_ok())
            .unwrap_or(live_milestone),
        _ => live_milestone,
    };
    let ms_profile = res.milestones.get(step_ms).map_err(ApiError::bad_request)?;

    let planned_path = character_dir(&state.paths, &edit.slug)?.join("spec.toml");
    let planned_ms_spec = planned_path
        .is_file()
        .then(|| {
            resolve_ui_milestone_spec(
                state,
                &res,
                &edit.profile,
                &planned_path,
                "planned",
                step_ms,
            )
        })
        .and_then(|resolved| Some(resolved.ok()?.spec));

    let mut spec = edit.read_spec()?;
    {
        let db = res.db_pool.checkout()?;
        apply_live_skill_action(&mut spec, planned_ms_spec.as_ref(), ms_profile, &db, action)
            .map_err(ApiError::bad_request)?;
    }

    edit.validate(&spec, "live skill update")?;
    edit.publish(&spec, json!({ "kind": "skills" }))
}
