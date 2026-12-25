use anyhow::Result;
use rusqlite::{Connection, Statement, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::db::query::json_bool;
use crate::db::{CoverageLine, CoverageStatusCounts};

use super::lua_dump::{compute_table_mat_cols_from_json, json_str, json_strs};
use super::types::IngestTally;
use super::world_areas::classify_world_area;

#[derive(Default)]
pub(super) struct EntityMatCols<'a> {
    pub(super) rank_tier: i64,
    pub(super) flags: i64,
    pub(super) pob_id: &'a str,
    pub(super) full_name: &'a str,
    pub(super) ascendancy_id: &'a str,
}

pub(super) struct TableInserter<'a, 'b> {
    ent_stmt: Statement<'a>,
    cov_stmt: Statement<'a>,
    fts_stmt: Statement<'a>,
    pub(super) tally: &'b mut IngestTally,
}

fn stat_set_lines(obj: &JsonMap<String, JsonValue>) -> impl Iterator<Item = &str> {
    obj.get("stat_sets")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(JsonValue::as_object)
        .flat_map(|stat_set| json_strs(stat_set, &["described_lines"]))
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

    pub(super) fn record_coverage(
        &mut self,
        kind: &str,
        id: &str,
        scope: &str,
        lines: &[CoverageLine],
    ) -> Result<CoverageStatusCounts> {
        let mut counts = CoverageStatusCounts::default();
        for CoverageLine { line, status } in lines {
            self.cov_stmt
                .execute(params![kind, id, scope, line, status])?;
            counts.record(status);
        }
        if !lines.is_empty() {
            *self
                .tally
                .coverage_by_kind
                .entry(kind.to_string())
                .or_default() += &counts;
        }
        Ok(counts)
    }

    pub(super) fn record_entity_and_fts(
        &mut self,
        (kind, id, scope): (&str, &str, &str),
        (name, fts_name): (&str, &str),
        mat: EntityMatCols<'_>,
        payload: &impl Serialize,
        cov: &CoverageStatusCounts,
        (tags, body): (&str, &str),
    ) -> Result<()> {
        self.ent_stmt.execute(params![
            kind,
            id,
            name,
            scope,
            serde_json::to_string(payload)?,
            mat.rank_tier,
            mat.flags,
            mat.pob_id,
            mat.full_name,
            mat.ascendancy_id,
            cov.full as i64,
            cov.partial as i64,
            cov.none as i64,
        ])?;
        self.fts_stmt
            .execute(params![kind, id, scope, fts_name, tags, body])?;
        *self
            .tally
            .entities_by_kind
            .entry(kind.to_string())
            .or_default() += 1;
        Ok(())
    }

    fn record_map(
        &mut self,
        key: (&str, &str, &str),
        names: (&str, &str),
        item: &JsonMap<String, JsonValue>,
        tags: &[&str],
        body: &[&str],
    ) -> Result<()> {
        let lines: Vec<CoverageLine> = match item.get("coverage_lines") {
            Some(lines) => Vec::deserialize(lines)?,
            None => Vec::new(),
        };
        let cov = self.record_coverage(key.0, key.1, key.2, &lines)?;
        self.record_entity_and_fts(
            key,
            names,
            compute_table_mat_cols_from_json(key.0, item),
            item,
            &cov,
            (&tags.join(" "), &body.join("\n")),
        )
    }

    pub(super) fn insert_gems(&mut self, gems: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for g in gems {
            let kind = if json_bool(g, "is_support") {
                "support"
            } else {
                "gem"
            };
            let name = json_str(g, "name");
            let mut tags = json_strs(
                g,
                &[
                    "tags",
                    "skill_types",
                    "minion_skill_types",
                    "gem_type",
                    "gem_family",
                ],
            );
            if json_bool(g, "is_lineage") {
                tags.push("lineage");
            }
            tags.extend(Some(json_str(g, "tag_string")).filter(|s| !s.is_empty()));
            let mut body = json_strs(g, &["description", "additional_descriptions"]);
            body.extend(stat_set_lines(g));
            self.record_map((kind, json_str(g, "id"), ""), (name, name), g, &tags, &body)?;
        }
        Ok(())
    }

    pub(super) fn insert_skills(&mut self, skills: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for s in skills {
            let name = json_str(s, "name");
            let mut tags = json_strs(s, &["skill_types", "minion_skill_types", "gem_family"]);
            for (flag, label) in [
                ("from_item", "from_item"),
                ("from_tree", "from_tree"),
                ("is_support", "support"),
            ] {
                if json_bool(s, flag) {
                    tags.push(label);
                }
            }
            let mut body = json_strs(s, &["description"]);
            body.extend(stat_set_lines(s));
            self.record_map(
                ("skill", json_str(s, "id"), ""),
                (name, name),
                s,
                &tags,
                &body,
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_uniques(&mut self, uniques: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for u in uniques {
            self.record_map(
                ("unique", json_str(u, "id"), ""),
                (json_str(u, "name"), json_str(u, "full_name")),
                u,
                &json_strs(u, &["category", "item_type", "base_name", "league"]),
                &json_strs(
                    u,
                    &[
                        "base_name",
                        "buff_lines",
                        "enchant_lines",
                        "rune_lines",
                        "implicit_lines",
                        "explicit_lines",
                    ],
                ),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_bases(&mut self, bases: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for b in bases {
            let name = json_str(b, "name");
            self.record_map(
                ("base", json_str(b, "id"), ""),
                (name, name),
                b,
                &json_strs(b, &["type", "sub_type", "tags"]),
                &json_strs(b, &["implicit_lines"]),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_mods(&mut self, mods: &[JsonMap<String, JsonValue>]) -> Result<()> {
        for m in mods {
            let name = json_str(m, "name");
            let category = json_str(m, "category");
            *self
                .tally
                .mods_by_category
                .entry(category.to_string())
                .or_default() += 1;
            self.record_map(
                ("mod", json_str(m, "id"), category),
                (name, name),
                m,
                &json_strs(m, &["category", "mod_type", "group", "mod_tags", "tags"]),
                &json_strs(m, &["lines"]),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_quest_rewards(
        &mut self,
        rewards: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for q in rewards {
            let desc = json_str(q, "description");
            let area = json_str(q, "area");
            let scope = q
                .get("act")
                .and_then(JsonValue::as_u64)
                .map_or_else(|| desc.to_string(), |act| format!("Act {act}"));
            let name = format!("{desc}: {area} ({})", json_str(q, "info"));
            self.record_map(
                ("quest_reward", json_str(q, "id"), &scope),
                (&name, &name),
                q,
                &[desc, area, "quest"],
                &json_strs(q, &["stat", "options"]),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_config_options(
        &mut self,
        options: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for opt in options {
            let var = json_str(opt, "var");
            let section = json_str(opt, "section");
            let scope = match opt.get("occurrence").and_then(JsonValue::as_u64) {
                Some(occurrence) if occurrence > 1 => format!("{section}#{occurrence}"),
                _ => section.to_string(),
            };
            let label = json_str(opt, "clean_label");
            let name = if label.is_empty() { var } else { label };
            self.record_map(
                ("config_option", var, &scope),
                (name, name),
                opt,
                &[var, section, json_str(opt, "type")],
                &[json_str(opt, "tooltip")],
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_inventory_slots(
        &mut self,
        slots: &[JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for s in slots {
            let slot_name = json_str(s, "slot_name");
            let id = json_str(s, "id");
            let slot_x = s.get("slot_x").and_then(JsonValue::as_u64).unwrap_or(0);
            self.record_map(
                ("inventory_slot", slot_name, ""),
                (slot_name, slot_name),
                s,
                &["slot", id],
                &[&format!("inventory_id={id} slot_x={slot_x}")],
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_world_areas(
        &mut self,
        areas: &mut [JsonMap<String, JsonValue>],
    ) -> Result<()> {
        for a in areas {
            let is_map = json_bool(a, "is_map");
            let (is_hideout, is_town, category) =
                classify_world_area(json_str(a, "id"), is_map, json_bool(a, "is_hideout"));
            a.insert("is_hideout".to_string(), json!(is_hideout));
            a.insert("is_town".to_string(), json!(is_town));
            a.insert("category".to_string(), json!(category));
            let name = json_str(a, "name");
            let act = a.get("act").and_then(JsonValue::as_u64).unwrap_or(0);
            let act_tag = format!("act{act}");
            let mut tags: Vec<&str> = vec![&act_tag, category];
            for (flag, tag) in [(is_town, "town"), (is_hideout, "hideout"), (is_map, "map")] {
                if flag {
                    tags.push(tag);
                }
            }
            tags.extend(json_strs(a, &["tags"]));
            self.record_map(
                ("world_area", json_str(a, "id"), ""),
                (name, name),
                a,
                &tags,
                &json_strs(a, &["description", "boss_varieties"]),
            )?;
        }
        Ok(())
    }
}
