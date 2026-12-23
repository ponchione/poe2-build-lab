use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::buildspec::BuildSpec;
use crate::guardrails::AuditReport;

use super::api_pool::FileSig;
use super::{OverviewEvalBlock, OverviewTreeState, StagedMilestoneView};
use crate::ui::skill_roadmap::SkillRoadmapView;
use crate::ui::tree_progression::TreeProgressionView;

const MAX_OVERVIEW_CACHE_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct OverviewCacheKey {
    pub(super) slug: String,
    pub(super) effective_milestone: String,
    pub(super) guardrail_profile: String,
    pub(super) planned_spec_sig: Option<FileSig>,
    pub(super) live_spec_sig: Option<FileSig>,
    pub(super) sibling_override_sig: u64,
    pub(super) character_toml_sig: Option<FileSig>,
}

#[derive(Debug, Clone)]
pub(super) struct CachedOverviewCore {
    pub(super) spec: BuildSpec,
    pub(super) tree_state: OverviewTreeState,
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

#[cfg(test)]
mod tests {
    use std::fs;

    use axum::http::{HeaderMap, HeaderValue, header};
    use tempfile::TempDir;

    use super::*;
    use crate::guardrails::has_sibling_milestone_override;
    use crate::pob::headline::HeadlineStats;
    use crate::ui::api::api_pool::{file_sig, sibling_overrides_sig};
    use crate::ui::server::http_cache::{accepts_gzip, etag_matches};

    fn dummy_overview_core(full_dps: f64) -> CachedOverviewCore {
        let spec = BuildSpec::from_toml_str(
            "[character]\nclass = \"Witch\"\nascendancy = \"Witch2\"\nlevel = 90\n",
        )
        .unwrap();
        CachedOverviewCore {
            spec,
            tree_state: OverviewTreeState::default(),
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
    fn overview_cache_hits_invalidates_and_matches_keys() {
        let dir = TempDir::new().expect("tempdir");
        let spec_path = dir.path().join("spec.toml");
        let live_path = dir.path().join("live.toml");
        let char_path = dir.path().join("character.toml");
        fs::write(&spec_path, "v1").unwrap();
        fs::write(&char_path, "char").unwrap();

        let ov_cache = OverviewCache::new();
        let key_a = OverviewCacheKey {
            slug: "alpha".to_string(),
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
