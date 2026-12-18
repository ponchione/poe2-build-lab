local stdout = io.stdout
local stderr = io.stderr
local output_path = arg and arg[1] or nil

_G.print = function(...)
	local n = select("#", ...)
	local parts = {}
	for i = 1, n do
		parts[i] = tostring((select(i, ...)))
	end
	stderr:write(table.concat(parts, "\t"), "\n")
	stderr:flush()
end

local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local dump_fast = dofile(script_dir .. "dump_gamedata_fast.lua")
local dump_cov = dofile(script_dir .. "dump_gamedata_coverage.lua")
dump_fast.bootstrap_lean_pob2(stderr)

local OBJECT_MT = { __jsontype = "object" }
local ARRAY_MT = { __jsontype = "array" }
local sorted_keys = dump_fast.sorted_keys
local sorted_numeric_keys = dump_fast.sorted_numeric_keys
local strip_pob_colors = dump_fast.strip_pob_colors
local is_finite_number = dump_fast.is_finite_number

local function json_object(t)
	return setmetatable(t or {}, OBJECT_MT)
end

local function json_array(t)
	return setmetatable(t or {}, ARRAY_MT)
end

local function sanitize_value(v, depth, seen)
	return dump_fast.sanitize_value(v, depth, seen, OBJECT_MT, ARRAY_MT)
end

local function pob2_version_string()
	local num = (launch and launch.versionNumber) or "?"
	local branch = launch and launch.versionBranch
	if branch and branch ~= "" then
		return tostring(num) .. " " .. tostring(branch)
	end
	return tostring(num)
end

local CANONICAL_SKILL_TYPES = {
	[7] = "Hit",
	[10] = "ShieldSkill",
	[21] = "Strike",
	[32] = "TriggersOtherSkill",
	[33] = "TriggeredByTrap",
}

local skill_type_names = {}
if type(SkillType) == "table" then
	for _, k in ipairs(sorted_keys(SkillType)) do
		local val = SkillType[k]
		if type(val) == "number" then
			local prev = skill_type_names[val]
			if not prev or #k < #prev or (#k == #prev and k < prev) then
				skill_type_names[val] = k
			end
		end
	end
	for val, canonical in pairs(CANONICAL_SKILL_TYPES) do
		if SkillType[canonical] == val then
			skill_type_names[val] = canonical
		end
	end
end

local function decode_skill_type_set(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	local names = {}
	for k, v in pairs(tbl) do
		if v then
			names[#names + 1] = skill_type_names[k] or tostring(k)
		end
	end
	table.sort(names)
	for i = 1, #names do
		out[i] = names[i]
	end
	return out
end

local function decode_skill_type_list(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	for i = 1, #tbl do
		local v = tbl[i]
		out[#out + 1] = skill_type_names[v] or tostring(v)
	end
	return out
end

local function sorted_true_keys(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	local list = {}
	for k, v in pairs(tbl) do
		if v then
			list[#list + 1] = tostring(k)
		end
	end
	table.sort(list)
	for i = 1, #list do
		out[i] = list[i]
	end
	return out
end

local function copy_flat_array(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	for i = 1, #tbl do
		local v = tbl[i]
		local tv = type(v)
		if tv == "string" or tv == "boolean" or is_finite_number(v) then
			out[#out + 1] = v
		end
	end
	return out
end

local describe_stats = data and data.describeStats
local skill_stat_map = (data and data.skillStatMap) or {}
local describe_with_cov = dump_cov.make_stat_describer_inspector(describe_stats, skill_stat_map)
local check_mod_line_coverage, check_multiline_mod_coverage = dump_cov.make_mod_coverage_checker()

local function extract_granted_effect_details(ge, gem_for_display)
	local levels = ge.levels or {}
	local level_keys = sorted_numeric_keys(levels)
	local levels_count = #level_keys
	local min_lvl = level_keys[1] or 1
	local max_lvl = level_keys[levels_count] or min_lvl
	local default_lvl
	if gem_for_display and gem_for_display.naturalMaxLevel then
		default_lvl = gem_for_display.naturalMaxLevel
	elseif levels[20] then
		default_lvl = 20
	else
		default_lvl = max_lvl
	end
	if not levels[default_lvl] and levels_count > 0 then
		local best = min_lvl
		for i = 1, levels_count do
			if level_keys[i] <= default_lvl then
				best = level_keys[i]
			end
		end
		default_lvl = best
	end
	if default_lvl < 1 then
		default_lvl = 1
	end

	local lvl_tbl = levels[default_lvl]
	local actor_level = (lvl_tbl and is_finite_number(lvl_tbl.levelRequirement) and lvl_tbl.levelRequirement) or 80

	local display_instance = {
		level = default_lvl,
		quality = 0,
		actorLevel = actor_level,
		gemData = gem_for_display,
	}
	local has_quality_stats = type(ge.qualityStats) == "table" and #ge.qualityStats > 0
	local q20_instance = has_quality_stats
			and {
				level = default_lvl,
				quality = 20,
				actorLevel = actor_level,
				gemData = gem_for_display,
			}
		or nil

	local stat_sets_out = json_array()
	local coverage_lines = json_array()

	for _, stat_set in ipairs(ge.statSets or {}) do
		local stats_arr = json_array()
		for _, st in ipairs(stat_set.stats or {}) do
			stats_arr[#stats_arr + 1] = tostring(st)
		end

		local const_stats_arr = json_array()
		for _, pair in ipairs(stat_set.constantStats or {}) do
			if type(pair) == "table" and pair[1] ~= nil then
				const_stats_arr[#const_stats_arr + 1] = json_array({
					tostring(pair[1]),
					is_finite_number(pair[2]) and pair[2] or tostring(pair[2]),
				})
			end
		end

		local described_lines = json_array()
		local describe_error = nil
		local set_label = (stat_set.label and stat_set.label ~= "" and tostring(stat_set.label))
			or (ge.name and tostring(ge.name))
			or (ge.id and tostring(ge.id))
			or ""

		if describe_stats and stat_set.statDescriptionScope then
			local local_map = stat_set.statMap
			local seen_stats = {}
			local seen_lines = {}

			local ok_stats, stats = pcall(
				calcLib.buildSkillInstanceStats,
				display_instance,
				ge,
				stat_set,
				false
			)
			if ok_stats and type(stats) == "table" then
				local ok_desc, entries = describe_with_cov(stats, stat_set.statDescriptionScope, false, local_map)
				if ok_desc and type(entries) == "table" then
					for _, e in ipairs(entries) do
						described_lines[#described_lines + 1] = e.line
						seen_lines[e.line] = true
						if e.stat then
							seen_stats[e.stat] = true
						end
						if e.active_stats then
							for _, ast in ipairs(e.active_stats) do
								seen_stats[ast] = true
							end
						end
						coverage_lines[#coverage_lines + 1] = {
							line = e.line,
							status = e.status,
							stat = e.stat,
							stat_set = set_label,
						}
					end
				else
					describe_error = tostring(entries)
				end
			else
				describe_error = tostring(stats)
			end

			if q20_instance then
				local ok_q20_stats, q20_stats = pcall(
					calcLib.buildSkillInstanceStats,
					q20_instance,
					ge,
					stat_set,
					false
				)
				if ok_q20_stats and type(q20_stats) == "table" then
					local ok_q20_desc, q20_entries = describe_with_cov(
						q20_stats,
						stat_set.statDescriptionScope,
						true,
						local_map
					)
					if ok_q20_desc and type(q20_entries) == "table" then
						for _, e in ipairs(q20_entries) do
							local is_new = false
							if e.active_stats and #e.active_stats > 0 then
								for _, ast in ipairs(e.active_stats) do
									if not seen_stats[ast] then
										is_new = true
										break
									end
								end
							elseif e.stat then
								is_new = not seen_stats[e.stat]
							else
								is_new = not seen_lines[e.line]
							end
							if is_new then
								if e.stat then
									seen_stats[e.stat] = true
								end
								if e.active_stats then
									for _, ast in ipairs(e.active_stats) do
										seen_stats[ast] = true
									end
								end
								if not seen_lines[e.line] then
									seen_lines[e.line] = true
									described_lines[#described_lines + 1] = e.line
								end
								coverage_lines[#coverage_lines + 1] = {
									line = e.line,
									status = e.status,
									stat = e.stat,
									stat_set = set_label,
								}
							end
						end
					end
				end
			end
		end

		stat_sets_out[#stat_sets_out + 1] = {
			granted_effect_id = ge.id and tostring(ge.id) or nil,
			label = set_label,
			stat_description_scope = stat_set.statDescriptionScope and tostring(stat_set.statDescriptionScope) or nil,
			base_flags = sorted_true_keys(stat_set.baseFlags),
			stats = stats_arr,
			constant_stats = const_stats_arr,
			described_lines = described_lines,
			describe_error = describe_error,
		}
	end

	local function summarize_level(tbl)
		if type(tbl) ~= "table" then
			return nil
		end
		local out = json_object()
		for _, k in ipairs(sorted_keys(tbl)) do
			if type(k) == "string" then
				local sv = sanitize_value(tbl[k], 0)
				if sv ~= nil then
					out[k] = sv
				end
			end
		end
		return out
	end

	local gem_family = json_array()
	if type(ge.gemFamily) == "table" then
		for _, f in ipairs(ge.gemFamily) do
			gem_family[#gem_family + 1] = tostring(f)
		end
	elseif type(ge.gemFamily) == "string" then
		gem_family[#gem_family + 1] = ge.gemFamily
	end

	return {
		id = ge.id and tostring(ge.id) or nil,
		name = ge.name and tostring(ge.name) or nil,
		is_support = not not ge.support,
		is_lineage = not not ge.isLineage,
		levels_count = levels_count,
		default_level = default_lvl,
		level_1 = summarize_level(levels[min_lvl]),
		level_max = summarize_level(levels[default_lvl]),
		color = ge.color,
		cast_time = is_finite_number(ge.castTime) and ge.castTime or nil,
		description = ge.description and tostring(ge.description) or nil,
		from_item = not not ge.fromItem,
		from_tree = not not ge.fromTree,
		unique_triggered = not not ge.uniqueTriggered,
		hidden = not not ge.hidden,
		legacy = not not ge.legacy,
		gem_family = gem_family,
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

		local effects = {}
		local seen_effects = {}
		local function add_effect(eff)
			if type(eff) == "table" then
				local key = eff.id or eff
				if not seen_effects[key] then
					seen_effects[key] = true
					effects[#effects + 1] = eff
				end
			end
		end
		if type(gem.grantedEffectList) == "table" then
			for _, eff in ipairs(gem.grantedEffectList) do
				add_effect(eff)
			end
		end
		add_effect(ge)

		local is_support = not not (ge and ge.support)
		local primary_eff = ge
		if not is_support and type(gem.grantedEffectList) == "table" then
			local first_eff = gem.grantedEffectList[1]
			if type(first_eff) == "table" and not first_eff.support then
				primary_eff = first_eff
			end
		end

		local primary_info = nil
		local is_lineage = not not (ge and ge.isLineage)
		local all_stat_sets = json_array()
		local all_coverage_lines = json_array()
		local granted_effects_out = json_array()
		local active_skill_type_lists = {}
		local active_minion_type_lists = {}
		local weapon_type_lists = {}
		local minion_lists = {}
		local descriptions_seen = {}
		local primary_desc = nil
		local additional_descriptions = json_array()

		for _, eff in ipairs(effects) do
			local info = extract_granted_effect_details(eff, gem)
			if info.is_lineage then
				is_lineage = true
			end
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
				if eff == primary_eff and primary_desc == nil then
					primary_desc = info.description
				elseif primary_desc == nil then
					primary_desc = info.description
				else
					additional_descriptions[#additional_descriptions + 1] = info.description
				end
			end
			if not is_support and not info.is_support then
				active_skill_type_lists[#active_skill_type_lists + 1] = info.skill_types
				active_minion_type_lists[#active_minion_type_lists + 1] = info.minion_skill_types
			end
			if #info.weapon_types > 0 then
				weapon_type_lists[#weapon_type_lists + 1] = info.weapon_types
			end
			if #info.minion_list > 0 then
				minion_lists[#minion_lists + 1] = info.minion_list
			end
			granted_effects_out[#granted_effects_out + 1] = {
				id = info.id,
				name = info.name,
				is_support = info.is_support,
				is_lineage = info.is_lineage,
				cast_time = info.cast_time,
				description = info.description,
				levels_count = info.levels_count,
				default_level = info.default_level,
				level_1 = info.level_1,
				level_max = info.level_max,
				skill_types = info.skill_types,
				minion_skill_types = info.minion_skill_types,
				require_skill_types = info.require_skill_types,
				exclude_skill_types = info.exclude_skill_types,
				add_skill_types = info.add_skill_types,
				ignore_minion_types = info.ignore_minion_types,
				support_gems_only = info.support_gems_only,
				cannot_be_supported = info.cannot_be_supported,
				is_trigger = info.is_trigger,
			}
		end

		if not primary_info and ge then
			primary_info = extract_granted_effect_details(ge, gem)
		end

		local skill_types_out
		local minion_skill_types_out
		if not is_support and #active_skill_type_lists > 0 then
			skill_types_out = merge_sorted_string_arrays(active_skill_type_lists)
			minion_skill_types_out = merge_sorted_string_arrays(active_minion_type_lists)
		else
			skill_types_out = primary_info and primary_info.skill_types or json_array()
			minion_skill_types_out = primary_info and primary_info.minion_skill_types or json_array()
		end

		gems_out[#gems_out + 1] = {
			id = gem_id,
			pob_id = tostring(pob_id),
			variant_id = gem.variantId and tostring(gem.variantId) or nil,
			granted_effect_id = gem.grantedEffectId and tostring(gem.grantedEffectId) or nil,
			additional_granted_effect_ids = additional_ids,
			name = tostring(gem.name or ""),
			base_type_name = gem.baseTypeName and tostring(gem.baseTypeName) or nil,
			gem_type = gem.gemType and tostring(gem.gemType) or nil,
			gem_family = gem.gemFamily and tostring(gem.gemFamily) or nil,
			tier = is_finite_number(gem.Tier) and gem.Tier or nil,
			is_support = is_support,
			is_lineage = is_lineage,
			weapon_requirements = gem.weaponRequirements and tostring(gem.weaponRequirements) or nil,
			weapon_types = merge_sorted_string_arrays(weapon_type_lists),
			minion_list = merge_sorted_string_arrays(minion_lists),
			from_tree = not not (primary_info and primary_info.from_tree),
			unique_triggered = not not (primary_info and primary_info.unique_triggered),
			hidden = not not (primary_info and primary_info.hidden),
			legacy = not not (primary_info and primary_info.legacy),
			support_context = primary_info and primary_info.support_context or nil,
			quality_stats = primary_info and primary_info.quality_stats or nil,
			alt_quality_stats = primary_info and primary_info.alt_quality_stats or nil,
			req_str = gem.reqStr or 0,
			req_dex = gem.reqDex or 0,
			req_int = gem.reqInt or 0,
			natural_max_level = gem.naturalMaxLevel or 1,
			tag_string = gem.tagString and tostring(gem.tagString) or "",
			tags = sorted_true_keys(gem.tags),
			color = primary_info and primary_info.color or nil,
			cast_time = primary_info and primary_info.cast_time or nil,
			description = primary_desc,
			additional_descriptions = additional_descriptions,
			skill_types = skill_types_out,
			minion_skill_types = minion_skill_types_out,
			require_skill_types = primary_info and primary_info.require_skill_types or json_array(),
			exclude_skill_types = primary_info and primary_info.exclude_skill_types or json_array(),
			add_skill_types = primary_info and primary_info.add_skill_types or json_array(),
			ignore_minion_types = not not (primary_info and primary_info.ignore_minion_types),
			support_gems_only = not not (primary_info and primary_info.support_gems_only),
			cannot_be_supported = not not (primary_info and primary_info.cannot_be_supported),
			is_trigger = not not (primary_info and primary_info.is_trigger),
			granted_effects = granted_effects_out,
			levels_count = primary_info and primary_info.levels_count or 0,
			default_level = primary_info and primary_info.default_level or 1,
			level_1 = primary_info and primary_info.level_1 or nil,
			level_max = primary_info and primary_info.level_max or nil,
			stat_sets = all_stat_sets,
			coverage_lines = all_coverage_lines,
		}
	end

	local skills_out = json_array()
	for _, skill_id in ipairs(sorted_keys(data.skills or {})) do
		if not gem_granted_ids[skill_id] then
			local ge = data.skills[skill_id]
			local ge_info = extract_granted_effect_details(ge, nil)
			skills_out[#skills_out + 1] = {
				id = tostring(skill_id),
				name = tostring(ge.name or skill_id),
				is_support = not not ge.support,
				is_lineage = ge_info.is_lineage,
				parent_gem_id = additional_parent_gem[skill_id],
				from_item = ge_info.from_item,
				from_tree = ge_info.from_tree,
				unique_triggered = ge_info.unique_triggered,
				hidden = ge_info.hidden,
				legacy = ge_info.legacy,
				color = ge_info.color,
				cast_time = ge_info.cast_time,
				description = ge_info.description,
				gem_family = ge_info.gem_family,
				weapon_types = ge_info.weapon_types,
				minion_list = ge_info.minion_list,
				support_context = ge_info.support_context,
				quality_stats = ge_info.quality_stats,
				alt_quality_stats = ge_info.alt_quality_stats,
				skill_types = ge_info.skill_types,
				minion_skill_types = ge_info.minion_skill_types,
				require_skill_types = ge_info.require_skill_types,
				exclude_skill_types = ge_info.exclude_skill_types,
				add_skill_types = ge_info.add_skill_types,
				ignore_minion_types = ge_info.ignore_minion_types,
				support_gems_only = ge_info.support_gems_only,
				cannot_be_supported = ge_info.cannot_be_supported,
				is_trigger = ge_info.is_trigger,
				levels_count = ge_info.levels_count,
				default_level = ge_info.default_level,
				level_1 = ge_info.level_1,
				level_max = ge_info.level_max,
				stat_sets = ge_info.stat_sets,
				coverage_lines = ge_info.coverage_lines,
			}
		end
	end

	return gems_out, skills_out
end

local ITEM_MOD_LINE_LISTS = {
	"buffModLines",
	"enchantModLines",
	"runeModLines",
	"classRequirementModLines",
	"implicitModLines",
	"explicitModLines",
}

local function is_legacy_variant_label(label)
	if type(label) ~= "string" then
		return false
	end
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
	if not non_legacy_variant_indices or #non_legacy_variant_indices == 0 then
		return not item.CheckModLineVariant or item:CheckModLineVariant(ml)
	end
	for i = 1, #non_legacy_variant_indices do
		if ml.variantList[non_legacy_variant_indices[i]] then
			return true
		end
	end
	return false
end

local function extract_item_lines_and_coverage(item)
	local buff_lines = json_array()
	local enchant_lines = json_array()
	local rune_lines = json_array()
	local implicit_lines = json_array()
	local explicit_lines = json_array()
	local coverage_lines = json_array()
	local seen_by_list = {}
	local seen_cov = {}
	local non_legacy_variant_indices = nil
	if item and type(item.variantList) == "table" and #item.variantList > 0 then
		local indices = {}
		for idx = 1, #item.variantList do
			if not is_legacy_variant_label(item.variantList[idx]) then
				indices[#indices + 1] = idx
			end
		end
		non_legacy_variant_indices = indices
	end

	local function push_unique(dst, bucket, line_text)
		local key = bucket .. "\0" .. line_text
		if not seen_by_list[key] then
			seen_by_list[key] = true
			dst[#dst + 1] = line_text
		end
	end

	for _, list_name in ipairs(ITEM_MOD_LINE_LISTS) do
		local mod_lines = item[list_name]
		if type(mod_lines) == "table" then
			for _, ml in ipairs(mod_lines) do
				if should_include_unique_mod_line(item, ml, non_legacy_variant_indices) then
					local line_text = tostring(ml.line or "")
					if line_text ~= "" then
						if list_name == "buffModLines" then
							push_unique(buff_lines, "buff", line_text)
						elseif list_name == "enchantModLines" then
							push_unique(enchant_lines, "enchant", line_text)
						elseif list_name == "runeModLines" then
							push_unique(rune_lines, "rune", line_text)
						elseif list_name == "implicitModLines" then
							push_unique(implicit_lines, "implicit", line_text)
						elseif list_name == "explicitModLines" or list_name == "classRequirementModLines" then
							push_unique(explicit_lines, "explicit", line_text)
						end
						local status
						local extra_text = nil
						if ml.extra then
							extra_text = tostring(ml.extra)
							if not ml.modList or #ml.modList == 0 then
								status = "none"
							else
								status = "partial"
							end
						else
							status = "full"
						end
						local cov_key = line_text .. "\0" .. status
						if not seen_cov[cov_key] then
							seen_cov[cov_key] = true
							coverage_lines[#coverage_lines + 1] = {
								line = line_text,
								status = status,
								extra = extra_text,
							}
						end
					end
				end
			end
		end
	end

	return buff_lines, enchant_lines, rune_lines, implicit_lines, explicit_lines, coverage_lines
end

local function dump_uniques()
	local uniques_out = json_array()
	local seen_ids = {}

	for _, category in ipairs(sorted_keys(data.uniques or {})) do
		local list = data.uniques[category]
		if type(list) == "table" then
			for idx, raw in ipairs(list) do
				local item = new("Item"):Item(raw, "UNIQUE", true)
				if item and item.base and itemLib and itemLib.addRuneforgingBaseVariants then
					itemLib.addRuneforgingBaseVariants(item)
				end
				local full_name = (item and item.name) or (category .. ":" .. tostring(idx))
				local title = (item and item.title) or full_name
				local unique_id = full_name
				if seen_ids[unique_id] then
					seen_ids[unique_id] = seen_ids[unique_id] + 1
					unique_id = full_name .. " #" .. tostring(seen_ids[unique_id])
				else
					seen_ids[unique_id] = 1
				end

				local buff_lines, enchant_lines, rune_lines, implicit_lines, explicit_lines, coverage_lines =
					extract_item_lines_and_coverage(item)

				local variants = json_array()
				if item and type(item.variantList) == "table" then
					for _, v in ipairs(item.variantList) do
						variants[#variants + 1] = tostring(v)
					end
				end

				local granted_skills = json_array()
				if item and type(item.grantedSkills) == "table" then
					for _, gs in ipairs(item.grantedSkills) do
						local sv = sanitize_value(gs, 0)
						if sv ~= nil then
							granted_skills[#granted_skills + 1] = sv
						end
					end
				end

				uniques_out[#uniques_out + 1] = {
					id = tostring(unique_id),
					name = tostring(title),
					full_name = tostring(full_name),
					base_name = item and item.baseName and tostring(item.baseName) or nil,
					item_type = item and item.type and tostring(item.type) or nil,
					category = tostring(category),
					league = item and item.league and tostring(item.league) or nil,
					source = item and item.source and tostring(item.source) or nil,
					corrupted = not not (item and item.corrupted),
					socket_limit = item and is_finite_number(item.socketLimit) and item.socketLimit or nil,
					jewel_radius_index = item and is_finite_number(item.jewelRadiusIndex) and item.jewelRadiusIndex or nil,
					variants = variants,
					base_variants = copy_flat_array(item and item.baseList),
					version_list = copy_flat_array(item and item.versionList),
					granted_skills = granted_skills,
					raw = tostring(raw),
					buff_lines = buff_lines,
					enchant_lines = enchant_lines,
					rune_lines = rune_lines,
					implicit_lines = implicit_lines,
					explicit_lines = explicit_lines,
					coverage_lines = coverage_lines,
				}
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
				local cov = check_mod_line_coverage(line_str, false)
				if cov then
					cov_lines[#cov_lines + 1] = cov
				end
			end
		end

		bases_out[#bases_out + 1] = {
			id = tostring(id),
			name = tostring(b.name or ""),
			type = tostring(b.type or ""),
			sub_type = b.subType and tostring(b.subType) or nil,
			socket_limit = is_finite_number(b.socketLimit) and b.socketLimit or nil,
			quality = is_finite_number(b.quality) and b.quality or nil,
			spirit = is_finite_number(b.spirit) and b.spirit or nil,
			charm_limit = is_finite_number(b.charmLimit) and b.charmLimit or nil,
			variant_list = copy_flat_array(b.variantList),
			granted_skills_have_no_reservation = not not b.grantedSkillsHaveNoReservation,
			hidden = not not b.hidden,
			implicit = b.implicit and tostring(b.implicit) or nil,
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

					for _, slot_key in ipairs(sorted_keys(rune)) do
						local slot_val = rune[slot_key]
						if type(slot_val) == "table" then
							local stype = slot_val.type and tostring(slot_val.type) or "Rune"
							if not detected_type then
								detected_type = stype
							end
							type_tags[stype:lower()] = true

							local slot_lines = json_array()
							for i = 1, #slot_val do
								if type(slot_val[i]) == "string" and slot_val[i] ~= "" then
									local line_str = slot_val[i]
									slot_lines[#slot_lines + 1] = line_str
									all_lines[#all_lines + 1] = slot_key .. ": " .. line_str
									if not seen_cov[line_str] then
										seen_cov[line_str] = true
										local cov = check_mod_line_coverage(line_str, false)
										if cov then
											cov_lines[#cov_lines + 1] = cov
										end
									end
								end
							end

							local bonded_lines = json_array()
							if type(slot_val.bonded) == "table" then
								for i = 1, #slot_val.bonded do
									local bl = slot_val.bonded[i]
									if type(bl) == "string" and bl ~= "" then
										bonded_lines[#bonded_lines + 1] = bl
										all_lines[#all_lines + 1] = slot_key .. " (bonded): " .. bl
										if not seen_cov[bl] then
											seen_cov[bl] = true
											local cov = check_mod_line_coverage(bl, false)
											if cov then
												cov_lines[#cov_lines + 1] = cov
											end
										end
									end
								end
							end

							slots_obj[tostring(slot_key)] = {
								lines = slot_lines,
								bonded = #bonded_lines > 0 and bonded_lines or nil,
								type = stype,
								level_req = is_finite_number(slot_val.levelReq) and slot_val.levelReq or nil,
								local_mod = slot_val.localMod,
								limit = is_finite_number(slot_val.limit) and slot_val.limit or nil,
								limit_id = slot_val.limitId and tostring(slot_val.limitId) or nil,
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
					local cov_lines = json_array()
					if #lines > 1 then
						local multi = check_multiline_mod_coverage(lines, true)
						for i = 1, #multi do
							cov_lines[i] = multi[i]
						end
					elseif #lines == 1 then
						local cov = check_mod_line_coverage(lines[1], true)
						if cov then
							cov_lines[1] = cov
						end
					end

					local affix = (type(m.affix) == "string" and m.affix ~= "") and m.affix or nil
					mods_out[#mods_out + 1] = {
						id = tostring(mod_id),
						name = affix or tostring(mod_id),
						category = category,
						mod_type = m.type and tostring(m.type) or nil,
						affix = affix,
						group = m.group and tostring(m.group) or nil,
						level = is_finite_number(m.level) and m.level or nil,
						node_type = is_finite_number(m.nodeType) and m.nodeType or nil,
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

local function dump_quest_rewards()
	local out = json_array()
	for idx, q in ipairs(data.questRewards or {}) do
		local use_config = (q.useConfig ~= false)
		local config_var = nil
		if use_config then
			config_var = "quest" .. tostring(q.Description or "") .. tostring(q.Area or "") .. tostring(q.Info or "")
		end

		local cov_lines = json_array()
		local function add_stat_coverage(str)
			for line in tostring(str):gmatch("[^\r\n]+") do
				local stripped = strip_pob_colors(line):gsub("^%s+", ""):gsub("%s+$", "")
				if stripped ~= "" then
					local cov = check_mod_line_coverage(stripped, false)
					if cov then
						cov_lines[#cov_lines + 1] = cov
					end
				end
			end
		end

		if q.Stat and use_config then
			add_stat_coverage(q.Stat)
		end
		local options_arr = json_array()
		if type(q.Options) == "table" then
			for _, opt in ipairs(q.Options) do
				local opt_str = tostring(opt)
				options_arr[#options_arr + 1] = opt_str
				add_stat_coverage(opt_str)
			end
		end

		local id = config_var
			or string.format(
				"quest_act%d_%02d_%s_%s",
				q.Act or 0,
				idx,
				tostring(q.Area or ""):gsub("%s+", ""),
				tostring(q.Info or ""):gsub("%s+", "")
			)

		out[#out + 1] = {
			id = id,
			index = idx,
			act = q.Act,
			description = tostring(q.Description or ""),
			area = tostring(q.Area or ""),
			info = tostring(q.Info or ""),
			stat = q.Stat and tostring(q.Stat) or nil,
			options = options_arr,
			quest_points = q.questPoints or 0,
			area_level = q.AreaLevel,
			use_config = use_config,
			config_var = config_var,
			coverage_lines = cov_lines,
		}
	end
	return out
end

local function dump_config_options()
	local cfg = LoadModule("Modules/ConfigOptions")
	local out = json_array()
	local current_section = "General"
	local seen_vars = {}

	for idx, entry in ipairs(cfg or {}) do
		if entry.section then
			current_section = tostring(entry.section)
		elseif entry.var then
			local var = tostring(entry.var)
			seen_vars[var] = (seen_vars[var] or 0) + 1
			local occurrence = seen_vars[var]

			local list_out = nil
			if type(entry.list) == "table" then
				list_out = json_array()
				for _, item in ipairs(entry.list) do
					if type(item) == "table" then
						list_out[#list_out + 1] = {
							val = sanitize_value(item.val),
							label = strip_pob_colors(tostring(item.label or "")),
						}
					end
				end
			end

			local raw_label = tostring(entry.label or "")
			out[#out + 1] = {
				index = idx,
				occurrence = occurrence,
				section = current_section,
				var = var,
				type = entry.type and tostring(entry.type) or nil,
				label = raw_label,
				clean_label = strip_pob_colors(raw_label),
				default_state = sanitize_value(entry.defaultState),
				default_placeholder_state = sanitize_value(entry.defaultPlaceholderState),
				default_index = is_finite_number(entry.defaultIndex) and entry.defaultIndex or nil,
				list = list_out,
				tooltip = type(entry.tooltip) == "string" and strip_pob_colors(entry.tooltip) or nil,
				if_cond = sanitize_value(entry.ifCond),
				if_enemy_cond = sanitize_value(entry.ifEnemyCond),
				if_flag = sanitize_value(entry.ifFlag),
				if_mod = sanitize_value(entry.ifMod),
				if_skill = sanitize_value(entry.ifSkill),
				if_skill_data = sanitize_value(entry.ifSkillData),
				if_skill_type = sanitize_value(entry.ifSkillType),
				if_skill_flag = sanitize_value(entry.ifSkillFlag),
				if_option = sanitize_value(entry.ifOption),
				if_mult = sanitize_value(entry.ifMult),
				if_enemy_mult = sanitize_value(entry.ifEnemyMult),
				if_minion_cond = sanitize_value(entry.ifMinionCond),
				if_stat = sanitize_value(entry.ifStat),
				imply_cond = sanitize_value(entry.implyCond),
				imply_cond_list = sanitize_value(entry.implyCondList),
				include_transfigured = entry.includeTransfigured and true or nil,
				hide_if_invalid = entry.hideIfInvalid and true or nil,
				legacy = entry.legacy and true or nil,
			}
		end
	end

	return out
end

local function dump_inventory_slots()
	local out = json_array()
	local map = data.buildFileInventorySlotMap or {}
	for _, slot_name in ipairs(sorted_keys(map)) do
		local entry = map[slot_name]
		out[#out + 1] = {
			slot_name = tostring(slot_name),
			id = tostring(entry.id or ""),
			slot_x = entry.slot_x or 0,
		}
	end
	return out
end

local function extract_node_mod_coverage(node)
	local lines = json_array()
	local inspected_mods = false
	local any_none = false
	local any_partial = false
	if node and node.sd and node.mods then
		inspected_mods = true
		local i, n = 1, #node.sd
		while i <= n do
			local m = node.mods[i]
			if m and m.isVariantName then break end
			if m and not m.combined then
				local line_parts = { tostring(node.sd[i]) }
				local j = i + 1
				while j <= n and node.mods[j] and node.mods[j].combined do
					line_parts[#line_parts + 1] = tostring(node.sd[j])
					j = j + 1
				end
				local full_line = table.concat(line_parts, " ")
				local status
				local extra = nil
				if not m.list or (m.extra and #m.list == 0) then
					status = "none"
					any_none = true
					if m.extra then
						extra = tostring(m.extra)
					end
				elseif m.extra then
					status = "partial"
					any_partial = true
					extra = tostring(m.extra)
				else
					status = "full"
				end
				lines[#lines + 1] = {
					line = full_line,
					status = status,
					extra = extra,
				}
			end
			i = i + 1
		end
	end
	local has_unknown = any_none or (not inspected_mods and not not (node and rawget(node, "unknown")))
	local has_extra = any_partial or (not inspected_mods and not not (node and rawget(node, "extra")))
	return {
		unknown = has_unknown,
		extra = has_extra,
		no_radius = not not (node and rawget(node, "noRadius")),
		contain_jewel_socket = not not (node and rawget(node, "containJewelSocket")),
		lines = lines,
	}
end

local function dump_tree_metadata_and_coverage()
	local tree = main and main.tree and main.tree[latestTreeVersion]
	if not tree then
		error("main.tree[" .. tostring(latestTreeVersion) .. "] is not loaded", 2)
	end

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
		local entry = extract_node_mod_coverage(node)

		if node.isSwitchable and type(node.options) == "table" then
			local overrides = json_object()
			for _, opt_key in ipairs(sorted_keys(node.options)) do
				local scope_key = asc_name_to_internal[opt_key] or tostring(opt_key)
				overrides[scope_key] = extract_node_mod_coverage(node.options[opt_key])
			end
			entry.overrides = overrides
		end

		if node.isMultipleChoiceVariant and type(node.options) == "table" then
			local variants = json_object()
			for _, opt_key in ipairs(sorted_keys(node.options)) do
				local opt = node.options[opt_key]
				local eff_id = tostring(opt.effectId or opt_key)
				local vcov = extract_node_mod_coverage(opt)
				variants[eff_id] = {
					name = tostring(opt.name or ""),
					lines = vcov.lines,
				}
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
if modLib and modLib.parseModCache then
	for _ in pairs(modLib.parseModCache) do
		mod_cache_entries = mod_cache_entries + 1
	end
end

local gems_out, skills_out = dump_gems_and_skills()

local payload = {
	meta = {
		tree_version = tostring(latestTreeVersion),
		pob2_version = pob2_version_string(),
		luajit_version = tostring((jit and jit.version) or _VERSION),
		mod_cache_entries = mod_cache_entries,
	},
	renamed_bases = sanitize_value(data.renamedBases) or json_object(),
	gems = gems_out,
	skills = skills_out,
	uniques = dump_uniques(),
	bases = dump_bases(),
	mods = dump_mods(),
	quest_rewards = dump_quest_rewards(),
	config_options = dump_config_options(),
	inventory_slots = dump_inventory_slots(),
	tree = dump_tree_metadata_and_coverage(),
}

if output_path then
	local f, open_err = io.open(output_path, "wb")
	if not f then
		stderr:write("[dump_gamedata] failed to open output path ", tostring(output_path), ": ", tostring(open_err), "\n")
		stderr:flush()
		os.exit(4)
	end
	dump_fast.write_json(payload, f, OBJECT_MT, ARRAY_MT)
	f:close()
else
	dump_fast.write_json(payload, stdout, OBJECT_MT, ARRAY_MT)
	stdout:write("\n")
	stdout:flush()
end
