use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, Statement, params};
use serde::Serialize;

use super::lua_dump::{
    LuaBaseEntry, LuaConfigOptionEntry, LuaCoverageLine, LuaGemEntry, LuaInventorySlotEntry,
    LuaModEntry, LuaQuestRewardEntry, LuaSkillEntry, LuaUniqueEntry,
};
use super::types::IngestTally;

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
                "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, ?4, ?5)",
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
        item: &T,
        coverage: &[LuaCoverageLine],
        fts_text: (&str, &str),
    ) -> Result<()> {
        let (kind, id, scope) = key;
        let (name, fts_name) = names;
        let (tags, body) = fts_text;
        let payload = serde_json::to_string(item)?;
        self.ent_stmt
            .execute(params![kind, id, name, scope, &payload])?;
        self.tally.record_entity(kind);
        for cov in coverage {
            self.cov_stmt
                .execute(params![kind, id, scope, &cov.line, &cov.status])?;
            self.tally.record_coverage(kind, &cov.status);
        }
        self.fts_stmt
            .execute(params![kind, id, scope, fts_name, tags, body])?;
        self.tally.record_fts();
        Ok(())
    }

    fn record<T: Serialize>(
        &mut self,
        key: (&str, &str, &str),
        name: &str,
        item: &T,
        coverage: &[LuaCoverageLine],
        fts_text: (&str, &str),
    ) -> Result<()> {
        self.record_named(key, (name, name), item, coverage, fts_text)
    }

    pub(super) fn insert_gems(&mut self, gems: &[LuaGemEntry]) -> Result<()> {
        for g in gems {
            let kind = if g.is_support { "support" } else { "gem" };
            let mut tags: Vec<&str> = Vec::new();
            tags.extend(g.tags.iter().map(String::as_str));
            tags.extend(g.skill_types.iter().map(String::as_str));
            tags.extend(g.minion_skill_types.iter().map(String::as_str));
            tags.extend(g.gem_type.as_deref());
            tags.extend(g.gem_family.as_deref());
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
                g,
                &g.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_skills(&mut self, skills: &[LuaSkillEntry]) -> Result<()> {
        for s in skills {
            let mut tags: Vec<&str> = Vec::new();
            tags.extend(s.skill_types.iter().map(String::as_str));
            tags.extend(s.minion_skill_types.iter().map(String::as_str));
            tags.extend(s.gem_family.iter().map(String::as_str));
            if s.from_item {
                tags.push("from_item");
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
                u,
                &u.coverage_lines,
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }

    pub(super) fn insert_bases(&mut self, bases: &[LuaBaseEntry]) -> Result<()> {
        for b in bases {
            let mut tags: Vec<&str> = vec![b.item_type.as_str()];
            tags.extend(b.sub_type.as_deref());
            tags.extend(b.tags.iter().map(String::as_str));
            let (tags_str, body_str) = (tags.join(" "), b.implicit_lines.join("\n"));
            self.record(
                ("base", &b.id, ""),
                &b.name,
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
            let (tags_str, body_str) = (tags.join(" "), m.lines.join("\n"));
            self.record(
                ("mod", &m.id, &m.category),
                &m.name,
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
                s,
                &[],
                (&tags_str, &body_str),
            )?;
        }
        Ok(())
    }
}
