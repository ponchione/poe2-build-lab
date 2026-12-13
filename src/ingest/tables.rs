use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, params};

use super::lua_dump::{
    LuaBaseEntry, LuaConfigOptionEntry, LuaGemEntry, LuaInventorySlotEntry, LuaModEntry,
    LuaQuestRewardEntry, LuaSkillEntry, LuaUniqueEntry,
};
use super::types::IngestTally;

pub(super) fn insert_gems(
    conn: &Connection,
    gems: &[LuaGemEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES (?1, ?2, ?3, '', ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES (?1, ?2, '', ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES (?1, ?2, '', ?3, ?4, ?5)",
    )?;

    for g in gems {
        let kind = if g.is_support { "support" } else { "gem" };
        let payload = serde_json::to_string(g)?;
        ent_stmt.execute(params![kind, &g.id, &g.name, &payload])?;
        tally.record_entity(kind);

        for cov in &g.coverage_lines {
            cov_stmt.execute(params![kind, &g.id, &cov.line, &cov.status])?;
            tally.record_coverage(kind, &cov.status);
        }

        let mut tag_parts: Vec<&str> = Vec::new();
        for t in &g.tags {
            tag_parts.push(t.as_str());
        }
        for st in &g.skill_types {
            tag_parts.push(st.as_str());
        }
        for mst in &g.minion_skill_types {
            tag_parts.push(mst.as_str());
        }
        if let Some(gt) = &g.gem_type {
            tag_parts.push(gt.as_str());
        }
        if let Some(gf) = &g.gem_family {
            tag_parts.push(gf.as_str());
        }
        if !g.tag_string.is_empty() {
            tag_parts.push(g.tag_string.as_str());
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(desc) = &g.description {
            body_parts.push(desc.as_str());
        }
        for desc in &g.additional_descriptions {
            body_parts.push(desc.as_str());
        }
        for ss in &g.stat_sets {
            for line in &ss.described_lines {
                body_parts.push(line.as_str());
            }
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![kind, &g.id, &g.name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_skills(
    conn: &Connection,
    skills: &[LuaSkillEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('skill', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('skill', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('skill', ?1, '', ?2, ?3, ?4)",
    )?;

    for s in skills {
        let payload = serde_json::to_string(s)?;
        ent_stmt.execute(params![&s.id, &s.name, &payload])?;
        tally.record_entity("skill");

        for cov in &s.coverage_lines {
            cov_stmt.execute(params![&s.id, &cov.line, &cov.status])?;
            tally.record_coverage("skill", &cov.status);
        }

        let mut tag_parts: Vec<&str> = Vec::new();
        for st in &s.skill_types {
            tag_parts.push(st.as_str());
        }
        for mst in &s.minion_skill_types {
            tag_parts.push(mst.as_str());
        }
        for gf in &s.gem_family {
            tag_parts.push(gf.as_str());
        }
        if s.from_item {
            tag_parts.push("from_item");
        }
        if s.is_support {
            tag_parts.push("support");
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(desc) = &s.description {
            body_parts.push(desc.as_str());
        }
        for ss in &s.stat_sets {
            for line in &ss.described_lines {
                body_parts.push(line.as_str());
            }
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&s.id, &s.name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_uniques(
    conn: &Connection,
    uniques: &[LuaUniqueEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('unique', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('unique', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('unique', ?1, '', ?2, ?3, ?4)",
    )?;

    for u in uniques {
        let payload = serde_json::to_string(u)?;
        ent_stmt.execute(params![&u.id, &u.name, &payload])?;
        tally.record_entity("unique");

        for cov in &u.coverage_lines {
            cov_stmt.execute(params![&u.id, &cov.line, &cov.status])?;
            tally.record_coverage("unique", &cov.status);
        }

        let mut tag_parts: Vec<&str> = vec![u.category.as_str()];
        if let Some(t) = &u.item_type {
            tag_parts.push(t.as_str());
        }
        if let Some(b) = &u.base_name {
            tag_parts.push(b.as_str());
        }
        if let Some(l) = &u.league {
            tag_parts.push(l.as_str());
        }
        let tags_str = tag_parts.join(" ");

        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(b) = &u.base_name {
            body_parts.push(b.as_str());
        }
        for line in &u.buff_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.enchant_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.rune_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.implicit_lines {
            body_parts.push(line.as_str());
        }
        for line in &u.explicit_lines {
            body_parts.push(line.as_str());
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&u.id, &u.full_name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_bases(
    conn: &Connection,
    bases: &[LuaBaseEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('base', ?1, ?2, '', ?3)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('base', ?1, '', ?2, ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('base', ?1, '', ?2, ?3, ?4)",
    )?;

    for b in bases {
        let payload = serde_json::to_string(b)?;
        ent_stmt.execute(params![&b.id, &b.name, &payload])?;
        tally.record_entity("base");

        for cov in &b.coverage_lines {
            cov_stmt.execute(params![&b.id, &cov.line, &cov.status])?;
            tally.record_coverage("base", &cov.status);
        }

        let mut tag_parts: Vec<&str> = vec![b.item_type.as_str()];
        if let Some(st) = &b.sub_type {
            tag_parts.push(st.as_str());
        }
        for t in &b.tags {
            tag_parts.push(t.as_str());
        }
        let tags_str = tag_parts.join(" ");
        let body_str = b.implicit_lines.join("\n");

        fts_stmt.execute(params![&b.id, &b.name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_mods(
    conn: &Connection,
    mods: &[LuaModEntry],
    tally: &mut IngestTally,
) -> Result<BTreeMap<String, usize>> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('mod', ?1, ?2, ?3, ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('mod', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('mod', ?1, ?2, ?3, ?4, ?5)",
    )?;

    let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
    for m in mods {
        *by_category.entry(m.category.clone()).or_insert(0) += 1;
        let payload = serde_json::to_string(m)?;
        ent_stmt.execute(params![&m.id, &m.name, &m.category, &payload])?;
        tally.record_entity("mod");

        for cov in &m.coverage_lines {
            cov_stmt.execute(params![&m.id, &m.category, &cov.line, &cov.status])?;
            tally.record_coverage("mod", &cov.status);
        }

        let mut tag_parts: Vec<&str> = vec![m.category.as_str()];
        if let Some(mt) = &m.mod_type {
            tag_parts.push(mt.as_str());
        }
        if let Some(grp) = &m.group {
            tag_parts.push(grp.as_str());
        }
        for t in &m.mod_tags {
            tag_parts.push(t.as_str());
        }
        let tags_str = tag_parts.join(" ");
        let body_str = m.lines.join("\n");

        fts_stmt.execute(params![&m.id, &m.category, &m.name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(by_category)
}

pub(super) fn insert_quest_rewards(
    conn: &Connection,
    rewards: &[LuaQuestRewardEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('quest_reward', ?1, ?2, ?3, ?4)",
    )?;
    let mut cov_stmt = conn.prepare(
        "INSERT INTO coverage (kind, id, scope, line, status) VALUES ('quest_reward', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('quest_reward', ?1, ?2, ?3, ?4, ?5)",
    )?;

    for q in rewards {
        let scope = q
            .act
            .map(|a| format!("Act {a}"))
            .unwrap_or_else(|| q.description.clone());
        let name = format!("{}: {} ({})", q.description, q.area, q.info);
        let payload = serde_json::to_string(q)?;
        ent_stmt.execute(params![&q.id, &name, &scope, &payload])?;
        tally.record_entity("quest_reward");

        for cov in &q.coverage_lines {
            cov_stmt.execute(params![&q.id, &scope, &cov.line, &cov.status])?;
            tally.record_coverage("quest_reward", &cov.status);
        }

        let tags_str = format!("{} {} quest", q.description, q.area);
        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(stat) = &q.stat {
            body_parts.push(stat.as_str());
        }
        for opt in &q.options {
            body_parts.push(opt.as_str());
        }
        let body_str = body_parts.join("\n");

        fts_stmt.execute(params![&q.id, &scope, &name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_config_options(
    conn: &Connection,
    options: &[LuaConfigOptionEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('config_option', ?1, ?2, ?3, ?4)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('config_option', ?1, ?2, ?3, ?4, ?5)",
    )?;

    for opt in options {
        let scope = if opt.occurrence <= 1 {
            opt.section.clone()
        } else {
            format!("{}#{}", opt.section, opt.occurrence)
        };
        let payload = serde_json::to_string(opt)?;
        let display_name = if opt.clean_label.is_empty() {
            opt.var.as_str()
        } else {
            opt.clean_label.as_str()
        };
        ent_stmt.execute(params![&opt.var, display_name, &scope, &payload])?;
        tally.record_entity("config_option");

        let tags_str = format!(
            "{} {} {}",
            opt.var,
            opt.section,
            opt.option_type.as_deref().unwrap_or("")
        );
        let body_str = opt.tooltip.as_deref().unwrap_or("");
        fts_stmt.execute(params![&opt.var, &scope, display_name, &tags_str, body_str])?;
        tally.record_fts();
    }

    Ok(())
}

pub(super) fn insert_inventory_slots(
    conn: &Connection,
    slots: &[LuaInventorySlotEntry],
    tally: &mut IngestTally,
) -> Result<()> {
    let mut ent_stmt = conn.prepare(
        "INSERT INTO entities (kind, id, name, scope, json) VALUES ('inventory_slot', ?1, ?2, '', ?3)",
    )?;
    let mut fts_stmt = conn.prepare(
        "INSERT INTO search_fts (kind, id, scope, name, tags, body) VALUES ('inventory_slot', ?1, '', ?2, ?3, ?4)",
    )?;

    for s in slots {
        let payload = serde_json::to_string(s)?;
        ent_stmt.execute(params![&s.slot_name, &s.slot_name, &payload])?;
        tally.record_entity("inventory_slot");
        let tags_str = format!("slot {}", s.id);
        let body_str = format!("inventory_id={} slot_x={}", s.id, s.slot_x);
        fts_stmt.execute(params![&s.slot_name, &s.slot_name, &tags_str, &body_str])?;
        tally.record_fts();
    }

    Ok(())
}
