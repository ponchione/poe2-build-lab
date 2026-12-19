use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use crate::buildspec::BuildSpec;
use crate::guardrails::{AuditReport, MilestoneVariantSource};
use crate::pob::DeltaResult;

use super::api_pool::FileSig;
use super::{
    EvalPreviewDeltas, LiveTreeDiffResponse, OverviewEvalBlock, OverviewTreeState,
    StagedMilestoneView,
};
use crate::ui::skill_roadmap::SkillRoadmapView;
use crate::ui::tree_progression::TreeProgressionView;

const MAX_OVERVIEW_CACHE_ENTRIES: usize = 64;
const MAX_PREVIEW_CACHE_ENTRIES: usize = 32;

pub(super) const EVAL_PREVIEW_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "Life",
    "EnergyShield",
    "SpiritUnreserved",
    "ManaUnreserved",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct OverviewCacheKey {
    pub(super) slug: String,
    pub(super) spec_source: String,
    pub(super) effective_milestone: String,
    pub(super) guardrail_profile: String,
    pub(super) planned_spec_sig: Option<FileSig>,
    pub(super) live_spec_sig: Option<FileSig>,
    pub(super) sibling_override_sig: u64,
    pub(super) character_toml_sig: Option<FileSig>,
}

#[derive(Debug, Clone)]
pub(super) struct CachedOverviewCore {
    pub(super) milestone_source: MilestoneVariantSource,
    pub(super) spec: BuildSpec,
    pub(super) tree_state: OverviewTreeState,
    pub(super) live_tree_diff: Option<LiveTreeDiffResponse>,
    pub(super) staged_milestones: Vec<StagedMilestoneView>,
    pub(super) skill_roadmap: SkillRoadmapView,
    pub(super) tree_progression: TreeProgressionView,
    pub(super) eval: OverviewEvalBlock,
    pub(super) audit: Option<AuditReport>,
}

/// Thread-safe cache for expensive PoB2 overview computations, keyed by character file signatures.
pub(super) struct OverviewCache {
    entries: RwLock<HashMap<OverviewCacheKey, Arc<CachedOverviewCore>>>,
}

impl OverviewCache {
    pub(super) fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub(super) fn get(&self, key: &OverviewCacheKey) -> Option<Arc<CachedOverviewCore>> {
        self.entries
            .read()
            .ok()
            .and_then(|guard| guard.get(key).cloned())
    }

    pub(super) fn insert(&self, key: OverviewCacheKey, value: Arc<CachedOverviewCore>) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|existing, _| {
                !(existing.slug == key.slug
                    && existing.spec_source == key.spec_source
                    && existing.effective_milestone == key.effective_milestone
                    && existing.guardrail_profile == key.guardrail_profile)
            });
            if guard.len() >= MAX_OVERVIEW_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, value);
        }
    }

    pub(super) fn invalidate_slug(&self, slug: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|k, _| k.slug != slug);
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct PreviewBaselineKey {
    pub(super) base_xml_hash: u64,
    pub(super) base_xml_len: usize,
    pub(super) target_ws: u8,
    pub(super) primary_group: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PreviewMetrics {
    pub(super) full_dps: f64,
    pub(super) total_ehp: f64,
    pub(super) phys_max_hit: f64,
    pub(super) fire_max_hit: f64,
    pub(super) cold_max_hit: f64,
    pub(super) lightning_max_hit: f64,
    pub(super) chaos_max_hit: f64,
    pub(super) life: f64,
    pub(super) energy_shield: f64,
    pub(super) spirit_unreserved: f64,
    pub(super) mana_unreserved: f64,
}

impl PreviewMetrics {
    pub(super) fn from_delta(res: &DeltaResult) -> Self {
        let val = |key: &str| -> f64 { res.get_f64(key).filter(|v| v.is_finite()).unwrap_or(0.0) };
        Self {
            full_dps: val("FullDPS"),
            total_ehp: val("TotalEHP"),
            phys_max_hit: val("PhysicalMaximumHitTaken"),
            fire_max_hit: val("FireMaximumHitTaken"),
            cold_max_hit: val("ColdMaximumHitTaken"),
            lightning_max_hit: val("LightningMaximumHitTaken"),
            chaos_max_hit: val("ChaosMaximumHitTaken"),
            life: val("Life"),
            energy_shield: val("EnergyShield"),
            spirit_unreserved: val("SpiritUnreserved"),
            mana_unreserved: val("ManaUnreserved"),
        }
    }

    pub(super) fn deltas_from(self, base: Self) -> EvalPreviewDeltas {
        let pct = |base_v: f64, delta_v: f64| -> f64 {
            if base_v.abs() > 1e-9 {
                (delta_v / base_v.abs()) * 100.0
            } else {
                0.0
            }
        };
        let dps_delta = self.full_dps - base.full_dps;
        let ehp_delta = self.total_ehp - base.total_ehp;
        EvalPreviewDeltas {
            full_dps: dps_delta,
            full_dps_pct: pct(base.full_dps, dps_delta),
            total_ehp: ehp_delta,
            total_ehp_pct: pct(base.total_ehp, ehp_delta),
            phys_max_hit: self.phys_max_hit - base.phys_max_hit,
            fire_max_hit: self.fire_max_hit - base.fire_max_hit,
            cold_max_hit: self.cold_max_hit - base.cold_max_hit,
            lightning_max_hit: self.lightning_max_hit - base.lightning_max_hit,
            chaos_max_hit: self.chaos_max_hit - base.chaos_max_hit,
            life: self.life - base.life,
            energy_shield: self.energy_shield - base.energy_shield,
            spirit_unreserved: self.spirit_unreserved - base.spirit_unreserved,
            mana_unreserved: self.mana_unreserved - base.mana_unreserved,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CachedPreviewBaseline {
    pub(super) outputs: PreviewMetrics,
    pub(super) base_points_used: u32,
    pub(super) base_asc_points_used: u32,
    pub(super) base_spec_sig: Option<FileSig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct PreviewSpecKey {
    pub(super) spec_path: PathBuf,
    pub(super) milestone: String,
    pub(super) base_spec_sig: Option<FileSig>,
    pub(super) sibling_override_sig: u64,
}

#[derive(Debug, Clone)]
pub(super) struct CachedPreviewSpec {
    pub(super) base_spec: Arc<BuildSpec>,
    pub(super) base_xml: Arc<String>,
    pub(super) base_xml_hash: u64,
    pub(super) base_xml_len: usize,
    pub(super) base_points_used: u32,
    pub(super) base_asc_points_used: u32,
}

/// Thread-safe cache for Tier A eval-preview baselines so hover/click previews send 1 delta.
pub(super) struct PreviewBaselineCache {
    entries: RwLock<HashMap<PreviewBaselineKey, CachedPreviewBaseline>>,
    specs: RwLock<HashMap<PreviewSpecKey, CachedPreviewSpec>>,
}

impl PreviewBaselineCache {
    pub(super) fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            specs: RwLock::new(HashMap::new()),
        }
    }

    pub(super) fn get_spec(&self, key: &PreviewSpecKey) -> Option<CachedPreviewSpec> {
        self.specs.read().ok().and_then(|g| g.get(key).cloned())
    }

    pub(super) fn insert_spec(&self, key: PreviewSpecKey, val: CachedPreviewSpec) {
        if let Ok(mut guard) = self.specs.write() {
            if guard.len() >= MAX_PREVIEW_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, val);
        }
    }

    pub(super) fn get(
        &self,
        key: &PreviewBaselineKey,
        expected_sig: &Option<FileSig>,
    ) -> Option<CachedPreviewBaseline> {
        self.entries.read().ok().and_then(|guard| {
            let entry = guard.get(key)?;
            (entry.base_spec_sig == *expected_sig).then(|| entry.clone())
        })
    }

    pub(super) fn insert(&self, key: PreviewBaselineKey, value: CachedPreviewBaseline) {
        if let Ok(mut guard) = self.entries.write() {
            if guard.len() >= MAX_PREVIEW_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, value);
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
        if let Ok(mut guard) = self.specs.write() {
            guard.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use axum::http::{HeaderMap, HeaderValue, header};
    use tempfile::TempDir;

    use super::*;
    use crate::guardrails::has_sibling_milestone_override;
    use crate::pob::OutputScalar;
    use crate::ui::api::HeadlineStats;
    use crate::ui::api::api_pool::{file_sig, sibling_overrides_sig};
    use crate::ui::server::http_cache::{accepts_gzip, etag_matches, fnv1a_64};

    fn dummy_overview_core(full_dps: f64) -> CachedOverviewCore {
        let spec = BuildSpec::from_toml_str(
            "[character]\nclass = \"Witch\"\nascendancy = \"Witch2\"\nlevel = 90\n",
        )
        .unwrap();
        CachedOverviewCore {
            milestone_source: MilestoneVariantSource::TargetSpec,
            spec,
            tree_state: OverviewTreeState::default(),
            live_tree_diff: None,
            staged_milestones: Vec::new(),
            skill_roadmap: SkillRoadmapView::default(),
            tree_progression: TreeProgressionView::default(),
            eval: OverviewEvalBlock {
                headline: HeadlineStats {
                    full_dps,
                    ..Default::default()
                },
                ..Default::default()
            },
            audit: None,
        }
    }

    #[test]
    fn overview_and_preview_caches_hit_invalidate_and_match_keys() {
        let dir = TempDir::new().expect("tempdir");
        let spec_path = dir.path().join("spec.toml");
        let live_path = dir.path().join("live.toml");
        let char_path = dir.path().join("character.toml");
        fs::write(&spec_path, "v1").unwrap();
        fs::write(&char_path, "char").unwrap();

        let ov_cache = OverviewCache::new();
        let key_a = OverviewCacheKey {
            slug: "alpha".to_string(),
            spec_source: "planned".to_string(),
            effective_milestone: "endgame".to_string(),
            guardrail_profile: "balanced".to_string(),
            planned_spec_sig: file_sig(&spec_path),
            live_spec_sig: file_sig(&live_path),
            sibling_override_sig: sibling_overrides_sig(dir.path()),
            character_toml_sig: file_sig(&char_path),
        };
        let key_b = OverviewCacheKey {
            slug: "beta".to_string(),
            ..key_a.clone()
        };
        ov_cache.insert(key_a.clone(), Arc::new(dummy_overview_core(1000.0)));
        ov_cache.insert(key_b.clone(), Arc::new(dummy_overview_core(2000.0)));
        assert_eq!(ov_cache.get(&key_a).unwrap().eval.headline.full_dps, 1000.0);

        fs::write(&live_path, "live").unwrap();
        let key_a_live = OverviewCacheKey {
            live_spec_sig: file_sig(&live_path),
            ..key_a.clone()
        };
        assert!(ov_cache.get(&key_a_live).is_none());

        fs::write(dir.path().join("spec.act3.toml"), "[meta]\n").unwrap();
        assert_ne!(
            sibling_overrides_sig(dir.path()),
            key_a.sibling_override_sig
        );
        assert!(has_sibling_milestone_override(&spec_path, "act3"));
        assert!(!has_sibling_milestone_override(&spec_path, "act6"));

        ov_cache.insert(key_a_live.clone(), Arc::new(dummy_overview_core(1500.0)));
        assert_eq!(ov_cache.len(), 2);
        assert!(ov_cache.get(&key_a).is_none());

        ov_cache.invalidate_slug("alpha");
        assert_eq!(ov_cache.len(), 1);
        assert!(ov_cache.get(&key_a_live).is_none());
        assert_eq!(ov_cache.get(&key_b).unwrap().eval.headline.full_dps, 2000.0);

        let sig1 = file_sig(&spec_path);
        let xml = "<PathOfBuilding2><Build level=\"90\"/></PathOfBuilding2>";
        let pkey = PreviewBaselineKey {
            base_xml_hash: fnv1a_64(xml.as_bytes()),
            base_xml_len: xml.len(),
            target_ws: 1,
            primary_group: 1,
        };
        let mut outputs = BTreeMap::new();
        outputs.insert("FullDPS".to_string(), OutputScalar::Number(50_000.0));
        outputs.insert("TotalEHP".to_string(), OutputScalar::Number(20_000.0));
        outputs.insert("Life".to_string(), OutputScalar::Number(2500.0));
        let mut nf = BTreeMap::new();
        nf.insert("ChaosMaximumHitTaken".to_string(), "inf".to_string());
        let base_m = PreviewMetrics::from_delta(&DeltaResult {
            outputs,
            non_finite_outputs: nf,
            skill_dps: Vec::new(),
            minion_outputs: None,
            minion_non_finite_outputs: None,
            rep_item_coverage: None,
            extra_mods_coverage: None,
            swap_gem_coverage: None,
            requirement_warnings: None,
        });
        assert_eq!(base_m.chaos_max_hit, 0.0);

        let pcache = PreviewBaselineCache::new();
        pcache.insert(
            pkey.clone(),
            CachedPreviewBaseline {
                outputs: base_m,
                base_points_used: 95,
                base_asc_points_used: 8,
                base_spec_sig: sig1.clone(),
            },
        );
        let hit = pcache.get(&pkey, &sig1).expect("baseline cache hit");
        assert_eq!((hit.base_points_used, hit.base_asc_points_used), (95, 8));
        assert!(
            pcache
                .get(
                    &PreviewBaselineKey {
                        target_ws: 2,
                        ..pkey.clone()
                    },
                    &sig1
                )
                .is_none()
        );
        assert!(
            pcache
                .get(
                    &PreviewBaselineKey {
                        primary_group: 2,
                        ..pkey.clone()
                    },
                    &sig1
                )
                .is_none()
        );

        fs::write(&spec_path, "spec-v2-longer").unwrap();
        assert!(pcache.get(&pkey, &file_sig(&spec_path)).is_none());

        let deltas = PreviewMetrics {
            full_dps: 55_000.0,
            total_ehp: 21_000.0,
            life: 2620.0,
            ..base_m
        }
        .deltas_from(hit.outputs);
        assert!((deltas.full_dps - 5_000.0).abs() < 1e-6);
        assert!((deltas.full_dps_pct - 10.0).abs() < 1e-6);
        assert!((deltas.total_ehp_pct - 5.0).abs() < 1e-6);
        assert!((deltas.life - 120.0).abs() < 1e-6);

        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip"),
        );
        assert!(accepts_gzip(&hdrs));
        hdrs.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip;q=0"),
        );
        assert!(!accepts_gzip(&hdrs));
        hdrs.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"abc\""));
        assert!(etag_matches(&hdrs, "W/\"abc\""));
        assert!(!etag_matches(&hdrs, "W/\"xyz\""));
    }
}
