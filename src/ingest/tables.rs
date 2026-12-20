use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, Statement, params};
use serde::Serialize;
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::CoverageStatusCounts;

use super::lua_dump::{compute_table_mat_cols_from_json, json_bool, json_str, json_str_iter};
use super::types::IngestTally;
use super::world_areas::classify_world_area;

pub(super) struct EntityMatCols<'a> {
    pub(super) rank_tier: i64,
    pub(super) flags: i64,
    pub(super) pob_id: &'a str,
    pub(super) full_name: &'a str,
    pub(super) ascendancy_id: &'a str,
}

impl Default for EntityMatCols<'_> {
    fn default() -> Self {
        Self {
            rank_tier: 1,
            flags: 0,
            pob_id: "",
            full_name: "",
            ascendancy_id: "",
        }
    }
}

pub(super) struct TableInserter<'a, 'b> {
    ent_stmt: Statement<'a>,
    cov_stmt: Statement<'a>,
    fts_stmt: Statement<'a>,
    tally: &'b mut IngestTally,
}

fn push_stat_set_lines<'a>(obj: &'a JsonMap<String, JsonValue>, out: &mut Vec<&'a str>) {
    if let Some(arr) = obj.get("stat_sets").and_then(JsonValue::as_array) {
        for ss in arr {
            if let Some(ss_obj) = ss.as_object() {
                out.extend(json_str_iter(ss_obj, "described_lines"));
            }
        }
    }
}

fn iter_json_coverage(obj: &JsonMap<String, JsonValue>) -> impl Iterator<Item = (&str, &str)> {
    obj.get("coverage_lines")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flat_map(|arr| {
            arr.iter().filter_map(|v| {
                let m = v.as_object()?;
                Some((
                    json_str(m, "line").unwrap_or(""),
                    json_str(m, "status").unwrap_or(""),
                ))
            })
        })
}

impl<'a, 'b> TableInserter<'a, 'b> {
    pub(super) fn new(conn: &'a Connection, tally: &'b mut IngestTally) -> Result<Self> {
        Ok(Self {
            ent_stmt: conn.prepare(
                "INSERT INTO entities \
                 (kind, id, name, scope, json, rank_tier, flags, pob_id, full_name, ascendancy_id, cov_full, cov_partial, cov_none) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?,
            cov_stmt: conn.prepare(
                "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?,
            fts_stmt: conn.prepare(
                "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?,
            tally,
        })
    }

    pub(super) fn record_coverage<'c>(
        &mut self,
        kind: &str,
        id: &str,
        scope: &str,
        lines: impl Iterator<Item = (&'c str, &'c str)>,
    ) -> Result<CoverageStatusCounts> {
        let mut counts = CoverageStatusCounts::default();
        for (line, status) in lines {
            self.cov_stmt
                .execute(params![kind, id, scope, line, status])?;
            self.tally.record_coverage(kind, status);
            match status {
                "full" => counts.full += 1,
                "partial" => counts.partial += 1,
                "none" => counts.none += 1,
                _ => {}
            }
        }
        Ok(counts)
    }

    pub(super) fn record_entity_and_fts(
        &mut self,
        key: (&str, &str, &str),
        names: (&str, &str),
        mat: EntityMatCols<'_>,
        payload: &str,
        cov: &CoverageStatusCounts,
        fts_text: (&str, &str),
    ) -> Result<()> {
        let (kind, id, scope) = key;
        let (name, fts_name) = names;
        let (tags, body) = fts_text;
        self.ent_stmt.execute(params![
            kind,
            id,
            name,
            scope,
            payload,
            mat.rank_tier,
            mat.flags,
            mat.pob_id,
            mat.full_name,
            mat.ascendancy_id,
            cov.full as i64,
            cov.partial as i64,
            cov.none as i64,
        ])?;
        self.tally.record_entity(kind);
        self.fts_stmt
            .execute(params![kind, id, scope, fts_name, tags, body])?;
        self.tally.record_fts();
        Ok(())
    }

    pub(super) fn record_passive_edges(&mut self, count: usize) {
        self.tally.passive_edges += count;
    }

    fn record_map<T: Serialize>(
        &mut self,
        key: (&str, &str, &str),
        names: (&str, &str),
        mat: EntityMatCols<'_>,
        item: &T,
        cov_source: Option<&JsonMap<String, JsonValue>>,
        fts_text: (&str, &str),
    ) -> Result<()> {
        let payload = serde_json::to_string(item)?;
        let cov = match cov_source {
            Some(src) => self.record_coverage(key.0, key.1, key.2, iter_json_coverage(src))?,
            None => CoverageStatusCounts::default(),
        };
        self.record_entity_and_fts(key, names, mat, &payload, &cov, fts_text)
    }

    pub(super) fn insert_gems(&mut self, gems: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for g in gems {
            let kind = if json_bool(g, "is_support") {
                "support"
            } else {
                "gem"
            };
            let id = json_str(g, "id").unwrap_or("");
            let name = json_str(g, "name").unwrap_or("");
            let mut tags: Vec<&str> = Vec::new();
            for k in ["tags", "skill_types", "minion_skill_types"] {
                tags.extend(json_str_iter(g, k));
            }
            tags.extend(json_str(g, "gem_type"));
            tags.extend(json_str(g, "gem_family"));
            if json_bool(g, "is_lineage") {
                tags.push("lineage");
            }
            if let Some(ts) = json_str(g, "tag_string").filter(|s| !s.is_empty()) {
                tags.push(ts);
            }
            let mut body: Vec<&str> = Vec::new();
            body.extend(json_str(g, "description"));
            body.extend(json_str_iter(g, "additional_descriptions"));
            push_stat_set_lines(g, &mut body);
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            let mat = compute_table_mat_cols_from_json(kind, Some(g));
            self.record_map(
                (kind, id, ""),
                (name, name),
                mat,
                g,
                Some(g),
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_skills(&mut self, skills: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for s in skills {
            let id = json_str(s, "id").unwrap_or("");
            let name = json_str(s, "name").unwrap_or("");
            let mut tags: Vec<&str> = Vec::new();
            for k in ["skill_types", "minion_skill_types", "gem_family"] {
                tags.extend(json_str_iter(s, k));
            }
            for (flag, label) in [
                ("from_item", "from_item"),
                ("from_tree", "from_tree"),
                ("is_support", "support"),
            ] {
                if json_bool(s, flag) {
                    tags.push(label);
                }
            }
            let mut body: Vec<&str> = Vec::new();
            body.extend(json_str(s, "description"));
            push_stat_set_lines(s, &mut body);
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            let mat = compute_table_mat_cols_from_json("skill", Some(s));
            self.record_map(
                ("skill", id, ""),
                (name, name),
                mat,
                s,
                Some(s),
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_uniques(&mut self, uniques: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for u in uniques {
            let id = json_str(u, "id").unwrap_or("");
            let name = json_str(u, "name").unwrap_or("");
            let full_name = json_str(u, "full_name").unwrap_or("");
            let mut tags: Vec<&str> = vec![json_str(u, "category").unwrap_or("")];
            for k in ["item_type", "base_name", "league"] {
                tags.extend(json_str(u, k));
            }
            let mut body: Vec<&str> = Vec::new();
            body.extend(json_str(u, "base_name"));
            for k in [
                "buff_lines",
                "enchant_lines",
                "rune_lines",
                "implicit_lines",
                "explicit_lines",
            ] {
                body.extend(json_str_iter(u, k));
            }
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            let mat = compute_table_mat_cols_from_json("unique", Some(u));
            self.record_map(
                ("unique", id, ""),
                (name, full_name),
                mat,
                u,
                Some(u),
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_bases(&mut self, bases: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for b in bases {
            let id = json_str(b, "id").unwrap_or("");
            let name = json_str(b, "name").unwrap_or("");
            let mut tags: Vec<&str> = vec![json_str(b, "type").unwrap_or("")];
            tags.extend(json_str(b, "sub_type"));
            tags.extend(json_str_iter(b, "tags"));
            let tags_str = tags.join(" ");
            let body_str: Vec<&str> = json_str_iter(b, "implicit_lines").collect();
            let body_str = body_str.join("\n");
            let mat = compute_table_mat_cols_from_json("base", Some(b));
            self.record_map(
                ("base", id, ""),
                (name, name),
                mat,
                b,
                Some(b),
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_mods(
        &mut self,
        mods: &[JsonMap<String, JsonValue>],
    ) -> Result<BTreeMap<String, usize>> {
        let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
        for m in mods {
            let id = json_str(m, "id").unwrap_or("");
            let name = json_str(m, "name").unwrap_or("");
            let category = json_str(m, "category").unwrap_or("");
            *by_category.entry(category.to_string()).or_insert(0) += 1;
            let mut tags: Vec<&str> = vec![category];
            tags.extend(json_str(m, "mod_type"));
            tags.extend(json_str(m, "group"));
            tags.extend(json_str_iter(m, "mod_tags"));
            tags.extend(json_str_iter(m, "tags"));
            let tags_str = tags.join(" ");
            let body_str = json_str_iter(m, "lines").collect::<Vec<_>>().join("\n");
            self.record_map(
                ("mod", id, category),
                (name, name),
                EntityMatCols::default(),
                m,
                Some(m),
                (&tags_str, &body_str),
            )?;
        }
        Ok(by_category)
    }

    pub(super) fn insert_quest_rewards(
        &mut self,
        rewards: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for q in rewards {
            let id = json_str(q, "id").unwrap_or("");
            let desc = json_str(q, "description").unwrap_or("");
            let area = json_str(q, "area").unwrap_or("");
            let info = json_str(q, "info").unwrap_or("");
            let scope = q
                .get("act")
                .and_then(JsonValue::as_u64)
                .map(|a| format!("Act {a}"))
                .unwrap_or_else(|| desc.to_string());
            let name = format!("{desc}: {area} ({info})");
            let tags_str = format!("{desc} {area} quest");
            let mut body: Vec<&str> = Vec::new();
            body.extend(json_str(q, "stat"));
            body.extend(json_str_iter(q, "options"));
            let body_str = body.join("\n");
            self.record_map(
                ("quest_reward", id, &scope),
                (&name, &name),
                EntityMatCols::default(),
                q,
                Some(q),
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_config_options(
        &mut self,
        options: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for opt in options {
            let var = json_str(opt, "var").unwrap_or("");
            let section = json_str(opt, "section").unwrap_or("");
            let occ = opt
                .get("occurrence")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let scope = if occ <= 1 {
                section.to_string()
            } else {
                format!("{section}#{occ}")
            };
            let display_name = json_str(opt, "clean_label")
                .filter(|s| !s.is_empty())
                .unwrap_or(var);
            let tags_str = format!("{var} {section} {}", json_str(opt, "type").unwrap_or(""));
            let body_str = json_str(opt, "tooltip").unwrap_or("");
            self.record_map(
                ("config_option", var, &scope),
                (display_name, display_name),
                EntityMatCols::default(),
                opt,
                None,
                (&tags_str, body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_inventory_slots(
        &mut self,
        slots: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for s in slots {
            let slot_name = json_str(s, "slot_name").unwrap_or("");
            let id = json_str(s, "id").unwrap_or("");
            let slot_x = s.get("slot_x").and_then(JsonValue::as_u64).unwrap_or(0);
            let tags_str = format!("slot {id}");
            let body_str = format!("inventory_id={id} slot_x={slot_x}");
            self.record_map(
                ("inventory_slot", slot_name, ""),
                (slot_name, slot_name),
                EntityMatCols::default(),
                s,
                None,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_world_areas(
        &mut self,
        areas: &mut [JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for a in areas {
            let id = json_str(a, "id").unwrap_or("").to_string();
            let is_map = json_bool(a, "is_map");
            let raw_hideout = json_bool(a, "is_hideout");
            let (is_hideout, is_town, category) = classify_world_area(&id, is_map, raw_hideout);
            a.insert("is_hideout".to_string(), json!(is_hideout));
            a.insert("is_town".to_string(), json!(is_town));
            a.insert("category".to_string(), json!(category));
            let name = json_str(a, "name").unwrap_or("");
            let act = a.get("act").and_then(JsonValue::as_u64).unwrap_or(0);
            let mut tags: Vec<&str> = vec![category];
            if is_town {
                tags.push("town");
            }
            if is_hideout {
                tags.push("hideout");
            }
            if is_map {
                tags.push("map");
            }
            tags.extend(json_str_iter(a, "tags"));
            let tags_str = format!("act{act} {}", tags.join(" "));
            let mut body_parts: Vec<&str> = Vec::new();
            body_parts.extend(json_str(a, "description"));
            body_parts.extend(json_str_iter(a, "boss_varieties"));
            let body_str = body_parts.join("\n");
            self.record_map(
                ("world_area", &id, ""),
                (name, name),
                EntityMatCols::default(),
                a,
                None,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }
}
