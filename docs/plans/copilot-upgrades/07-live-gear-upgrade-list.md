# 07 Live gear upgrade list

- Status: proposed, not started. Line references are at `5c5ed08`. Measurements used `target/debug/poe2lab` built at 07:28 ET on 2026-12-20 (it contains the `5c5ed08` slot ranking) and `target/release/poe2lab` built at 06:15 ET (before `5c5ed08`; used only for `item-eval`, which `5c5ed08` did not change).
- Depends on: nothing. `5c5ed08` ("rank the affixes to chase on each gear slot") already landed the per-slot ranking this spec corrects.
- Files touched: `src/guardrails/starter_catalog.rs`, `src/optimizer/item_affixes.rs` (new), `src/optimizer/slot_priority.rs`, `src/optimizer/types.rs`, `src/optimizer/services.rs`, `src/optimizer/mod.rs`, `tests/optimizer_tools_tests.rs`, `web/panels/skills_gear_reports.js`, `web/styles.css`, `web/ui.test.mjs`.
- Parallel with: 01 to 05, 08, 09 (06 runs last, as the README says). Specs 03 and 04 also edit `src/optimizer/types.rs` and `src/optimizer/mod.rs` by a few lines each; whichever lands second rebases.

## Goal

The gap: the Stat Priority list from `5c5ed08` adds each affix on top of the equipped item, so it recommends affixes the item already has, prefixes on items with no free prefix, and affixes on uniques, and it overstates real upgrades by 1.4 to 4 times. After this spec, every entry is a change the player can make to the item they wear (Add to a free slot, Upgrade an existing roll, or Swap out a named weaker affix), priced by PoB2 against that item, Ring 2 is ranked, and a short "Next upgrades" list names the best single change for each slot, biggest first.

## Evidence

Setup: `mkdir -p /tmp/s07 && cp builds/deadeye-dogfood/live.toml /tmp/s07/` (Ranger level 15, act1, Poisonburst Arrow, 13 items captured by Scan Gear). Ranking: `target/debug/poe2lab sensitivity /tmp/s07/live.toml --json > /tmp/s07/sens.json`. Real gain of one change: copy the equipped item's `raw` from `live.toml` to a file, edit one line, then `target/release/poe2lab item-eval --build /tmp/s07/live.toml --slot "<slot>" --item <file> --json | jq '.weapon_sets[0] | {dps: .dps.full_dps.pct, ehp: .max_hits.total_ehp.pct}'`.

The two tools measure the same thing: appending the ranked line to the item, as `slot_priority.rs` does, reproduces the ranking exactly in `item-eval` (Weapon 1 flat physical +46.288%, quiver flat physical +14.020%, helmet life +7.696%, helmet flat evasion +12.832%).

| Slot (equipped item) | Entry today | Today | What the item already has | Real change | Real gain |
|---|---|---|---|---|---|
| Weapon 1 (rare Shortbow) | #1 Adds 6 to 11 Physical Damage | DPS +46.288% | Adds 1 to 4 Physical Damage (same group) | replace that roll | +32.723% |
| Weapon 1 | #2 64% increased Physical Damage | DPS +28.047% | fractured 68% of the same group | none possible | 0 |
| Weapon 1 | #6 10% increased Attack Speed | DPS +10.441% | 3 of 3 suffixes used | replace Grants 2 Life per Enemy Hit (worth 0) | +10.441% |
| Weapon 1 | #9 16% increased Critical Hit Chance | DPS +0.889% | already 16% | none | 0 |
| Weapon 2 (Fire Quiver) | #1 Adds 3 to 6 Physical Damage to Attacks | DPS +14.020% | 1 to 3 physical; 3 of 3 prefixes used | replace that roll | +7.944% |
| Weapon 2 | #2 Adds 1 to 15 Lightning damage to Attacks | DPS +12.024% | 1 to 11 lightning | replace that roll | +3.041% |
| Weapon 2 | #3 Adds 5 to 9 Fire damage to Attacks | DPS +11.193% | no free prefix | replace the cold prefix (worth 3.041%) | +8.619% |
| Weapon 2 | #4 Adds 4 to 8 Cold damage to Attacks | DPS +9.778% | 1 to 3 cold | replace that roll | +6.409% |
| Helmet (Shabby Hood) | #2 +29 to maximum Life | EHP +7.696% | +13 life | replace that roll | +4.246% |
| Body Armour | #3 +15% to Cold Resistance | EHP +4.539% | +8% cold; 3 of 3 suffixes used | replace that roll | +2.068% |
| Boots | #1 +29 to maximum Life | EHP +7.696% | +14 life | replace that roll | +3.981% |
| Belt (magic) | #7 +51 to Armour | EHP +2.068% | +19 armour | replace that roll | +1.171% |
| Amulet (unique Revered Resin) | 10 entries, #1 +8.272% DPS | | a unique | cannot be modified | n/a |
| Ring 2 (magic Ruby Ring) | not ranked | | 1 prefix | add Adds 1 to 15 Lightning damage to Attacks | +12.024% |

Other measured removals (worth of the current affix): Weapon 1 flat physical -10.275% DPS, Weapon 1 crit -0.889%, Weapon 1 life on hit 0, Weapon 1 mana on kill 0, quiver physical -5.606%, quiver cold -3.041%, quiver lightning -8.982%, helmet life -3.450% EHP. Quiver swaps: cold to 20% increased Damage with Bow Skills +6.632%.

The UI shows the same problem. With the debug binary's JSON served to the running UI at 1440 px (request interception, because the running server predates `5c5ed08`), the Stat Priority card is a 404 px column 2,205 px tall; the first screen shows Main Hand, Off Hand and Helmet, and the top two Main Hand lines are affixes the bow already has.

Size and time: `sensitivity --json` is 94,550 B pretty (57,252 B compact; `slots` 18,071 B compact, `probes` 35,819 B) and `duration_ms` 1,241 to 1,333 ms over 3 debug runs, against 63,154 B and 594 ms for the release binary without slots. MCP `sensitivity` on the same file: 162,828 B on the wire (text 94,549 B, `structuredContent` 57,252 B). A Python prototype against `data/poe2.db` found 14 to 30 candidate groups per slot at level 15 (211 over 10 slots including Ring 2).

Affix identification is feasible with no new data: a prototype mapped all 28 explicit affixes on the live gear (advanced-copy headers) to exactly one group each, and matched 51 of 60, 53 of 57 and 35 of 40 explicit lines (gear and jewels) on `tests/fixtures/regress/shadow_infiltrator_endgame.toml`, `duelist_maa_triset.toml` and the deadeye `spec.toml` (PoB format, no headers) with no ambiguous match. In `data/poe2.db`, 271 item mod groups have only full-coverage tiers, 28 have no full-coverage tier, and none mix, so a group missing from the full-coverage catalog can never collide with a candidate.

## Current behavior

- `sensitivity_with_supervisor` (`src/optimizer/services.rs:84-106`) runs the probe report, then `rank_slot_affixes`, and returns `SensitivityServiceReport` (`src/optimizer/types.rs:369-383`) with `slots` after the flattened report. CLI `--json`, MCP `sensitivity` (`src/mcp/tools.rs:881-883`, `:1554`) and the UI (`src/ui/api_preview.rs:374-399`) all return this struct.
- `rank_slot_affixes` (`src/optimizer/slot_priority.rs:73-212`) walks `weapon_slots(report.weapon_set)` plus `ARMOUR_AND_JEWELLERY_SLOTS` (`:18-26`), which has no `Ring 2`. For each slot, `slot_carrier` (`:222-280`) takes the equipped `raw` (trimmed) and its base tags, or a blank `Rarity: RARE` base for an empty armour slot, or `Err("empty")` for an empty weapon slot.
- Candidates (`:121-134`): for every group in `catalog.mods_by_group`, the last tier with `level <= spec.character.level` and positive spawn weight on the carrier's tags, rolled at the top of its range with `roll_mod_line(l, 1.0)` (`src/guardrails/starter_craft.rs:319`).
- Measurement (`:144-159`): one delta batch per slot, `[carrier.raw]` then `format!("{}\n{}", carrier.raw, lines)` per candidate, so every candidate is appended after the item's last line, including after trailers such as `Fractured Item` or `Can only be equipped if you are wielding a Bow.` (in the `item-eval` runs above, PoB2 then reported that trailer as a partial line without changing the numbers). Scoring (`:160-193`): `score = max(0, dps%) + max(0, ehp%)`, DPS zeroed when no skill group is enabled, kept when `score >= 0.05`, sorted by score then group name, truncated to 10 (`:194-202`).
- Nothing reads the equipped item's own affixes, its rarity, or corruption. `SlotAffixPriority` (`:31-44`) has no notion of add, upgrade or swap.
- `StarterGearCatalog` (`src/guardrails/starter_catalog.rs:52-58`) loads only full-coverage item mods with a positive weight (`:241-301`); `DbModEntry` (`:27-35`) does not keep the affix name, although the DB JSON has it (`"affix":"Hale"`). `parse_raw_item_header` (`src/guardrails/types.rs:233`) returns `(RARITY, title, base)`. `crate::copilot::normalize_waystone_mod_line` (`src/copilot/waystone_parse.rs:50`, re-exported at `src/copilot/mod.rs:117`) strips `38(35-40)%` roll ranges and `(augmented)`, `(fractured)`, `(crafted)`, `(desecrated)`, `(implicit)` tags; `optimizer` and `copilot` are both L3, and `slot_priority.rs` already imports `crate::copilot::MetricDelta`.
- PoB2 ground truth: its crafting list excludes every mod whose group is already on the item (`vendor/PathOfBuilding-PoE2/src/Classes/ItemsTab.lua:2482-2511`); it maps an advanced-copy header to mod ids by affix name, prefix or suffix, and spawn weight (`vendor/PathOfBuilding-PoE2/src/Classes/Item.lua:765-806`); a Rare has 6 affixes and a Magic item 2 (`Item.lua:1861-1878`).
- UI: `renderStatPriorityHtml` (`web/panels/skills_gear_reports.js:309-352`) draws one card per slot (`renderSlotPriorityHtml`, `:299-307`, top 5 lines with `formatAffixGain`, `:292-297`) and labels `Ring 1` as "Rings" (`:287-290`). `refreshStatPriority` (`web/panels/skills_gear.js:382-397`) re-runs `sensitivity` whenever slug, milestone, level, items or skills change, so a Scan Gear refresh already re-ranks. Offline (`--export-html`) never calls `sensitivity`, so the card stays hidden there.
- Loot evaluation (`src/copilot/item_eval.rs:292`, toasts in `web/panels/companion_bar.js:362`) already measures the copied item against the equipped one with PoB2 and needs no priority list.

## Design

### Decisions

- Every entry is measured against the item as worn. If the item has an affix of the candidate's group, the entry is an Upgrade: that affix's lines are replaced by the candidate's. Otherwise, if the item has a free slot of the candidate's kind, it is an Add: the lines are inserted. Otherwise it is a Swap: the cheapest removable affix of that kind is replaced, and the entry names it. Gains below `MIN_SCORE_PCT` are dropped as today, which removes upgrades the current roll already beats.
- Fractured affixes are never replaced or removed; a candidate whose group is on the item as a fractured affix gets no entry. Unique and corrupted items are locked: no entries, a note instead.
- Capacity is 3 prefixes and 3 suffixes for Normal, Magic and Rare items, because the purchase the list points to is a Rare of that base (PoB2 limits a Rare to 6, `Item.lua:1873-1874`). Affix-limit modifiers are ignored.
- Each removable affix's worth is measured once per slot by removing it (one delta each). A Swap lists every removable affix of that kind whose worth is within `MIN_SCORE_PCT` of the cheapest, in item order, and is measured with the first. This shows ties such as "Grants 2 Life per Enemy Hit or Gain 3 Mana per enemy killed" instead of silently choosing one, because PoB2 scores movement speed, mana on kill and rarity at 0 although players value them.
- `next_upgrades` holds the top-ranked entry of each equipped, unlocked slot, ordered by score (ties by slot order), at most 5. Empty slots are left out because their gains are measured against a blank base, not against nothing. The field is declared before the flattened report so it is near the top of CLI and MCP JSON.
- `Ring 2` is ranked like `Ring 1`, and the UI labels each ring by its slot.

### Affix identification (`src/optimizer/item_affixes.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AffixKind { Prefix, Suffix, Unknown }

#[derive(Debug, Clone)]
pub(super) struct ItemAffix {
    pub(super) kind: AffixKind,
    pub(super) group: Option<String>,
    pub(super) fractured: bool,
    pub(super) lines: std::ops::Range<usize>,
    pub(super) display: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ItemAffixes {
    pub(super) locked: Option<&'static str>,
    pub(super) affixes: Vec<ItemAffix>,
    pub(super) insert_at: usize,
}

impl ItemAffixes {
    pub(super) fn parse(raw: &str, base: &DbBaseEntry, catalog: &StarterGearCatalog) -> Self;
    pub(super) fn open(&self, kind: AffixKind) -> u8;
    pub(super) fn edit(&self, raw: &str, replace: Option<&ItemAffix>, new_lines: &[String]) -> String;
}
```

- `lines` indexes `raw.lines()`; `display` is each line passed through `normalize_waystone_mod_line`, for example `+13 to maximum Life`. `locked` is `Some("unique")` when `parse_raw_item_header` gives rarity `UNIQUE`, `Some("corrupted")` when a line equals `Corrupted`, else `None`.
- Advanced-copy format (any line starting with `{ ` and containing ` Modifier`): a header matching `{ [<flags> ]Prefix Modifier "<name>"` or `Suffix Modifier` starts an affix; the flag word `Fractured` sets `fractured`; other flags (for example `Desecrated`) are ignored. The affix's lines are the following lines up to the next line starting with `{` or `--------`. Implicit, unique, rune and enchant blocks are not affixes. The game writes an em dash before the tags (`(Tier: 9) \u{2014} Life }`); do not depend on it.
- Group lookup, advanced format: the catalog mod whose `affix` equals the header name, whose kind matches, whose `spawn_weight(&base.tags) > 0`, and whose line shapes equal the block's line shapes (same count, in order). Several hits: first by group name. No hit: `group = None`; the header still gives the kind.
- PoB format (has an `Implicits: N` line, no headers): the explicit lines are the lines after the `N` implicit lines, minus lines whose leading `{...}` tags include `enchant`, `rune`, `implicit` or `crafted`; a `{fractured}` tag sets `fractured`. Match groups with more than one line first, accepting a group only when all its lines are present and every number falls inside one tier's ranges; then single-line groups by shape. Each line is used once. Unmatched lines become `AffixKind::Unknown` with `group = None`.
- Plain game copy (no headers and no `Implicits:` line): treat lines after the `Item Level:` section, minus `(implicit)`, `(rune)` and `(enchant)` lines, like PoB-format lines, but drop unmatched lines instead of counting them, because they cannot be told from flavour text. All 13 live items carry headers, so this path is unverified against real Scan Gear output.
- Line shape: `normalize_waystone_mod_line`, then every `(a-b)` range and every number becomes `#`, so `+(10-19) to maximum Life` and `+13(10-19) to maximum Life` both become `+# to maximum Life`.
- `open(kind)`: `min(3 - count(kind), 6 - count(all))`, floored at 0, where `Unknown` affixes count only toward the total. `edit` replaces the `replace` affix's line range with `new_lines` (keeping its header line, measured to give the same numbers as dropping it: +32.723% and +8.619% both ways), or inserts `new_lines` at `insert_at` (the line after the last affix line, or the end of `raw` when there are none).
- `src/guardrails/starter_catalog.rs`: add `pub(crate) affix: Option<String>` to `DbModEntry` and `affix: Option<Cow<'a, str>>` to `LeanModJson`, filled in `load_full_coverage_item_mods_from_db`.

### Report types (`src/optimizer/slot_priority.rs`, re-exported from `src/optimizer/mod.rs:59`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AffixAction { Add, Upgrade, Swap }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplacedAffix {
    pub lines: Vec<String>,
    pub worth: f64,
}

pub struct SlotAffixPriority {
    /* existing fields unchanged */
    pub action: AffixAction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<ReplacedAffix>,
}

pub struct SlotStatPriority {
    /* existing fields unchanged */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_prefixes: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_suffixes: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextUpgrade {
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(flatten)]
    pub affix: SlotAffixPriority,
}

pub(super) fn next_upgrades(slots: &[SlotStatPriority]) -> Vec<NextUpgrade>;
```

- `ReplacedAffix.lines` are `display` lines; `worth` is `round3(max(0, -dps%) + max(0, -ehp%))` from the removal delta, with DPS ignored when no skill group is enabled. Upgrade entries have exactly one `ReplacedAffix`; Swap entries one or more alternatives; Add entries none. Add doc comments (`///`) on the new public items; ADR-0005 forbids inline comments.
- `note` gains `"unique"` and `"corrupted"`. `open_prefixes` and `open_suffixes` are `Some` only for an equipped, unlocked item. Empty-slot carriers keep today's behavior: every entry is an Add.
- `SensitivityServiceReport` (`src/optimizer/types.rs:371`) gains `#[serde(default)] pub next_upgrades: Vec<NextUpgrade>` declared between `duration_ms` and `report`; `sensitivity_with_supervisor` fills it with `next_upgrades(&slots)`.
- JSON example of one entry: `{"slot":"Weapon 2","base":"Fire Quiver","rank":1,"group":"FireDamage","mod_id":"...","is_prefix":true,"tier_level":8,"lines":["Adds 5 to 9 Fire damage to Attacks"],"dps_gain_pct":8.619,"ehp_gain_pct":0.0,"score":8.619,"action":"swap","replaces":[{"lines":["Adds 1 to 3 Cold damage to Attacks"],"worth":3.041}]}`.

### Algorithm per slot in `rank_slot_affixes`

1. Add `"Ring 2"` after `"Ring 1"` in `ARMOUR_AND_JEWELLERY_SLOTS`.
2. `slot_carrier` also returns `Option<ItemAffixes>` (parsed for an equipped item). If `locked` is set, push the slot with that note, `equipped: true`, the base, and no affixes; continue.
3. Batch 1: `[raw]` plus, for each affix with a known kind and `!fractured`, `edit(raw, Some(affix), &[])`. Worth per affix as above.
4. Candidates as today. For each: same group on the item and fractured: skip. Same group, not fractured: Upgrade. Else `open(kind) > 0`: Add. Else Swap over the removable same-kind affixes (known kind, not fractured); none: skip.
5. Batch 2: `[raw]` plus one `edit` per kept candidate. Score, threshold, sort, truncate and rank exactly as today.

### UI (`web/panels/skills_gear_reports.js`)

- Delete the `'Ring 1': 'Rings'` label. Each row shows the lines, then a `badge badge-neutral` with Add, Upgrade or Swap, then a muted `replaces <lines>` (alternatives joined with ` or `, each affix's lines with ` / `) when `replaces` is not empty, then the gain as today.
- Slot head, right side: `<base> · 1 prefix, 2 suffixes open` (or `full` when both are 0) for equipped items; `Unique` or `Corrupted` with the row `Can't be modified. Compare a replacement with Test Item.` for locked slots; empty slots unchanged.
- Above the grid, a `Next upgrades` section with an ordered list of `next_upgrades`: slot label, action badge, lines, `replaces ...`, gain. When it is empty: `No single affix change gains 0.05% or more.` Below it, when any armour or jewellery slot is empty: `Empty: Gloves, Boots` (slots with `equipped: false` and no `note`).
- Subtitle: `Best roll each slot can get at Lv N, measured by PoB2 against the item you wear. Movement speed, mana and rarity score 0, so check what a swap replaces.`
- Reuse `.stat-priority-list` and `.stat-priority-line`; add at most one small rule in `web/styles.css` for the section spacing. `web/panels/skills_gear.js` needs no change (437 of 450 lines). Loading, Updating and offline states are unchanged.

### Edge cases

- Two affixes of one group on an item (bad data): use the first. A hybrid group never matches a single-line block, and its tiers share a line count, so an Upgrade swaps all its lines.
- Weapon 2 holding a quiver is ranked like any item; an empty Weapon 2 keeps the `empty` note.
- A Magic or Normal item shows free slots up to 3 and 3; the player gets there with a Rare of that base.
- `next_upgrades` skips slots with a note, slots with `equipped: false`, and slots with no entries.

## Out of scope

- Guardrail floors. Resists, attributes and mana sustain are scored only through DPS and EHP, so at act2 fire, cold and lightning resistance each score +4.161% EHP on every slot although the live character has 0% lightning (-10% after the act2 penalty, under the balanced floor of 20%), and Ring 1's top 10 drops lightning by the group-name tie break. That needs its own spec.
- Shrinking MCP `sensitivity` output (162,828 B). Spec 02's `detail` parameter is the pattern; `next_upgrades` near the top is the only change here. No edit to `src/mcp/tools.rs`.
- CLI pretty output: `src/cli/optimize.rs` is at its 802-line ratchet.
- Mirroring the list into the Co-Pilot tab or the companion HUD.
- Ranking rare replacements for uniques or corrupted items, multi-affix target items, and cumulative upgrades. Entries are independent single changes.
- Loot evaluation, flasks, charms, jewels, and weapon sets other than `report.weapon_set`.

## Build steps

1. `src/guardrails/starter_catalog.rs`: add `affix` to `LeanModJson` and `DbModEntry` and fill it.
2. `src/optimizer/item_affixes.rs` (new) with the types and functions above, plus `mod item_affixes;` in `src/optimizer/mod.rs`. Keep it under 450 lines; it should be about 200.
3. `src/optimizer/slot_priority.rs`: Ring 2, the new fields and types, locked slots, the two batches, the Add, Upgrade and Swap rules, and `next_upgrades`. It is 288 lines; if it passes 450, move `next_upgrades` into `item_affixes.rs` rather than raising a ratchet.
4. `src/optimizer/types.rs` and `src/optimizer/services.rs`: the `next_upgrades` field and its fill. `src/optimizer/mod.rs:59`: re-export `AffixAction`, `NextUpgrade` and `ReplacedAffix`.
5. `tests/optimizer_tools_tests.rs`: the test below. Watch it fail on the unchanged code, then pass. The existing `stat_priority_ranks_real_slot_affixes_on_equipped_items_and_empty_slots` (`:1387-1458`) must pass unchanged; its duelist bow (115% increased Physical Damage at level 80, best tier 155 to 169%) becomes an Upgrade that still has `dps_gain_pct > 0`.
6. Consult `.agents/skills/modern-web-guidance/SKILL.md` (ordered lists, badges), then edit `web/panels/skills_gear_reports.js` and `web/styles.css`.
7. `web/ui.test.mjs:1852-1866`: give the fake report `next_upgrades: [{ slot: 'Ring 1', base: 'Iron Ring', action: 'upgrade', lines: ['+39 to maximum Life'], replaces: [{ lines: ['+13 to maximum Life'], worth: 3.4 }], dps_gain_pct: 0, ehp_gain_pct: 4.2, score: 4.2 }]`, change the slot entry to `equipped: true, open_prefixes: 1, open_suffixes: 2` with `action: 'add'` on its affix, and replace the `'Rings'` check with checks for `'Ring 1'`, `'Next upgrades'`, `'Upgrade'` and `'replaces +13 to maximum Life'`.
8. Run the gates, take the screenshots, and delete this spec in the same commit (ADR-0001).

## Verification

### Behavioral test

Add `stat_priority_measures_each_affix_against_the_equipped_item` to `tests/optimizer_tools_tests.rs`, next to the `5c5ed08` test and with the same setup (`common::lock_supervisor()`, `sensitivity_with_supervisor`, `SensitivityOptions::default()`):

1. Load `regress/shadow_infiltrator_endgame.toml` with `common::load_fixture_spec`, set `character.level = 20`, and set the `Helmet` item's `raw` to the lines below joined with `\n`, in a normal (not raw) string literal so that `\u{2014}` becomes the em dash the game writes. The affix names and tiers come from the live deadeye gear and map to `IncreasedLife`, `FireResistance`, `ColdResistance` and `GlobalIncreaseMinionSpellSkillGemLevel` in `data/poe2.db`.

```text
Item Class: Helmets
Rarity: Rare
Test Crown
Shabby Hood
--------
Requires: Level 4
--------
Item Level: 20
--------
{ Prefix Modifier "Hale" (Tier: 10) \u{2014} Life }
+13(10-19) to maximum Life
{ Fractured Suffix Modifier "of the Whelpling" (Tier: 8) \u{2014} Elemental, Fire, Resistance }
+10(6-10)% to Fire Resistance
{ Suffix Modifier "of the Seal" (Tier: 8) \u{2014} Elemental, Cold, Resistance }
+8(6-10)% to Cold Resistance
{ Suffix Modifier "of the Taskmaster" (Tier: 2) \u{2014} Minion, Gem }
+1 to Level of all Minion Skills
```

2. Helmet: `equipped`, `open_prefixes == Some(2)`, `open_suffixes == Some(0)`.
3. The `IncreasedLife` entry exists, is `Upgrade`, and its `replaces` lines are exactly `[["+13 to maximum Life"]]`.
4. The `CriticalStrikeChance` entry (a suffix) exists, is `Swap`, and its `replaces` lines are exactly `[["+1 to Level of all Minion Skills"]]`.
5. For every helmet entry: group is not `FireResistance`; a suffix is never `Add`; a prefix is never `Swap`.
6. `slots` contains `Ring 2`; `next_upgrades` has at most 5 entries, distinct slots, and non-increasing `score`.

Measured on this exact input with today's debug binary and `item-eval`: the helmet ranking today is `CriticalStrikeChance` +2.845% DPS, `IncreasedLife` +1.945% EHP (appended), `LocalEvasionRating`, `EvasionAppliesToDeflection` and `LocalIncreasedEvasionAndLife`; no resistance entry reaches 0.05%. Replacing the +13 life roll gives +1.281% EHP; removing the minion level costs 0 and removing the cold resistance costs 1.523% EHP, so the minion line is the only swap victim, and the swap gives +2.845% DPS. Assert the structure, not these numbers, so a PoB2 bump does not break the test.

Wrong implementations this catches: today's append (life is an Add with no `replaces`, and crit is added to a full suffix list); ignoring fractured affixes (a `FireResistance` Upgrade, or the fire line offered as a victim); choosing the victim by item order or listing every same-kind affix (the cold line appears in `replaces`); keeping roll ranges in display lines (`+13(10-19)`); dropping Ring 2; one `next_upgrades` entry per affix instead of per slot.

### End-to-end check

```bash
mkdir -p /tmp/s07 && cp builds/deadeye-dogfood/live.toml /tmp/s07/
target/release/poe2lab sensitivity /tmp/s07/live.toml --json > /tmp/s07/sens.json
jq '.next_upgrades[] | {slot, action, lines, replaces, dps_gain_pct, ehp_gain_pct}' /tmp/s07/sens.json
jq '.slots[] | {slot, note, open_prefixes, open_suffixes, a: [.affixes[] | [.action, .group, .score]]}' /tmp/s07/sens.json
```

Expected while `live.toml` is unchanged (level 15, act1, PoB2 `ce385066`): `next_upgrades` is Weapon 1 Upgrade `Adds 6 to 11 Physical Damage` replacing `Adds 1 to 4 Physical Damage` (worth 10.275) at DPS +32.723; Gloves Add `Adds 3 to 6 Physical Damage to Attacks` +14.02; Ring 1 Add, same line, +14.02; Helmet Add `+46 to Evasion Rating` EHP +12.832; Ring 2 Add `Adds 1 to 15 Lightning damage to Attacks` +12.024. Per slot: Weapon 1 has no `LocalPhysicalDamagePercent` or `LocalCriticalStrikeChance` entry and a `LocalIncreasedAttackSpeed` Swap at +10.441 listing both `Grants 2 Life per Enemy Hit` and `Gain 3 Mana per enemy killed`; Weapon 2 (`open_prefixes` 0, `open_suffixes` 2) has `FireDamage` Swap replacing the cold line at +8.619, projectile level Add +8.272, physical Upgrade +7.944, bow damage Swap +6.632, cold Upgrade +6.409, lightning Upgrade +3.041; Helmet life Upgrade +4.246; Body Armour life Add +7.696 and cold Upgrade +2.068; Boots life Upgrade +3.981; Belt armour Upgrade +1.171; Amulet `note: "unique"` with no entries. If the owner has re-scanned gear, check shapes only. Record `duration_ms` before and after. Ring 2 (about 31 deltas), the removals (28) and the second baseline per slot (9) add about 68 deltas and the locked amulet drops 29, so expect roughly 20% more than today's 1,241 to 1,333 ms debug runs (unverified; no release build with `5c5ed08` existed when this was written).

Screenshots of each changed state at 1440 px: the Next upgrades list, the Main Hand card with Upgrade and Swap rows, and the locked Amulet card. The running UI server may predate the change; either restart it from the new build or do what this spec's author did: drive Playwright Chromium (`~/.cache/ms-playwright/chromium-1259/chrome-linux64/chrome`) over CDP as `scripts/ui-smoke.mjs` does, enable `Fetch` for `*`, fulfill `POST */sensitivity` with `/tmp/s07/sens.json`, fail every other non-GET request except `eval-preview`, open `http://127.0.0.1:3737/`, click `#tab-skills`, and capture the `.subcard` around `.stat-priority-grid`. Never POST to the owner's server otherwise.

### Gates

`make check`, `make check-full`, `make promises`, `make ui-smoke`, `node --test web/ui.test.mjs`, and `scripts/strip-comments.py check HEAD`. No ratchet goes up.

## Done when

- [ ] No entry adds a group the equipped item already has, adds a kind the item has no room for, or touches a fractured affix; uniques and corrupted items have no entries.
- [ ] Upgrade and Swap entries name what they replace, and their gains are PoB2 deltas of the edited item against the worn one.
- [ ] Ring 2 is ranked and `next_upgrades` lists the best change per slot, near the top of the JSON.
- [ ] The Skills & Gear card shows the Next upgrades list, action badges, `replaces` text and open-slot counts.
- [ ] `stat_priority_measures_each_affix_against_the_equipped_item` failed before the change and passes after; the `5c5ed08` test and the updated UI test pass.
- [ ] The end-to-end numbers match or the differences are explained; the screenshots are saved under `.git/poe2-verify/` (AGENTS.md keeps verification dumps there) and listed in the final report.
- [ ] All gates pass, and this spec is deleted in the commit that lands the test.

## Open questions

- Should a Swap ever replace an affix PoB2 scores at 0 (movement speed, mana on kill, rarity)? Recommended: allow it but always name the alternatives, as designed. Protecting them would also protect dead affixes such as minion levels on a bow build, and the UI text already says what is replaced.
- Should guardrail floors (resists, attributes, mana sustain) re-rank this list? Recommended: yes, as a separate spec after this one lands, because it needs floor data from the guardrail profile and a ranking rule the owner should choose.
- Should MCP `sensitivity` get a `detail` option that returns only `next_upgrades`? Recommended: yes, after spec 02 lands, reusing its `detail` parameter.
- Should the Next upgrades list also appear on the Co-Pilot tab? Recommended: not yet; keep it beside Scan Gear in Skills & Gear and decide after a play session.
