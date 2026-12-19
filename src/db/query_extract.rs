use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::query::{
    classify_passive_kind, extract_passive_clean_stats, json_bool, json_str, json_str_vec,
};
use crate::ingest::{clean_skilltree_stat_text, extract_overlay_unique_lines_from_raw};

pub(crate) fn extract_entity_tags(kind: &str, scope: &str, json_val: &JsonValue) -> Vec<String> {
    let Some(obj) = json_val.as_object() else {
        return Vec::new();
    };
    let mut tags: Vec<String> = Vec::new();
    let mut push_unique = |val: &str| {
        if !val.is_empty() && !tags.iter().any(|t| t == val) {
            tags.push(val.to_string());
        }
    };

    match kind {
        "gem" | "support" => {
            if let Some(gt) = json_str(obj, "gem_type") {
                push_unique(gt);
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "skill" => {
            if json_bool(obj, "is_support") {
                push_unique("support");
            }
            if json_bool(obj, "from_item") {
                push_unique("from_item");
            }
            for t in json_str_vec(obj, "skill_types") {
                push_unique(&t);
            }
        }
        "unique" => {
            for key in ["category", "item_type", "base_name", "league"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "base" => {
            if let Some(v) = json_str(obj, "type") {
                push_unique(v);
            }
            if let Some(v) = json_str(obj, "sub_type") {
                push_unique(v);
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        "mod" => {
            for key in ["category", "mod_type", "group"] {
                if let Some(v) = json_str(obj, key) {
                    push_unique(v);
                }
            }
            for t in json_str_vec(obj, "mod_tags") {
                push_unique(&t);
            }
        }
        "passive" => {
            push_unique(classify_passive_kind(obj));
            if json_bool(obj, "isBlighted") {
                push_unique("blighted");
            }
            if json_bool(obj, "isFree") {
                push_unique("free");
            }
            if json_bool(obj, "isMultipleChoiceVariant") {
                push_unique("variant");
            }
            if obj.get("unlockConstraint").is_some_and(|v| !v.is_null()) {
                push_unique("unlock_constraint");
            }
            if obj
                .get("recipe")
                .and_then(JsonValue::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                push_unique("anointable");
            }
            if let Some(aid) = json_str(obj, "ascendancyId") {
                push_unique("ascendancy");
                push_unique(aid);
            }
            if let Some(aname) = json_str(obj, "ascendancy_name") {
                push_unique(aname);
            }
            if !scope.is_empty() {
                push_unique("override");
                push_unique(scope);
            }
        }
        "ascendancy" => {
            push_unique("ascendancy");
            if let Some(c) = json_str(obj, "class") {
                push_unique(c);
            }
            if let Some(id) = json_str(obj, "id") {
                push_unique(id);
            }
        }
        "quest_reward" => {
            if let Some(d) = json_str(obj, "description") {
                push_unique(d);
            }
            if let Some(a) = json_str(obj, "area") {
                push_unique(a);
            }
        }
        "config_option" => {
            if let Some(s) = json_str(obj, "section") {
                push_unique(s);
            }
            if let Some(t) = json_str(obj, "type") {
                push_unique(t);
            }
        }
        "inventory_slot" => {
            push_unique("slot");
            if let Some(id) = json_str(obj, "id") {
                push_unique(id);
            }
        }
        "world_area" => {
            if let Some(cat) = json_str(obj, "category") {
                push_unique(cat);
            }
            for t in json_str_vec(obj, "tags") {
                push_unique(&t);
            }
        }
        _ => {}
    }

    if obj.contains_key("_overlay") {
        for t in json_str_vec(obj, "tags") {
            push_unique(&t);
        }
        push_unique("overlay");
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
            if let Some(desc) = json_str(obj, "description") {
                out.push(desc.to_string());
            }
            for desc in json_str_vec(obj, "additional_descriptions") {
                if !out.iter().any(|existing| existing == &desc) {
                    out.push(desc);
                }
            }
            if let Some(stat_sets) = obj.get("stat_sets").and_then(JsonValue::as_array) {
                for ss in stat_sets {
                    if let Some(lines) = ss.get("described_lines").and_then(JsonValue::as_array) {
                        for line in lines.iter().filter_map(JsonValue::as_str) {
                            if !line.is_empty() && !out.iter().any(|existing| existing == line) {
                                out.push(line.to_string());
                            }
                        }
                    }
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
                    if !out.iter().any(|existing| existing == &line) {
                        out.push(line);
                    }
                }
            }
            if out.is_empty()
                && let Some(raw) = json_str(obj, "raw")
            {
                let name = json_str(obj, "name").unwrap_or("");
                let base_name = json_str(obj, "base_name");
                let (imp, exp) = extract_overlay_unique_lines_from_raw(raw, name, base_name);
                for line in imp.into_iter().chain(exp) {
                    if !out.iter().any(|existing| existing == &line) {
                        out.push(line);
                    }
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
        "config_option" => {
            let mut out = Vec::new();
            if let Some(lbl) = json_str(obj, "clean_label") {
                out.push(lbl.to_string());
            }
            if let Some(tip) = json_str(obj, "tooltip") {
                out.push(tip.to_string());
            }
            out
        }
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

    let copy_pairs = |dst: &mut JsonMap<String, JsonValue>, pairs: &[(&str, &str)]| {
        for &(src_key, dst_key) in pairs {
            if let Some(v) = obj.get(src_key)
                && !v.is_null()
            {
                dst.insert(dst_key.to_string(), v.clone());
            }
        }
    };
    let copy_same = |dst: &mut JsonMap<String, JsonValue>, keys_ws: &str| {
        for k in keys_ws.split_whitespace() {
            if let Some(v) = obj.get(k)
                && !v.is_null()
            {
                dst.insert(k.to_string(), v.clone());
            }
        }
    };

    match kind {
        "passive" => {
            meta.insert(
                "passive_kind".to_string(),
                json!(classify_passive_kind(obj)),
            );
            copy_pairs(
                &mut meta,
                &[
                    ("skill", "node_id"),
                    ("id", "ggg_id"),
                    ("ascendancyId", "ascendancy_id"),
                    ("ascendancy_name", "ascendancy_name"),
                    ("ascendancy_class", "ascendancy_class"),
                    ("recipe", "anoint_recipe"),
                    ("unlockConstraint", "unlock_constraint"),
                    ("base_name", "base_name"),
                    ("override_skill", "override_skill"),
                    ("grantedPassivePoints", "granted_passive_points"),
                    (
                        "weaponPassivePointsGranted",
                        "weapon_passive_points_granted",
                    ),
                    ("coverage_summary", "coverage_summary"),
                ],
            );
        }
        "gem" | "support" => copy_same(
            &mut meta,
            "pob_id granted_effect_id additional_granted_effect_ids gem_type gem_family tier is_support req_str req_dex req_int natural_max_level cast_time tag_string skill_types minion_skill_types ignore_minion_types support_gems_only cannot_be_supported is_trigger",
        ),
        "skill" => copy_same(
            &mut meta,
            "is_support from_item cast_time levels_count skill_types minion_skill_types ignore_minion_types support_gems_only cannot_be_supported is_trigger",
        ),
        "unique" => copy_same(
            &mut meta,
            "full_name base_name item_type category league variants",
        ),
        "base" => {
            copy_pairs(&mut meta, &[("type", "item_type")]);
            copy_same(
                &mut meta,
                "sub_type socket_limit quality hidden req weapon armour flask charm",
            );
        }
        "mod" => copy_same(&mut meta, "category mod_type affix group level mod_tags"),
        "ascendancy" => {
            copy_same(
                &mut meta,
                "class base_ascendancy_id class_integer_id class_start_node_id ascend_class_id start_node_id node_count coverage_summary",
            );
            if let Some(op) = obj.get("override_pairs").and_then(JsonValue::as_object) {
                meta.insert("override_count".to_string(), json!(op.len()));
            }
        }
        "quest_reward" => copy_same(
            &mut meta,
            "act area info quest_points area_level passive_node_id passive_string_id",
        ),
        "config_option" => copy_pairs(
            &mut meta,
            &[
                ("section", "section"),
                ("var", "var"),
                ("type", "option_type"),
                ("default_state", "default_state"),
                ("default_index", "default_index"),
            ],
        ),
        "inventory_slot" => copy_pairs(&mut meta, &[("id", "inventory_id"), ("slot_x", "slot_x")]),
        "world_area" => copy_same(&mut meta, "act level is_map is_hideout is_town category"),
        _ => {}
    }

    copy_pairs(&mut meta, &[("_overlay", "overlay")]);
    JsonValue::Object(meta)
}
