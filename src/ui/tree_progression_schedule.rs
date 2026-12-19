use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;
use serde::Deserialize;

use crate::db::{DbCacheKey, IndexDb};
use crate::guardrails::{CANONICAL_MILESTONES, MilestonesFile};
use crate::tree::PassiveGraph;

#[derive(Debug, Clone)]
pub(crate) struct QuestPointGrant {
    pub(crate) act: u8,
    pub(crate) index: u32,
    pub(crate) description: String,
    pub(crate) area: String,
    pub(crate) boss: String,
    pub(crate) points: u8,
    pub(crate) area_level: u8,
}

#[derive(Debug, Clone)]
pub(crate) struct PointSlot {
    pub(crate) estimated_level: u8,
    pub(crate) source_kind: &'static str,
    pub(crate) source_label: String,
    pub(crate) short_badge: String,
    pub(crate) quest_banner: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct AscendancySlot {
    pub(crate) estimated_level: u8,
    pub(crate) source_label: String,
    pub(crate) short_badge: String,
    pub(crate) quest_banner: Option<String>,
}

pub(crate) struct StageTracker {
    pub(crate) allocated_set0: BTreeSet<u32>,
    pub(crate) allocated_ws: [BTreeSet<u32>; 3],
    pub(crate) allocated_asc: BTreeSet<u32>,
    pub(crate) slot_cursor: usize,
    pub(crate) main_pt_counter: usize,
    pub(crate) asc_pt_counter: usize,
    pub(crate) prev_ws_max: usize,
}

impl StageTracker {
    pub(crate) fn new() -> Self {
        Self {
            allocated_set0: BTreeSet::new(),
            allocated_ws: Default::default(),
            allocated_asc: BTreeSet::new(),
            slot_cursor: 0,
            main_pt_counter: 0,
            asc_pt_counter: 0,
            prev_ws_max: 0,
        }
    }

    pub(crate) fn take_slot(&mut self, schedule: &[PointSlot], fallback_lv: u8) -> PointSlot {
        if let Some(slot) = schedule.get(self.slot_cursor) {
            self.slot_cursor += 1;
            return slot.clone();
        }
        self.slot_cursor += 1;
        let extra_num = self.slot_cursor.saturating_sub(schedule.len());
        PointSlot {
            estimated_level: fallback_lv.max(2),
            source_kind: "extra",
            source_label: format!("Extra #{extra_num}"),
            short_badge: format!("E{extra_num}"),
            quest_banner: None,
        }
    }
}

#[derive(Deserialize)]
struct LeanQuestGrantJson {
    #[serde(default)]
    quest_points: u64,
    #[serde(default)]
    act: u64,
    #[serde(default)]
    index: u64,
    #[serde(default)]
    area_level: Option<u64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    area: Option<String>,
    #[serde(default)]
    info: Option<String>,
}

fn query_quest_point_grants(db: &IndexDb) -> Result<Vec<QuestPointGrant>> {
    let mut stmt = db.connection().prepare_cached(
        "SELECT json FROM entities WHERE kind = 'quest_reward' \
         AND COALESCE(json_extract(json, '$.quest_points'), 0) > 0",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut grants = Vec::new();
    for row in rows {
        let raw = row?;
        let Ok(val) = serde_json::from_str::<LeanQuestGrantJson>(&raw) else {
            continue;
        };
        let Ok(points) = u8::try_from(val.quest_points) else {
            continue;
        };
        if points == 0 {
            continue;
        }
        grants.push(QuestPointGrant {
            act: u8::try_from(val.act).unwrap_or(0),
            index: u32::try_from(val.index).unwrap_or(0),
            description: val.description.unwrap_or_default().trim().to_string(),
            area: val.area.unwrap_or_default().trim().to_string(),
            boss: val.info.unwrap_or_default().trim().to_string(),
            points,
            area_level: val
                .area_level
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(1),
        });
    }
    grants.sort_by_key(|g| (g.act, g.index, g.area_level));
    Ok(grants)
}

/// Loads all PoE 2 v1.0 quest skill point grants from `data/poe2.db`, cached by read-only DB key.
pub(crate) fn load_quest_point_grants(db: &IndexDb) -> Result<Arc<Vec<QuestPointGrant>>> {
    type CachedQuestGrants = (DbCacheKey, Arc<Vec<QuestPointGrant>>);
    static CACHE: OnceLock<Mutex<Option<CachedQuestGrants>>> = OnceLock::new();
    let Some(key) = db.readonly_cache_key() else {
        return Ok(Arc::new(query_quest_point_grants(db)?));
    };
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock()
        && let Some((cached_key, cached)) = guard.as_ref()
        && cached_key == key
    {
        return Ok(Arc::clone(cached));
    }
    let fresh = Arc::new(query_quest_point_grants(db)?);
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((key.clone(), Arc::clone(&fresh)));
    }
    Ok(fresh)
}

/// Builds the chronological interleaved Level-Up + Quest Book point stream from Lv 2 to `max_level`.
pub(crate) fn build_point_schedule(
    milestones: &MilestonesFile,
    quest_grants: &[QuestPointGrant],
    max_level: u8,
) -> Vec<PointSlot> {
    let mut by_act: BTreeMap<u8, Vec<&QuestPointGrant>> = BTreeMap::new();
    for g in quest_grants {
        by_act.entry(g.act).or_default().push(g);
    }

    let mut slots = Vec::with_capacity(usize::from(max_level) + 32);
    let mut emitted_acts: BTreeSet<u8> = BTreeSet::new();
    let mut prev_level: u8 = 1;
    let mut quest_seq: usize = 0;

    let mut stage_bounds: Vec<(u8, u8)> = Vec::new();
    for &ms_name in CANONICAL_MILESTONES {
        let Ok(ms) = milestones.get(ms_name) else {
            continue;
        };
        let end_lv = ms.level.max(prev_level);
        stage_bounds.push((ms.act, end_lv));
        prev_level = end_lv;
    }
    if max_level > prev_level {
        stage_bounds.push((6, max_level));
    }

    let mut cur_start: u8 = 1;
    for (act, end_lv) in stage_bounds {
        let act_quests: Vec<&QuestPointGrant> = if emitted_acts.insert(act) {
            by_act.remove(&act).unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut quest_idx = 0usize;
        let lo = cur_start.saturating_add(1);
        for lv in lo..=end_lv {
            slots.push(PointSlot {
                estimated_level: lv,
                source_kind: "level",
                source_label: format!("Lv {lv}"),
                short_badge: format!("L{lv}"),
                quest_banner: None,
            });
            while quest_idx < act_quests.len() {
                let g = act_quests[quest_idx];
                let trigger = g.area_level.clamp(lo, end_lv);
                if trigger > lv {
                    break;
                }
                emit_quest_slots(g, trigger, &mut quest_seq, &mut slots);
                quest_idx += 1;
            }
        }
        while quest_idx < act_quests.len() {
            let g = act_quests[quest_idx];
            emit_quest_slots(g, end_lv.max(2), &mut quest_seq, &mut slots);
            quest_idx += 1;
        }
        cur_start = end_lv;
    }

    slots
}

fn emit_quest_slots(
    g: &QuestPointGrant,
    trigger_level: u8,
    quest_seq: &mut usize,
    out: &mut Vec<PointSlot>,
) {
    *quest_seq += 1;
    let q_num = *quest_seq;
    let boss_short = if g.boss.is_empty() {
        g.area.as_str()
    } else {
        g.boss.as_str()
    };
    let act_prefix = if g.description.is_empty() {
        format!("Act {}", g.act)
    } else {
        g.description.clone()
    };
    let banner = if g.area.is_empty() {
        format!(
            "{act_prefix}: {boss_short} (+{} WS pts · ~Lv {})",
            g.points, g.area_level
        )
    } else {
        format!(
            "{act_prefix}: {} — {boss_short} (+{} WS pts · ~Lv {})",
            g.area, g.points, g.area_level
        )
    };
    for k in 1..=g.points {
        out.push(PointSlot {
            estimated_level: trigger_level,
            source_kind: "quest",
            source_label: format!("Q · {boss_short} {k}/{}", g.points),
            short_badge: format!("Q{q_num}"),
            quest_banner: (k == 1).then(|| banner.clone()),
        });
    }
}

/// Maps a 1-based ascendancy point index (`1..=8`) to its Trial slot metadata.
pub(crate) fn ascendancy_slot_for_point(
    asc_pt_1based: usize,
    stage_level: u8,
    milestone_label: &str,
) -> AscendancySlot {
    let trial = (asc_pt_1based.saturating_sub(1) / 2) + 1;
    let part = ((asc_pt_1based.saturating_sub(1)) % 2) + 1;
    let default_lv: u8 = match trial {
        1 => 22,
        2 => 40,
        3 => 68,
        _ => 80,
    };
    let est_lv = default_lv.min(stage_level.max(1));
    AscendancySlot {
        estimated_level: est_lv,
        source_label: format!("Trial {trial} · {part}/2"),
        short_badge: format!("A{trial}"),
        quest_banner: (part == 1).then(|| {
            format!(
                "Ascendancy Trial {trial} (+2 Ascendancy pts · {milestone_label}, ~Lv {est_lv})"
            )
        }),
    }
}

/// Orders `candidates` as a connected BFS sequence starting from `roots` using `preferred_rank`.
pub(crate) fn order_connected_subset(
    graph: &PassiveGraph,
    roots: &BTreeSet<u32>,
    candidates: &BTreeSet<u32>,
    preferred_rank: &HashMap<u32, usize>,
) -> Vec<u32> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut visited: BTreeSet<u32> = roots.clone();
    let mut frontier: BTreeSet<u32> = BTreeSet::new();
    for &r in roots {
        for &nbr in graph.neighbors(r) {
            if candidates.contains(&nbr) && !visited.contains(&nbr) {
                frontier.insert(nbr);
            }
        }
    }

    let mut ordered = Vec::with_capacity(candidates.len());
    while !frontier.is_empty() {
        let Some(&chosen) = frontier
            .iter()
            .min_by_key(|&&nid| (preferred_rank.get(&nid).copied().unwrap_or(usize::MAX), nid))
        else {
            break;
        };
        frontier.remove(&chosen);
        visited.insert(chosen);
        ordered.push(chosen);
        for &nbr in graph.neighbors(chosen) {
            if candidates.contains(&nbr) && !visited.contains(&nbr) {
                frontier.insert(nbr);
            }
        }
    }

    if ordered.len() < candidates.len() {
        let mut leftovers: Vec<u32> = candidates.difference(&visited).copied().collect();
        leftovers.sort_by_key(|id| (preferred_rank.get(id).copied().unwrap_or(usize::MAX), *id));
        ordered.extend(leftovers);
    }
    ordered
}

/// Computes deterministic BFS rank from `roots` within `allowed`.
pub(crate) fn bfs_order_from_roots(
    graph: &PassiveGraph,
    roots: &BTreeSet<u32>,
    allowed: &BTreeSet<u32>,
) -> HashMap<u32, usize> {
    let mut rank = HashMap::new();
    let mut dq = VecDeque::new();
    for &r in roots {
        dq.push_back(r);
    }
    let mut visited: BTreeSet<u32> = roots.clone();
    while let Some(u) = dq.pop_front() {
        let mut nbrs: Vec<u32> = graph
            .neighbors(u)
            .iter()
            .copied()
            .filter(|n| allowed.contains(n) && !visited.contains(n))
            .collect();
        nbrs.sort_unstable();
        for v in nbrs {
            visited.insert(v);
            let next = rank.len();
            rank.insert(v, next);
            dq.push_back(v);
        }
    }
    rank
}
