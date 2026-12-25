use std::collections::HashMap;

use tracing::warn;

use crate::buildspec::BuildSpec;
use crate::character::CharacterProfile;
use crate::character::validate::non_empty_trimmed;
use crate::copilot::QuestTrackerView;
use crate::copilot::gem_db::resolve_gem_cached;
use crate::db::IndexDb;
use crate::pob::OutputScalar;

use super::api::{
    LiveSpiritGap, LoadedGameResources, OverviewEvalBlock, SpiritGroupCandidate,
    SpiritQuestCandidate,
};

fn parse_spirit_bonus(stat: Option<&str>) -> Option<u32> {
    stat?
        .trim()
        .strip_prefix('+')?
        .strip_suffix(" to Spirit")?
        .parse::<u32>()
        .ok()
}

pub(super) fn live_spirit_gap(
    res: &LoadedGameResources,
    profile: &CharacterProfile,
    spec: &BuildSpec,
    eval: &OverviewEvalBlock,
    quests: &QuestTrackerView,
) -> Option<LiveSpiritGap> {
    let spirit_unreserved = eval.headline.spirit_unreserved;
    if spirit_unreserved >= -1e-6 {
        return None;
    }
    let spirit = eval
        .raw_outputs
        .get("Spirit")
        .and_then(OutputScalar::as_f64)
        .unwrap_or(0.0);
    let missing = -spirit_unreserved;
    let reserved = spirit + missing;
    let live_act = res
        .milestones
        .get(&profile.current_milestone)
        .map(|m| m.act)
        .unwrap_or(0);
    let quest_candidates: Vec<SpiritQuestCandidate> = quests
        .entries
        .iter()
        .filter(|st| !st.claimed && !st.entry.is_choice() && st.entry.act <= live_act)
        .filter_map(|st| {
            let bonus = parse_spirit_bonus(st.entry.stat.as_deref())?;
            Some(SpiritQuestCandidate {
                quest_id: st.entry.id.clone(),
                info: st.entry.info.clone(),
                area: st.entry.area.clone(),
                act: st.entry.act,
                spirit: bonus,
            })
        })
        .collect();
    let groups = match res.db_pool.checkout() {
        Ok(db) => spirit_groups(spec, &db),
        Err(err) => {
            warn!(error = %err, "failed to checkout poe2.db for live spirit gap");
            Vec::new()
        }
    };
    Some(LiveSpiritGap {
        spirit,
        reserved,
        missing,
        quests: quest_candidates,
        groups,
    })
}

/// The enabled skill groups whose gem reserves Spirit.
fn spirit_groups(spec: &BuildSpec, db: &IndexDb) -> Vec<SpiritGroupCandidate> {
    let mut cache = HashMap::new();
    let mut groups = Vec::new();
    for (idx, grp) in spec.skills.iter().enumerate().filter(|(_, g)| g.enabled) {
        let spirit_gem = grp
            .gems
            .iter()
            .filter(|gem| gem.enabled)
            .filter_map(|gem| resolve_gem_cached(gem, db, &mut cache))
            .find(|rec| rec.is_spirit && rec.spirit_cost > 0);
        if let Some(rec) = spirit_gem {
            let label = non_empty_trimmed(grp.label.as_deref()).unwrap_or(&rec.name);
            groups.push(SpiritGroupCandidate {
                group_index: idx + 1,
                label: label.to_string(),
                spirit_cost: rec.spirit_cost,
            });
        }
    }
    groups
}
