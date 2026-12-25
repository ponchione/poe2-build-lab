use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::query::{
    classify_passive_kind, extract_passive_clean_stats, json_bool, json_str, json_str_vec,
};
use crate::ingest::{
    clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw, push_unique,
};

pub(crate) fn extract_entity_tags(kind: &str, scope: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut tags: Vec<String> = Vec::new();
    let push_fields = |tags: &mut Vec<String>, keys: &[&str]| {
        for key in keys {
            push_unique(tags, json_str(obj, key).unwrap_or(""));
            for tag in json_str_vec(obj, key) {
                push_unique(tags, &tag);
            }
        }
    };

    match kind {
        "gem" | "support" => push_fields(&mut tags, &["gem_type", "tags"]),
        "skill" => {
            if json_bool(obj, "is_support") {
                push_unique(&mut tags, "support");
            }
            if json_bool(obj, "from_item") {
                push_unique(&mut tags, "from_item");
            }
            push_fields(&mut tags, &["skill_types"]);
        }
        "unique" => push_fields(
            &mut tags,
            &["category", "item_type", "base_name", "league", "tags"],
        ),
        "base" => push_fields(&mut tags, &["type", "sub_type", "tags"]),
        "mod" => push_fields(&mut tags, &["category", "mod_type", "group", "mod_tags"]),
        "passive" => {
            push_unique(&mut tags, classify_passive_kind(obj));
            for (key, tag) in [
                ("isBlighted", "blighted"),
                ("isFree", "free"),
                ("isMultipleChoiceVariant", "variant"),
            ] {
                if json_bool(obj, key) {
                    push_unique(&mut tags, tag);
                }
            }
            if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
                push_unique(&mut tags, "unlock_constraint");
            }
            if obj
                .get("recipe")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                push_unique(&mut tags, "anointable");
            }
            if json_str(obj, "ascendancyId").is_some() {
                push_unique(&mut tags, "ascendancy");
            }
            push_fields(&mut tags, &["ascendancyId", "ascendancy_name"]);
            if !scope.is_empty() {
                push_unique(&mut tags, "override");
                push_unique(&mut tags, scope);
            }
        }
        "ascendancy" => {
            push_unique(&mut tags, "ascendancy");
            push_fields(&mut tags, &["class", "id"]);
        }
        "quest_reward" => push_fields(&mut tags, &["description", "area"]),
        "config_option" => push_fields(&mut tags, &["section", "type"]),
        "inventory_slot" => {
            push_unique(&mut tags, "slot");
            push_fields(&mut tags, &["id"]);
        }
        "world_area" => push_fields(&mut tags, &["category", "tags"]),
        _ => {}
    }

    if obj.contains_key("_overlay") {
        push_fields(&mut tags, &["tags"]);
        push_unique(&mut tags, "overlay");
    }
    tags
}

pub(crate) fn extract_entity_stats(kind: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    match kind {
        "passive" => {
            let mut stats = extract_passive_clean_stats(obj);
            if stats.is_empty()
                && let Some(veffs) = obj.get("variantEffects").and_then(JsonValue::as_array)
            {
                for eff in veffs {
                    let eff_id = eff.get("effect").and_then(JsonValue::as_u64);
                    if let Some(sarr) = eff.get("stats").and_then(JsonValue::as_array) {
                        for st in sarr.iter().filter_map(JsonValue::as_str) {
                            let clean = clean_skilltree_stat_text(st);
                            if let Some(id) = eff_id {
                                stats.push(format!("[Variant {id}] {clean}"));
                            } else {
                                stats.push(clean);
                            }
                        }
                    }
                }
            }
            stats
        }
        "gem" | "support" | "skill" => {
            let mut out = Vec::new();
            push_unique(&mut out, json_str(obj, "description").unwrap_or(""));
            for desc in json_str_vec(obj, "additional_descriptions") {
                push_unique(&mut out, &desc);
            }
            let stat_sets = obj.get("stat_sets").and_then(JsonValue::as_array);
            for stat_set in stat_sets.into_iter().flatten() {
                let lines = stat_set
                    .get("described_lines")
                    .and_then(JsonValue::as_array);
                for line in lines.into_iter().flatten().filter_map(JsonValue::as_str) {
                    push_unique(&mut out, line);
                }
            }
            out
        }
        "unique" => {
            let mut out = Vec::new();
            for key in [
                "buff_lines",
                "enchant_lines",
                "rune_lines",
                "implicit_lines",
                "explicit_lines",
            ] {
                for line in json_str_vec(obj, key) {
                    push_unique(&mut out, &line);
                }
            }
            if out.is_empty()
                && let Some(raw) = json_str(obj, "raw")
            {
                let name = json_str(obj, "name").unwrap_or("");
                let base_name = json_str(obj, "base_name");
                let (imp, exp) = extract_overlay_unique_lines_from_raw(raw, name, base_name);
                for line in imp.iter().chain(&exp) {
                    push_unique(&mut out, line);
                }
            }
            out
        }
        "base" => json_str_vec(obj, "implicit_lines"),
        "mod" => json_str_vec(obj, "lines"),
        "ascendancy" => {
            let name = json_str(obj, "name").unwrap_or("");
            let cls = json_str(obj, "class").unwrap_or("");
            let node_count = obj
                .get("node_count")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let ov_count = obj
                .get("override_pairs")
                .and_then(JsonValue::as_object)
                .map(JsonMap::len)
                .unwrap_or(0);
            vec![format!(
                "{name} ascendancy for {cls} ({node_count} nodes, {ov_count} overrides)"
            )]
        }
        "quest_reward" => {
            let mut out = Vec::new();
            if let Some(stat) = json_str(obj, "stat") {
                for line in stat.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                }
            }
            let qp = obj
                .get("quest_points")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            if qp > 0 {
                out.push(format!("+{qp} Weapon Set Passive Skill Points"));
            }
            for opt in json_str_vec(obj, "options") {
                out.push(format!("Option: {opt}"));
            }
            out
        }
        "config_option" => ["clean_label", "tooltip"]
            .into_iter()
            .filter_map(|key| json_str(obj, key))
            .map(ToString::to_string)
            .collect(),
        "inventory_slot" => {
            let inv_id = json_str(obj, "id").unwrap_or("");
            let slot_x = obj.get("slot_x").and_then(JsonValue::as_u64).unwrap_or(0);
            vec![format!("inventory_id={inv_id} slot_x={slot_x}")]
        }
        _ => Vec::new(),
    }
}

pub(crate) fn build_entity_metadata(kind: &str, json_val: &JsonValue) -> JsonValue {
    let Some(obj) = json_val.as_object() else {
        return json!({});
    };
    let mut meta = JsonMap::new();

    let copy_fields = |meta: &mut JsonMap<String, JsonValue>, fields: &str| {
        for field in fields.split_whitespace() {
            let (src, dst) = field.split_once('>').unwrap_or((field, field));
            if let Some(v) = obj.get(src).filter(|v| !v.is_null()) {
                meta.insert(dst.to_string(), v.clone());
            }
        }
    };

    match kind {
        "passive" => {
            meta.insert(
                "passive_kind".to_string(),
                json!(classify_passive_kind(obj)),
            );
            copy_fields(
                &mut meta,
                "skill>node_id id>ggg_id ascendancyId>ascendancy_id ascendancy_name ascendancy_class recipe>anoint_recipe unlockConstraint>unlock_constraint base_name override_skill grantedPassivePoints>granted_passive_points weaponPassivePointsGranted>weapon_passive_points_granted coverage_summary",
            );
        }
        "gem" | "support" => copy_fields(
            &mut meta,
            "pob_id granted_effect_id additional_granted_effect_ids gem_type gem_family tier is_support req_str req_dex req_int natural_max_level cast_time tag_string skill_types minion_skill_types ignore_minion_types support_gems_only cannot_be_supported is_trigger",
        ),
        "skill" => copy_fields(
            &mut meta,
            "is_support from_item cast_time levels_count skill_types minion_skill_types ignore_minion_types support_gems_only cannot_be_supported is_trigger",
        ),
        "unique" => copy_fields(
            &mut meta,
            "full_name base_name item_type category league variants",
        ),
        "base" => copy_fields(
            &mut meta,
            "type>item_type sub_type socket_limit quality hidden req weapon armour flask charm",
        ),
        "mod" => copy_fields(&mut meta, "category mod_type affix group level mod_tags"),
        "ascendancy" => {
            copy_fields(
                &mut meta,
                "class base_ascendancy_id class_integer_id class_start_node_id ascend_class_id start_node_id node_count coverage_summary",
            );
            if let Some(op) = obj.get("override_pairs").and_then(JsonValue::as_object) {
                meta.insert("override_count".to_string(), json!(op.len()));
            }
        }
        "quest_reward" => copy_fields(
            &mut meta,
            "act area info quest_points area_level passive_node_id passive_string_id",
        ),
        "config_option" => copy_fields(
            &mut meta,
            "section var type>option_type default_state default_index",
        ),
        "inventory_slot" => copy_fields(&mut meta, "id>inventory_id slot_x"),
        "world_area" => copy_fields(&mut meta, "act level is_map is_hideout is_town category"),
        _ => {}
    }

    copy_fields(&mut meta, "_overlay>overlay");
    JsonValue::Object(meta)
}
