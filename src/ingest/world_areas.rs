pub(crate) fn classify_world_area(
    area_id: &str,
    is_map: bool,
    raw_is_hideout: bool,
) -> (bool, bool, &'static str) {
    let lower = area_id.trim().to_ascii_lowercase();
    let is_hideout = raw_is_hideout || lower.contains("hideout");
    let is_town = lower.ends_with("_town") || lower == "currenttown";
    let category = if is_hideout {
        "hideout"
    } else if lower.starts_with("sanctum_") || lower == "g2_13" {
        "trial_sekhemas"
    } else if lower == "g3_10" || lower == "g3_10_airlock" || lower.contains("ultimatum") {
        "trial_chaos"
    } else if lower.starts_with("mapuberboss_")
        || lower.ends_with("leagueboss")
        || lower.ends_with("_pinnacle")
        || lower == "delirium_hungerboss"
        || lower == "abyss_boss1"
        || lower == "abyss_boss2"
        || lower == "chayulaleague_towerboss"
        || (lower.starts_with("expeditionsubarea_") && lower.ends_with("boss"))
    {
        "pinnacle"
    } else if lower.starts_with("conquerors_") {
        "conqueror"
    } else if is_map
        || lower.starts_with("map")
        || lower.starts_with("expedition")
        || lower.starts_with("delirium")
        || lower.starts_with("breach")
        || lower.starts_with("chayula")
        || lower.starts_with("abyss")
        || lower.starts_with("incursion")
        || lower == "precursorvault"
        || lower.starts_with("endgamedoodad")
    {
        "map"
    } else if (lower.starts_with("g1_")
        || lower.starts_with("g2_")
        || lower.starts_with("g3_")
        || lower.starts_with("g4_")
        || lower.starts_with("g5_")
        || lower.starts_with("g6_"))
        && !lower.ends_with("_worldmap")
    {
        "campaign"
    } else {
        "other"
    };
    (is_hideout, is_town, category)
}
