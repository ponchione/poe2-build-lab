local stdout, stderr = io.stdout, io.stderr
local output_path = arg and arg[1] or nil
local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(script_dir .. "pob2_common.lua")
pob2_common.install_stderr_print(stderr, true)

local dump_fast = dofile(script_dir .. "dump_gamedata_fast.lua")
local dump_cov = dofile(script_dir .. "dump_gamedata_coverage.lua")
local dump_areas = dofile(script_dir .. "dump_gamedata_areas.lua")
local dump_quests = dofile(script_dir .. "dump_gamedata_quests.lua")
dump_fast.bootstrap_lean_pob2(stderr)

local json_object, json_array = pob2_common.json_object, pob2_common.json_array
local sorted_keys, sorted_numeric_keys = pob2_common.sorted_keys, pob2_common.sorted_numeric_keys
local sanitize_value, is_finite_number = dump_fast.sanitize_value, dump_fast.is_finite_number

local function finite_or_nil(v) return is_finite_number(v) and v or nil end
local function string_or_nil(v) return v and tostring(v) or nil end

local CANONICAL_SKILL_TYPES = {
	[7] = "Hit",
	[10] = "ShieldSkill",
	[21] = "Strike",
	[32] = "TriggersOtherSkill",
	[33] = "TriggeredByTrap",
}

local skill_type_names = {}
for k, val in pairs(SkillType) do
	local prev = skill_type_names[val]
	if type(val) == "number" and (not prev or #k < #prev or (#k == #prev and k < prev)) then
		skill_type_names[val] = k
	end
end
for val, canonical in pairs(CANONICAL_SKILL_TYPES) do
	if SkillType[canonical] == val then skill_type_names[val] = canonical end
end

local function sorted_true_keys(tbl, names)
	local out = json_array()
	for k, v in pairs(tbl or {}) do
		if v then out[#out + 1] = names and names[k] or tostring(k) end
	end
	table.sort(out)
	return out
end

local function decode_skill_type_set(tbl) return sorted_true_keys(tbl, skill_type_names) end

local function decode_skill_type_list(tbl)
	local out = json_array()
	for i, v in ipairs(tbl or {}) do out[i] = skill_type_names[v] or tostring(v) end
	return out
end

local function copy_flat_array(tbl)
	local out = json_array()
	for _, v in ipairs(tbl or {}) do
		if type(v) == "string" or type(v) == "boolean" or is_finite_number(v) then out[#out + 1] = v end
	end
	return out
end

local function string_array(tbl)
	local out = json_array()
	for i, v in ipairs(tbl or {}) do out[i] = tostring(v) end
	return out
end

local describe_with_cov = dump_cov.make_stat_describer_inspector()
local check_mod_line_coverage, check_multiline_mod_coverage = dump_cov.make_mod_coverage_checker()

local function summarize_level(level)
	if not level then return nil end
	local out = json_object()
	for k, v in pairs(level) do
		if type(k) == "string" then out[k] = sanitize_value(v) end
	end
	return out
end

local function extract_granted_effect_details(ge, gem_for_display)
	local levels = ge.levels or {}
	local level_keys = sorted_numeric_keys(levels)
	local levels_count = #level_keys
	local min_lvl = level_keys[1] or 1
	local max_lvl = level_keys[levels_count] or min_lvl
	local default_lvl = (gem_for_display and gem_for_display.naturalMaxLevel) or (levels[20] and 20) or max_lvl
	if not levels[default_lvl] and levels_count > 0 then
		local best = min_lvl
		for _, lvl in ipairs(level_keys) do
			if lvl <= default_lvl then best = lvl end
		end
		default_lvl = best
	end
	default_lvl = math.max(default_lvl, 1)

	local actor_level = levels[default_lvl] and finite_or_nil(levels[default_lvl].levelRequirement) or 80
	local function display_instance(quality)
		return { level = default_lvl, quality = quality, actorLevel = actor_level, gemData = gem_for_display }
	end

	local stat_sets_out = json_array()
	local coverage_lines = json_array()

	for _, stat_set in ipairs(ge.statSets or {}) do
		local const_stats_arr = json_array()
		for _, pair in ipairs(stat_set.constantStats or {}) do
			const_stats_arr[#const_stats_arr + 1] = json_array({ tostring(pair[1]), finite_or_nil(pair[2]) or tostring(pair[2]) })
		end

		local described_lines = json_array()
		local describe_error = nil
		local set_label = tostring((stat_set.label ~= "" and stat_set.label) or ge.name or ge.id or "")

		if stat_set.statDescriptionScope then
			local local_map, seen_stats, seen_lines = stat_set.statMap, {}, {}
			local function describe_pass(inst, is_q20)
				local ok_stats, stats = pcall(calcLib.buildSkillInstanceStats, inst, ge, stat_set, false)
				if not ok_stats then
					if not is_q20 then describe_error = tostring(stats) end
					return
				end
				local ok_desc, entries = describe_with_cov(stats, stat_set.statDescriptionScope, is_q20, local_map)
				if not ok_desc then
					if not is_q20 then describe_error = entries end
					return
				end
				for _, e in ipairs(entries) do
					local is_new = not is_q20
					if is_q20 then
						if e.active_stats and #e.active_stats > 0 then
							for _, ast in ipairs(e.active_stats) do
								if not seen_stats[ast] then is_new = true; break end
							end
						elseif e.stat then
							is_new = not seen_stats[e.stat]
						else
							is_new = not seen_lines[e.line]
						end
					end
					if is_new then
						if e.stat then seen_stats[e.stat] = true end
						for _, ast in ipairs(e.active_stats or {}) do seen_stats[ast] = true end
						if not seen_lines[e.line] or not is_q20 then
							seen_lines[e.line] = true
							described_lines[#described_lines + 1] = e.line
						end
						coverage_lines[#coverage_lines + 1] = {
							line = e.line, status = e.status, stat = e.stat, stat_set = set_label,
						}
					end
				end
			end
			describe_pass(display_instance(0), false)
			if ge.qualityStats and #ge.qualityStats > 0 then describe_pass(display_instance(20), true) end
		end

		stat_sets_out[#stat_sets_out + 1] = {
			granted_effect_id = string_or_nil(ge.id),
			label = set_label,
			stat_description_scope = string_or_nil(stat_set.statDescriptionScope),
			base_flags = sorted_true_keys(stat_set.baseFlags),
			stats = string_array(stat_set.stats),
			constant_stats = const_stats_arr,
			described_lines = described_lines,
			describe_error = describe_error,
		}
	end

	return {
		id = string_or_nil(ge.id),
		name = string_or_nil(ge.name),
		is_support = not not ge.support,
		is_lineage = not not ge.isLineage,
		levels_count = levels_count,
		default_level = default_lvl,
		level_1 = summarize_level(levels[min_lvl]),
		level_max = summarize_level(levels[default_lvl]),
		color = ge.color,
		cast_time = finite_or_nil(ge.castTime),
		description = string_or_nil(ge.description),
		from_item = not not ge.fromItem,
		from_tree = not not ge.fromTree,
		unique_triggered = not not ge.uniqueTriggered,
		hidden = not not ge.hidden,
		legacy = not not ge.legacy,
		gem_family = string_array(type(ge.gemFamily) == "string" and { ge.gemFamily } or ge.gemFamily),
		weapon_types = sorted_true_keys(ge.weaponTypes),
		minion_list = copy_flat_array(ge.minionList),
		support_context = sanitize_value(ge.supportContext),
		quality_stats = sanitize_value(ge.qualityStats),
		alt_quality_stats = sanitize_value(ge.altQualityStats),
		skill_types = decode_skill_type_set(ge.skillTypes),
		minion_skill_types = decode_skill_type_set(ge.minionSkillTypes),
		require_skill_types = decode_skill_type_list(ge.requireSkillTypes),
		exclude_skill_types = decode_skill_type_list(ge.excludeSkillTypes),
		add_skill_types = decode_skill_type_list(ge.addSkillTypes),
		ignore_minion_types = not not ge.ignoreMinionTypes,
		support_gems_only = not not ge.supportGemsOnly,
		cannot_be_supported = not not ge.cannotBeSupported,
		is_trigger = not not ge.isTrigger,
		stat_sets = stat_sets_out,
		coverage_lines = coverage_lines,
	}
end

local function merge_sorted_string_arrays(arrays)
	local seen = {}
	local list = {}
	for _, arr in ipairs(arrays) do
		for _, val in ipairs(arr or {}) do
			if not seen[val] then
				seen[val] = true
				list[#list + 1] = val
			end
		end
	end
	table.sort(list)
	return json_array(list)
end

local GRANTED_EFFECT_FIELDS = {
	"id", "name", "is_support", "is_lineage", "description", "skill_types", "minion_skill_types",
}
local SHARED_EFFECT_FIELDS = {
	"cast_time", "levels_count", "default_level", "level_1", "level_max",
	"require_skill_types", "exclude_skill_types", "add_skill_types",
	"ignore_minion_types", "support_gems_only", "cannot_be_supported", "is_trigger",
}
local PRIMARY_EFFECT_FIELDS = {
	"from_tree", "unique_triggered", "hidden", "legacy", "support_context", "quality_stats", "alt_quality_stats", "color",
}

local function copy_fields(dst, src, fields)
	for _, field in ipairs(fields) do dst[field] = src[field] end
	return dst
end

local function dump_gems_and_skills()
	local gems_out = json_array()
	local gem_granted_ids = {}
	local additional_parent_gem = {}

	local gem_entries = {}
	for pob_id, gem in pairs(data.gems or {}) do
		gem_entries[#gem_entries + 1] = { pob_id = pob_id, gem = gem }
	end
	table.sort(gem_entries, function(a, b)
		local ga = tostring(a.gem.gameId or a.pob_id)
		local gb = tostring(b.gem.gameId or b.pob_id)
		if ga ~= gb then
			return ga < gb
		end
		return a.pob_id < b.pob_id
	end)

	for _, entry in ipairs(gem_entries) do
		local pob_id = entry.pob_id
		local gem = entry.gem
		local ge = gem.grantedEffect
		local gem_id = tostring(gem.gameId or pob_id)
		if gem.grantedEffectId then
			gem_granted_ids[gem.grantedEffectId] = true
		end

		local additional_ids = json_array()
		local idx = 1
		while gem["additionalGrantedEffectId" .. idx] do
			local add_id = tostring(gem["additionalGrantedEffectId" .. idx])
			additional_ids[#additional_ids + 1] = add_id
			if not additional_parent_gem[add_id] then
				additional_parent_gem[add_id] = gem_id
			end
			idx = idx + 1
		end

		local effects = pob2_common.collect_unique_effects(gem.grantedEffectList, ge, false)

		local is_support = not not ge.support
		local first_eff = gem.grantedEffectList[1]
		local primary_eff = (not is_support and first_eff and not first_eff.support) and first_eff or ge

		local primary_info = nil
		local is_lineage = false
		local all_stat_sets, all_coverage_lines, granted_effects_out = json_array(), json_array(), json_array()
		local active_skill_type_lists, active_minion_type_lists = {}, {}
		local weapon_type_lists, minion_lists = {}, {}
		local descriptions = json_array()
		local descriptions_seen = {}

		for _, eff in ipairs(effects) do
			local info = extract_granted_effect_details(eff, gem)
			is_lineage = is_lineage or info.is_lineage
			if eff == primary_eff then
				primary_info = info
			end
			for _, ss in ipairs(info.stat_sets) do
				all_stat_sets[#all_stat_sets + 1] = ss
			end
			for _, cl in ipairs(info.coverage_lines) do
				all_coverage_lines[#all_coverage_lines + 1] = cl
			end
			if info.description and info.description ~= "" and not descriptions_seen[info.description] then
				descriptions_seen[info.description] = true
				descriptions[#descriptions + 1] = info.description
			end
			if not is_support and not info.is_support then
				active_skill_type_lists[#active_skill_type_lists + 1] = info.skill_types
				active_minion_type_lists[#active_minion_type_lists + 1] = info.minion_skill_types
			end
			weapon_type_lists[#weapon_type_lists + 1] = info.weapon_types
			minion_lists[#minion_lists + 1] = info.minion_list
			granted_effects_out[#granted_effects_out + 1] = copy_fields(copy_fields({}, info, GRANTED_EFFECT_FIELDS), info, SHARED_EFFECT_FIELDS)
		end

		local skill_types_out, minion_skill_types_out = primary_info.skill_types, primary_info.minion_skill_types
		if #active_skill_type_lists > 0 then
			skill_types_out = merge_sorted_string_arrays(active_skill_type_lists)
			minion_skill_types_out = merge_sorted_string_arrays(active_minion_type_lists)
		end

		local row = {
			id = gem_id,
			pob_id = tostring(pob_id),
			variant_id = string_or_nil(gem.variantId),
			granted_effect_id = string_or_nil(gem.grantedEffectId),
			additional_granted_effect_ids = additional_ids,
			name = tostring(gem.name or ""),
			base_type_name = string_or_nil(gem.baseTypeName),
			gem_type = string_or_nil(gem.gemType),
			gem_family = string_or_nil(gem.gemFamily),
			tier = finite_or_nil(gem.Tier),
			is_support = is_support,
			is_lineage = is_lineage,
			weapon_requirements = string_or_nil(gem.weaponRequirements),
			weapon_types = merge_sorted_string_arrays(weapon_type_lists),
			minion_list = merge_sorted_string_arrays(minion_lists),
			req_str = gem.reqStr or 0,
			req_dex = gem.reqDex or 0,
			req_int = gem.reqInt or 0,
			natural_max_level = gem.naturalMaxLevel or 1,
			tag_string = tostring(gem.tagString or ""),
			tags = sorted_true_keys(gem.tags),
			description = table.remove(descriptions, 1),
			additional_descriptions = descriptions,
			skill_types = skill_types_out,
			minion_skill_types = minion_skill_types_out,
			granted_effects = granted_effects_out,
			stat_sets = all_stat_sets,
			coverage_lines = all_coverage_lines,
		}
		copy_fields(row, primary_info, SHARED_EFFECT_FIELDS)
		copy_fields(row, primary_info, PRIMARY_EFFECT_FIELDS)
		gems_out[#gems_out + 1] = row
	end

	local skills_out = json_array()
	for _, skill_id in ipairs(sorted_keys(data.skills or {})) do
		if not gem_granted_ids[skill_id] then
			local ge = data.skills[skill_id]
			local ge_info = extract_granted_effect_details(ge, nil)
			ge_info.parent_gem_id = additional_parent_gem[skill_id]
			skills_out[#skills_out + 1] = ge_info
		end
	end

	return gems_out, skills_out
end

local function is_legacy_variant_label(label)
	return label:find("Pre%s+%d+%.%d+") ~= nil
		or label:match("^%d+%.%d+[%d%.%a]*$") ~= nil
		or label:find("QoL Test Variant", 1, true) ~= nil
end

local function should_include_unique_mod_line(item, ml, non_legacy_variant_indices)
	if ml.disabled then
		return false
	end
	if item.versionList and ml.versionList and (not item.selectedVersion or not ml.versionList[item.selectedVersion]) then
		return false
	end
	if item.baseList and ml.baseVariantList and (not item.selectedBase or not ml.baseVariantList[item.selectedBase]) then
		return false
	end
	if not ml.variantList then
		return true
	end
	if #non_legacy_variant_indices == 0 then return item:CheckModLineVariant(ml) end
	for _, idx in ipairs(non_legacy_variant_indices) do
		if ml.variantList[idx] then return true end
	end
	return false
end

local UNIQUE_LINE_FIELDS = {
	buffModLines = "buff_lines",
	enchantModLines = "enchant_lines",
	runeModLines = "rune_lines",
	implicitModLines = "implicit_lines",
	explicitModLines = "explicit_lines",
	classRequirementModLines = "explicit_lines",
}

local function add_item_lines_and_coverage(row, item)
	row.coverage_lines = json_array()
	for _, field in pairs(UNIQUE_LINE_FIELDS) do row[field] = json_array() end
	local seen, non_legacy_variant_indices = {}, {}
	for idx, label in ipairs(item.variantList or {}) do
		if not is_legacy_variant_label(label) then non_legacy_variant_indices[#non_legacy_variant_indices + 1] = idx end
	end
	local function push_unique(field, key, value)
		if seen[field .. "\0" .. key] then return end
		seen[field .. "\0" .. key] = true
		row[field][#row[field] + 1] = value
	end
	for _, list_name in ipairs(pob2_common.ITEM_MOD_LINE_LISTS) do
		for _, ml in ipairs(item[list_name] or {}) do
			local line = tostring(ml.line or "")
			if line ~= "" and should_include_unique_mod_line(item, ml, non_legacy_variant_indices) then
				push_unique(UNIQUE_LINE_FIELDS[list_name], line, line)
				local status, extra = dump_cov.classify_mod_parse(ml.modList or {}, ml.extra)
				push_unique("coverage_lines", line .. "\0" .. status, { line = line, status = status, extra = extra })
			end
		end
	end
end

local function dump_uniques()
	local uniques_out = json_array()
	local seen_ids = {}

	for _, category in ipairs(sorted_keys(data.uniques or {})) do
		local list = data.uniques[category]
		if type(list) == "table" then
			for idx, raw in ipairs(list) do
				local item = new("Item"):Item(raw, "UNIQUE", true)
				itemLib.addRuneforgingBaseVariants(item)
				local full_name = item.name or (category .. ":" .. idx)
				seen_ids[full_name] = (seen_ids[full_name] or 0) + 1
				local unique_id = seen_ids[full_name] == 1 and full_name or (full_name .. " #" .. seen_ids[full_name])

				local granted_skills = json_array()
				for _, gs in ipairs(item.grantedSkills or {}) do granted_skills[#granted_skills + 1] = sanitize_value(gs) end

				local row = {
					id = unique_id,
					name = tostring(item.title or full_name),
					full_name = full_name,
					base_name = string_or_nil(item.baseName),
					item_type = string_or_nil(item.type),
					category = category,
					league = string_or_nil(item.league),
					source = string_or_nil(item.source),
					corrupted = not not item.corrupted,
					socket_limit = finite_or_nil(item.socketLimit),
					jewel_radius_index = finite_or_nil(item.jewelRadiusIndex),
					variants = string_array(item.variantList),
					base_variants = copy_flat_array(item.baseList),
					version_list = copy_flat_array(item.versionList),
					granted_skills = granted_skills,
					raw = raw,
				}
				add_item_lines_and_coverage(row, item)
				uniques_out[#uniques_out + 1] = row
			end
		end
	end

	table.sort(uniques_out, function(a, b)
		return a.id < b.id
	end)
	return uniques_out
end

local function dump_bases()
	local bases_out = json_array()
	for _, id in ipairs(sorted_keys(data.itemBases or {})) do
		local b = data.itemBases[id]
		local imp_lines = json_array()
		local cov_lines = json_array()
		for _, line in ipairs(b.implicitLines or {}) do
			local line_str = tostring(line)
			if line_str ~= "" then
				imp_lines[#imp_lines + 1] = line_str
				cov_lines[#cov_lines + 1] = check_mod_line_coverage(line_str, false)
			end
		end

		bases_out[#bases_out + 1] = {
			id = tostring(id),
			name = tostring(b.name or ""),
			type = tostring(b.type or ""),
			sub_type = string_or_nil(b.subType),
			socket_limit = finite_or_nil(b.socketLimit),
			quality = finite_or_nil(b.quality),
			spirit = finite_or_nil(b.spirit),
			charm_limit = finite_or_nil(b.charmLimit),
			variant_list = copy_flat_array(b.variantList),
			granted_skills_have_no_reservation = not not b.grantedSkillsHaveNoReservation,
			hidden = not not b.hidden,
			implicit = string_or_nil(b.implicit),
			implicit_lines = imp_lines,
			implicit_mod_types = sanitize_value(b.implicitModTypes),
			req = sanitize_value(b.req),
			tags = sorted_true_keys(b.tags),
			weapon = sanitize_value(b.weapon),
			armour = sanitize_value(b.armour),
			flask = sanitize_value(b.flask),
			charm = sanitize_value(b.charm),
			coverage_lines = cov_lines,
		}
	end

	return bases_out
end

local function dump_mods()
	local mods_out = json_array()

	for _, category in ipairs(sorted_keys(data.itemMods or {})) do
		local tbl = data.itemMods[category]
		if type(tbl) == "table" then
			if category == "Runes" then
				for _, rune_id in ipairs(sorted_keys(tbl)) do
					local rune = tbl[rune_id]
					local slots_obj = json_object()
					local all_lines = json_array()
					local cov_lines = json_array()
					local seen_cov = {}
					local detected_type = nil
					local type_tags = {}

					local function collect_rune_lines(src, prefix)
						local dst = json_array()
						for _, line_str in ipairs(src or {}) do
							if type(line_str) == "string" and line_str ~= "" then
								dst[#dst + 1] = line_str
								all_lines[#all_lines + 1] = prefix .. line_str
								if not seen_cov[line_str] then
									seen_cov[line_str] = true
									cov_lines[#cov_lines + 1] = check_mod_line_coverage(line_str, false)
								end
							end
						end
						return dst
					end

					for _, slot_key in ipairs(sorted_keys(rune)) do
						local slot_val = rune[slot_key]
						if type(slot_val) == "table" then
							local stype = tostring(slot_val.type or "Rune")
							detected_type = detected_type or stype
							type_tags[stype:lower()] = true

							local slot_lines = collect_rune_lines(slot_val, slot_key .. ": ")
							local bonded_lines = collect_rune_lines(slot_val.bonded, slot_key .. " (bonded): ")

							slots_obj[tostring(slot_key)] = {
								lines = slot_lines,
								bonded = #bonded_lines > 0 and bonded_lines or nil,
								type = stype,
								level_req = finite_or_nil(slot_val.levelReq),
								local_mod = slot_val.localMod,
								limit = finite_or_nil(slot_val.limit),
								limit_id = string_or_nil(slot_val.limitId),
								is_socket_bound = slot_val.isSocketBound and true or nil,
								can_socket_in_chakra_slots = slot_val.canSocketInChakraSlots and true or nil,
								can_socket_in_unique_items = slot_val.canSocketInUniqueItems and true or nil,
								can_socket_in_jewellery = slot_val.canSocketInJewellery and true or nil,
								can_socket_in_corrupted_sanctified = slot_val.canSocketInCorruptedSanctified and true or nil,
								stat_order = copy_flat_array(slot_val.statOrder),
							}
						end
					end

					type_tags["rune"] = true
					mods_out[#mods_out + 1] = {
						id = tostring(rune_id),
						name = tostring(rune_id),
						category = category,
						mod_type = detected_type or "Rune",
						lines = all_lines,
						slots = slots_obj,
						mod_tags = sorted_true_keys(type_tags),
						coverage_lines = cov_lines,
					}
				end
			else
				for _, mod_id in ipairs(sorted_keys(tbl)) do
					local m = tbl[mod_id]
					local lines = json_array()
					for i = 1, #m do
						if type(m[i]) == "string" and m[i] ~= "" then
							lines[#lines + 1] = m[i]
						end
					end
					local cov_lines = #lines == 1 and json_array({ check_mod_line_coverage(lines[1], true) })
						or check_multiline_mod_coverage(lines, true)

					local affix = (type(m.affix) == "string" and m.affix ~= "") and m.affix or nil
					mods_out[#mods_out + 1] = {
						id = tostring(mod_id),
						name = affix or tostring(mod_id),
						category = category,
						mod_type = string_or_nil(m.type),
						affix = affix,
						group = string_or_nil(m.group),
						level = finite_or_nil(m.level),
						node_type = finite_or_nil(m.nodeType),
						unscalable = m.unscalable and true or nil,
						tags = copy_flat_array(m.tags),
						lines = lines,
						mod_tags = copy_flat_array(m.modTags),
						weight_key = copy_flat_array(m.weightKey),
						weight_val = copy_flat_array(m.weightVal),
						stat_order = copy_flat_array(m.statOrder),
						coverage_lines = cov_lines,
					}
				end
			end
		end
	end

	return mods_out
end

local function dump_config_options()
	local cfg = LoadModule("Modules/ConfigOptions")
	local out = json_array()
	local current_section = "General"
	local seen_vars = {}

	local config_opt_fields = {
		{ "default_state", "defaultState" }, { "default_placeholder_state", "defaultPlaceholderState" },
		{ "if_cond", "ifCond" }, { "if_enemy_cond", "ifEnemyCond" }, { "if_flag", "ifFlag" },
		{ "if_mod", "ifMod" }, { "if_skill", "ifSkill" }, { "if_skill_data", "ifSkillData" },
		{ "if_skill_type", "ifSkillType" }, { "if_skill_flag", "ifSkillFlag" },
		{ "if_option", "ifOption" }, { "if_mult", "ifMult" }, { "if_enemy_mult", "ifEnemyMult" },
		{ "if_minion_cond", "ifMinionCond" }, { "if_stat", "ifStat" },
		{ "imply_cond", "implyCond" }, { "imply_cond_list", "implyCondList" },
	}
	for idx, entry in ipairs(cfg or {}) do
		if entry.section then
			current_section = tostring(entry.section)
		elseif entry.var then
			local var = tostring(entry.var)
			seen_vars[var] = (seen_vars[var] or 0) + 1

			local list_out = nil
			if type(entry.list) == "table" then
				list_out = json_array()
				for _, item in ipairs(entry.list) do
					if type(item) == "table" then
						list_out[#list_out + 1] = {
							val = sanitize_value(item.val),
							label = StripEscapes(tostring(item.label or "")),
						}
					end
				end
			end

			local raw_label = tostring(entry.label or "")
			local row = {
				index = idx,
				occurrence = seen_vars[var],
				section = current_section,
				var = var,
				type = string_or_nil(entry.type),
				label = raw_label,
				clean_label = StripEscapes(raw_label),
				default_index = finite_or_nil(entry.defaultIndex),
				list = list_out,
				tooltip = type(entry.tooltip) == "string" and StripEscapes(entry.tooltip) or nil,
				include_transfigured = entry.includeTransfigured and true or nil,
				hide_if_invalid = entry.hideIfInvalid and true or nil,
				legacy = entry.legacy and true or nil,
			}
			for _, pair in ipairs(config_opt_fields) do row[pair[1]] = sanitize_value(entry[pair[2]]) end
			out[#out + 1] = row
		end
	end

	return out
end

local function dump_tree_metadata_and_coverage(tree)
	local asc_name_to_internal = {}
	local classes_out = json_array()

	for _, class_id in ipairs(sorted_numeric_keys(tree.classes or {})) do
		local cls = tree.classes[class_id]
		local ascs_out = json_array()
		for _, asc_idx in ipairs(sorted_numeric_keys(cls.classes or {})) do
			if asc_idx > 0 then
				local asc = cls.classes[asc_idx]
				if asc and asc.name and asc.name ~= "None" then
					local internal_id = asc.internalId or asc.id or asc.name
					asc_name_to_internal[asc.name] = tostring(internal_id)
					ascs_out[#ascs_out + 1] = {
						ascend_class_id = asc_idx,
						internal_id = tostring(internal_id),
						start_node_id = asc.startNodeId,
					}
				end
			end
		end
		classes_out[#classes_out + 1] = {
			name = tostring(cls.name or ""),
			integer_id = cls.integerId or class_id,
			start_node_id = cls.startNodeId,
			ascendancies = ascs_out,
		}
	end

	local passive_coverage = json_object()
	for _, node_id in ipairs(sorted_numeric_keys(tree.nodes or {})) do
		local node = tree.nodes[node_id]
		local entry = dump_cov.extract_node_mod_coverage(node)

		if node.isSwitchable and type(node.options) == "table" then
			local overrides = json_object()
			for _, opt_key in ipairs(sorted_keys(node.options)) do
				local scope_key = asc_name_to_internal[opt_key] or tostring(opt_key)
				overrides[scope_key] = dump_cov.extract_node_mod_coverage(node.options[opt_key])
			end
			entry.overrides = overrides
		end

		if node.isMultipleChoiceVariant and type(node.options) == "table" then
			local variants = json_object()
			for _, opt_key in ipairs(sorted_keys(node.options)) do
				local opt = node.options[opt_key]
				local eff_id = tostring(opt.effectId or opt_key)
				variants[eff_id] = { name = tostring(opt.name or ""), lines = dump_cov.extract_node_mod_coverage(opt).lines }
			end
			entry.variants = variants
		end

		passive_coverage[tostring(node_id)] = entry
	end

	return {
		classes = classes_out,
		passive_coverage = passive_coverage,
	}
end

local mod_cache_entries = 0
for _ in pairs(modLib.parseModCache) do mod_cache_entries = mod_cache_entries + 1 end

local tree = main.tree[latestTreeVersion]
local gems_out, skills_out = dump_gems_and_skills()

local payload = {
	meta = {
		tree_version = latestTreeVersion,
		pob2_version = pob2_common.pob2_version_string(),
		luajit_version = jit.version,
		mod_cache_entries = mod_cache_entries,
	},
	renamed_bases = sanitize_value(data.renamedBases) or json_object(),
	gems = gems_out,
	skills = skills_out,
	uniques = dump_uniques(),
	bases = dump_bases(),
	mods = dump_mods(),
	quest_rewards = dump_quests.dump_quest_rewards(tree, data.worldAreas, check_mod_line_coverage),
	config_options = dump_config_options(),
	inventory_slots = dump_areas.dump_inventory_slots(data.buildFileInventorySlotMap),
	world_areas = dump_areas.dump_world_areas(data.worldAreas),
	tree = dump_tree_metadata_and_coverage(tree),
}

if output_path then
	local f, open_err = io.open(output_path, "wb")
	if not f then
		stderr:write("[dump_gamedata] failed to open output path ", tostring(output_path), ": ", tostring(open_err), "\n")
		stderr:flush()
		os.exit(4)
	end
	dump_fast.write_json(payload, f)
	f:close()
else
	dump_fast.write_json(payload, stdout)
	stdout:write("\n")
	stdout:flush()
end
