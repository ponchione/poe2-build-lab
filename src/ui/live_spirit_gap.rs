use tracing::warn;

use crate::buildspec::BuildSpec;
use crate::character::CharacterProfile;
use crate::copilot::{QuestTrackerView, lookup_gem_in_db};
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
    let mut groups = Vec::new();
    match res.db_pool.checkout() {
        Ok(db) => {
            for (idx, grp) in spec.skills.iter().enumerate() {
                if !grp.enabled {
                    continue;
                }
                let matched = grp.gems.iter().filter(|g| g.enabled).find_map(|g| {
                    let key = if !g.id.trim().is_empty() {
                        g.id.trim()
                    } else if let Some(sid) = g
                        .skill_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        sid
                    } else {
                        g.name_spec.as_deref().map(str::trim).unwrap_or("")
                    };
                    lookup_gem_in_db(&db, key)
                        .or_else(|| {
                            g.name_spec
                                .as_deref()
                                .and_then(|n| lookup_gem_in_db(&db, n))
                        })
                        .filter(|rec| rec.is_spirit && rec.spirit_cost > 0)
                });
                if let Some(rec) = matched {
                    let label = grp
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&rec.name)
                        .to_string();
                    groups.push(SpiritGroupCandidate {
                        group_index: idx + 1,
                        label,
                        spirit_cost: rec.spirit_cost,
                    });
                }
            }
        }
        Err(err) => {
            warn!(error = %err, "failed to checkout poe2.db for live spirit gap");
        }
    }
    Some(LiveSpiritGap {
        spirit,
        reserved,
        missing,
        quests: quest_candidates,
        groups,
    })
}
