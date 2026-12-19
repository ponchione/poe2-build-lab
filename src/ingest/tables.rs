use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, Statement, params};
use serde::Serialize;

use crate::db::{
    ENTITY_FLAG_HIDDEN, ENTITY_FLAG_LINEAGE, ENTITY_FLAG_META_GEM, ENTITY_FLAG_PROSPEROS_COIN_BASE,
};

use super::lua_dump::{
    LuaBaseEntry, LuaConfigOptionEntry, LuaCoverageLine, LuaGemEntry, LuaInventorySlotEntry,
    LuaModEntry, LuaQuestRewardEntry, LuaSkillEntry, LuaUniqueEntry, LuaWorldAreaEntry,
};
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

    fn record_named<T: Serialize>(
        &mut self,
        key: (&str, &str, &str),
        names: (&str, &str),
        mat: EntityMatCols<'_>,
        item: &T,
        coverage: &[LuaCoverageLine],
        fts_text: (&str, &str),
    ) -> Result<()> {
        let (kind, id, scope) = key;
        let (name, fts_name) = names;
        let (tags, body) = fts_text;
        let payload = serde_json::to_string(item)?;
        let (mut cov_full, mut cov_partial, mut cov_none) = (0i64, 0i64, 0i64);
        for cov in coverage {
            self.cov_stmt
                .execute(params![kind, id, scope, &cov.line, &cov.status])?;
            self.tally.record_coverage(kind, &cov.status);
            match cov.status.as_str() {
                "full" => cov_full += 1,
                "partial" => cov_partial += 1,
                "none" => cov_none += 1,
                _ => {}
            }
        }
        self.ent_stmt.execute(params![
            kind,
            id,
            name,
            scope,
            &payload,
            mat.rank_tier,
            mat.flags,
            mat.pob_id,
            mat.full_name,
            mat.ascendancy_id,
            cov_full,
            cov_partial,
            cov_none
        ])?;
        self.tally.record_entity(kind);
        self.fts_stmt
            .execute(params![kind, id, scope, fts_name, tags, body])?;
        self.tally.record_fts();
        Ok(())
    }

    fn record<T: Serialize>(
        &mut self,
        key: (&str, &str, &str),
        name: &str,
        mat: EntityMatCols<'_>,
        item: &T,
        coverage: &[LuaCoverageLine],
        fts_text: (&str, &str),
    ) -> Result<()> {
        self.record_named(key, (name, name), mat, item, coverage, fts_text)
    }

    pub(super) fn insert_gems(&mut self, gems: &[LuaGemEntry]) -> Result<()> {
        for g in gems {
            let kind = if g.is_support { "support" } else { "gem" };
            let mut flags = 0i64;
            let is_meta = g
                .gem_type
                .as_deref()
                .is_some_and(|gt| gt.eq_ignore_ascii_case("Meta"))
                || g.tags.iter().any(|t| t.eq_ignore_ascii_case("meta"))
                || g.skill_types.iter().any(|t| t.eq_ignore_ascii_case("Meta"))
                || g.tag_string
                    .split(',')
                    .any(|p| p.trim().eq_ignore_ascii_case("meta"));
            if is_meta {
                flags |= ENTITY_FLAG_META_GEM;
            }
            if g.is_lineage {
                flags |= ENTITY_FLAG_LINEAGE;
            }
            if g.hidden {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            let mut tags: Vec<&str> = Vec::new();
            tags.extend(g.tags.iter().map(String::as_str));
            tags.extend(g.skill_types.iter().map(String::as_str));
            tags.extend(g.minion_skill_types.iter().map(String::as_str));
            tags.extend(g.gem_type.as_deref());
            tags.extend(g.gem_family.as_deref());
            if g.is_lineage {
                tags.push("lineage");
            }
            if !g.tag_string.is_empty() {
                tags.push(g.tag_string.as_str());
            }
            let mut body: Vec<&str> = Vec::new();
            body.extend(g.description.as_deref());
            body.extend(g.additional_descriptions.iter().map(String::as_str));
            for ss in &g.stat_sets {
                body.extend(ss.described_lines.iter().map(String::as_str));
            }
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            self.record(
                (kind, &g.id, ""),
                &g.name,
                EntityMatCols {
                    rank_tier: 0,
                    flags,
                    pob_id: &g.pob_id,
                    ..Default::default()
                },
                g,
                &g.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_skills(&mut self, skills: &[LuaSkillEntry]) -> Result<()> {
        for s in skills {
            let mut flags = 0i64;
            if s.is_lineage {
                flags |= ENTITY_FLAG_LINEAGE;
            }
            if s.hidden {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            let mut tags: Vec<&str> = Vec::new();
            tags.extend(s.skill_types.iter().map(String::as_str));
            tags.extend(s.minion_skill_types.iter().map(String::as_str));
            tags.extend(s.gem_family.iter().map(String::as_str));
            if s.from_item {
                tags.push("from_item");
            }
            if s.from_tree {
                tags.push("from_tree");
            }
            if s.is_support {
                tags.push("support");
            }
            let mut body: Vec<&str> = Vec::new();
            body.extend(s.description.as_deref());
            for ss in &s.stat_sets {
                body.extend(ss.described_lines.iter().map(String::as_str));
            }
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            self.record(
                ("skill", &s.id, ""),
                &s.name,
                EntityMatCols {
                    rank_tier: 1,
                    flags,
                    ..Default::default()
                },
                s,
                &s.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_uniques(&mut self, uniques: &[LuaUniqueEntry]) -> Result<()> {
        for u in uniques {
            let mut tags: Vec<&str> = vec![u.category.as_str()];
            tags.extend(u.item_type.as_deref());
            tags.extend(u.base_name.as_deref());
            tags.extend(u.league.as_deref());
            let mut body: Vec<&str> = Vec::new();
            body.extend(u.base_name.as_deref());
            for lines in [
                &u.buff_lines,
                &u.enchant_lines,
                &u.rune_lines,
                &u.implicit_lines,
                &u.explicit_lines,
            ] {
                body.extend(lines.iter().map(String::as_str));
            }
            let (tags_str, body_str) = (tags.join(" "), body.join("\n"));
            self.record_named(
                ("unique", &u.id, ""),
                (&u.name, &u.full_name),
                EntityMatCols {
                    rank_tier: 0,
                    full_name: &u.full_name,
                    ..Default::default()
                },
                u,
                &u.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_bases(&mut self, bases: &[LuaBaseEntry]) -> Result<()> {
        for b in bases {
            let mut flags = 0i64;
            if b.hidden {
                flags |= ENTITY_FLAG_HIDDEN;
            }
            if b.item_type.eq_ignore_ascii_case("Prospero's Coin") {
                flags |= ENTITY_FLAG_PROSPEROS_COIN_BASE;
            }
            let mut tags: Vec<&str> = vec![b.item_type.as_str()];
            tags.extend(b.sub_type.as_deref());
            tags.extend(b.tags.iter().map(String::as_str));
            let (tags_str, body_str) = (tags.join(" "), b.implicit_lines.join("\n"));
            self.record(
                ("base", &b.id, ""),
                &b.name,
                EntityMatCols {
                    rank_tier: 1,
                    flags,
                    ..Default::default()
                },
                b,
                &b.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_mods(&mut self, mods: &[LuaModEntry]) -> Result<BTreeMap<String, usize>> {
        let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
        for m in mods {
            *by_category.entry(m.category.clone()).or_insert(0) += 1;
            let mut tags: Vec<&str> = vec![m.category.as_str()];
            tags.extend(m.mod_type.as_deref());
            tags.extend(m.group.as_deref());
            tags.extend(m.mod_tags.iter().map(String::as_str));
            tags.extend(m.tags.iter().map(String::as_str));
            let (tags_str, body_str) = (tags.join(" "), m.lines.join("\n"));
            self.record(
                ("mod", &m.id, &m.category),
                &m.name,
                EntityMatCols {
                    rank_tier: 1,
                    ..Default::default()
                },
                m,
                &m.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(by_category)
    }

    pub(super) fn insert_quest_rewards(&mut self, rewards: &[LuaQuestRewardEntry]) -> Result<()> {
        for q in rewards {
            let scope = q
                .act
                .map(|a| format!("Act {a}"))
                .unwrap_or_else(|| q.description.clone());
            let name = format!("{}: {} ({})", q.description, q.area, q.info);
            let tags_str = format!("{} {} quest", q.description, q.area);
            let mut body: Vec<&str> = Vec::new();
            body.extend(q.stat.as_deref());
            body.extend(q.options.iter().map(String::as_str));
            let body_str = body.join("\n");
            self.record(
                ("quest_reward", &q.id, &scope),
                &name,
                EntityMatCols {
                    rank_tier: 1,
                    ..Default::default()
                },
                q,
                &q.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_config_options(&mut self, options: &[LuaConfigOptionEntry]) -> Result<()> {
        for opt in options {
            let scope = if opt.occurrence <= 1 {
                opt.section.clone()
            } else {
                format!("{}#{}", opt.section, opt.occurrence)
            };
            let display_name = if opt.clean_label.is_empty() {
                opt.var.as_str()
            } else {
                opt.clean_label.as_str()
            };
            let tags_str = format!(
                "{} {} {}",
                opt.var,
                opt.section,
                opt.option_type.as_deref().unwrap_or("")
            );
            let body_str = opt.tooltip.as_deref().unwrap_or("");
            self.record(
                ("config_option", &opt.var, &scope),
                display_name,
                EntityMatCols {
                    rank_tier: 1,
                    ..Default::default()
                },
                opt,
                &[],
                (&tags_str, body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_inventory_slots(&mut self, slots: &[LuaInventorySlotEntry]) -> Result<()> {
        for s in slots {
            let tags_str = format!("slot {}", s.id);
            let body_str = format!("inventory_id={} slot_x={}", s.id, s.slot_x);
            self.record(
                ("inventory_slot", &s.slot_name, ""),
                &s.slot_name,
                EntityMatCols {
                    rank_tier: 1,
                    ..Default::default()
                },
                s,
                &[],
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_world_areas(&mut self, areas: &[LuaWorldAreaEntry]) -> Result<()> {
        for a in areas {
            let (is_hideout, is_town, category) =
                classify_world_area(&a.id, a.is_map, a.is_hideout);
            let stored = LuaWorldAreaEntry {
                id: a.id.clone(),
                name: a.name.clone(),
                display_name: a.display_name.clone(),
                act: a.act,
                level: a.level,
                is_map: a.is_map,
                is_hideout,
                is_town,
                category: category.to_string(),
                description: a.description.clone(),
                tags: a.tags.clone(),
                boss_varieties: a.boss_varieties.clone(),
            };
            let mut tags: Vec<&str> = vec![category];
            if is_town {
                tags.push("town");
            }
            if is_hideout {
                tags.push("hideout");
            }
            if a.is_map {
                tags.push("map");
            }
            tags.extend(a.tags.iter().map(String::as_str));
            let tags_str = format!("act{} {}", a.act, tags.join(" "));
            let mut body_parts: Vec<&str> = Vec::new();
            body_parts.extend(a.description.as_deref());
            body_parts.extend(a.boss_varieties.iter().map(String::as_str));
            let body_str = body_parts.join("\n");
            self.record(
                ("world_area", &a.id, ""),
                &a.name,
                EntityMatCols {
                    rank_tier: 1,
                    ..Default::default()
                },
                &stored,
                &[],
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }
}
