-- lua/dump_gamedata.lua
-- One-shot headless PathOfBuilding-PoE2 gamedata dumper for `poe2lab ingest` (§6.9).
-- Runs inside `.runtime/bin/luajit` with CWD = `vendor/PathOfBuilding-PoE2/src`,
-- matching `lua/pob2_worker.lua`'s runtime environment without modifying `vendor/`.
--
-- Usage:
--   luajit /abs/path/to/lua/dump_gamedata.lua [output_json_path]
-- When `output_json_path` is omitted, writes JSON to stdout.

local stdout = io.stdout
local stderr = io.stderr
local output_path = arg and arg[1] or nil

-- Route all PoB2 startup/runtime prints to stderr so stdout stays pure JSON.
_G.print = function(...)
	local n = select("#", ...)
	local parts = {}
	for i = 1, n do
		parts[i] = tostring((select(i, ...)))
	end
	stderr:write(table.concat(parts, "\t"), "\n")
	stderr:flush()
end

-- Boot unmodified HeadlessWrapper.lua.
dofile("HeadlessWrapper.lua")

-- Abort loudly on any startup error recorded in promptMsg.
if __mainObject__ and __mainObject__.promptMsg then
	stderr:write("[dump_gamedata] PoB2 startup promptMsg: ", tostring(__mainObject__.promptMsg), "\n")
	stderr:flush()
	os.exit(2)
end

-- Never allow PoB2 devMode to touch files inside vendor/.
if main then
	main.disableDevAutoSave = true
	main.saveNewModCache = false
end

-- Disable stubbed Inflate/Deflate so no silent compression fallback can occur.
_G.Inflate = function()
	error("Inflate is disabled in dump_gamedata.lua", 2)
end
_G.Deflate = function()
	error("Deflate is disabled in dump_gamedata.lua", 2)
end

local dkjson = require("dkjson")

local OBJECT_MT = { __jsontype = "object" }
local ARRAY_MT = { __jsontype = "array" }

local function json_object(t)
	return setmetatable(t or {}, OBJECT_MT)
end

local function json_array(t)
	return setmetatable(t or {}, ARRAY_MT)
end

local function sorted_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then
		return keys
	end
	for k in pairs(tbl) do
		keys[#keys + 1] = k
	end
	table.sort(keys, function(a, b)
		if type(a) == type(b) then
			return a < b
		end
		return tostring(a) < tostring(b)
	end)
	return keys
end

local function sorted_numeric_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then
		return keys
	end
	for k in pairs(tbl) do
		if type(k) == "number" then
			keys[#keys + 1] = k
		end
	end
	table.sort(keys)
	return keys
end

local function strip_pob_colors(s)
	if type(s) ~= "string" then
		return ""
	end
	if StripEscapes then
		return StripEscapes(s)
	end
	return (s:gsub("%^x%x%x%x%x%x%x", ""):gsub("%^%d", ""))
end

local function is_finite_number(v)
	return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

-- Safely convert arbitrary PoB2 Lua tables into JSON-serializable values,
-- stripping functions/userdata/cycles and enforcing deterministic key types.
local function sanitize_value(v, depth, seen)
	depth = depth or 0
	if depth > 10 then
		return nil
	end
	local tv = type(v)
	if tv == "nil" or tv == "boolean" or tv == "string" then
		return v
	elseif tv == "number" then
		if is_finite_number(v) then
			return v
		end
		return nil
	elseif tv ~= "table" then
		return nil
	end

	seen = seen or {}
	if seen[v] then
		return nil
	end
	seen[v] = true

	-- Detect pure 1..N array vs object.
	local max_idx = 0
	local count = 0
	local all_int_keys = true
	for k in pairs(v) do
		count = count + 1
		if type(k) == "number" and k >= 1 and math.floor(k) == k then
			if k > max_idx then
				max_idx = k
			end
		else
			all_int_keys = false
		end
	end

	local out
	if count == 0 then
		out = json_object()
	elseif all_int_keys and max_idx == count then
		out = json_array()
		for i = 1, count do
			local sv = sanitize_value(v[i], depth + 1, seen)
			if sv ~= nil then
				out[#out + 1] = sv
			end
		end
	else
		out = json_object()
		for _, k in ipairs(sorted_keys(v)) do
			local sv = sanitize_value(v[k], depth + 1, seen)
			if sv ~= nil then
				out[tostring(k)] = sv
			end
		end
	end

	seen[v] = nil
	return out
end

local function pob2_version_string()
	local num = (launch and launch.versionNumber) or "?"
	local branch = launch and launch.versionBranch
	if branch and branch ~= "" then
		return tostring(num) .. " " .. tostring(branch)
	end
	return tostring(num)
end

-- Build reverse map for SkillType enum values (deterministic: prefer shortest/alphabetical name).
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
end

local function decode_skill_type_set(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	local names = {}
	for k, v in pairs(tbl) do
		if v then
			local name = skill_type_names[k] or tostring(k)
			names[#names + 1] = name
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

-- ---------------------------------------------------------------------------
-- 1. Gems & Standalone Skills (with Q8 stat coverage)
-- ---------------------------------------------------------------------------

local describe_stats = data and data.describeStats
local skill_stat_map = (data and data.skillStatMap) or {}

local function extract_granted_effect_details(ge, gem_for_display)
	local levels = ge.levels or {}
	local levels_count = #levels
	local default_lvl = (gem_for_display and gem_for_display.naturalMaxLevel) or levels_count
	if default_lvl > levels_count and levels_count > 0 then
		default_lvl = levels_count
	end
	if default_lvl < 1 then
		default_lvl = 1
	end

	local display_instance = {
		level = default_lvl,
		quality = 0,
		gemData = gem_for_display,
	}
	local has_quality_stats = type(ge.qualityStats) == "table" and #ge.qualityStats > 0
	local q20_instance = has_quality_stats
			and {
				level = default_lvl,
				quality = 20,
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

			local function is_stat_mapped(stat_name)
				if not stat_name then
					return false
				end
				if local_map and rawget(local_map, stat_name) ~= nil then
					return true
				end
				return skill_stat_map[stat_name] ~= nil
			end

			local ok_stats, stats = pcall(
				calcLib.buildSkillInstanceStats,
				display_instance,
				ge,
				stat_set,
				false
			)
			if ok_stats and type(stats) == "table" then
				local ok_desc, descriptions, line_map = pcall(
					describe_stats,
					stats,
					stat_set.statDescriptionScope
				)
				if ok_desc and type(descriptions) == "table" then
					line_map = line_map or {}
					for _, line in ipairs(descriptions) do
						local line_str = tostring(line)
						described_lines[#described_lines + 1] = line_str
						seen_lines[line_str] = true
						local stat_name = line_map[line]
						if stat_name then
							seen_stats[stat_name] = true
						end
						local mapped = is_stat_mapped(stat_name)
						coverage_lines[#coverage_lines + 1] = {
							line = line_str,
							status = mapped and "full" or "none",
							stat = stat_name and tostring(stat_name) or nil,
							stat_set = set_label,
						}
					end
				else
					describe_error = tostring(descriptions)
				end
			else
				describe_error = tostring(stats)
			end

			-- M6: Also evaluate `ge.qualityStats` at Q20 so endgame gems with unmapped
			-- quality stats never falsely report `full` coverage.
			if q20_instance then
				local ok_q20_stats, q20_stats = pcall(
					calcLib.buildSkillInstanceStats,
					q20_instance,
					ge,
					stat_set,
					false
				)
				if ok_q20_stats and type(q20_stats) == "table" then
					local ok_q20_desc, q20_descriptions, q20_line_map = pcall(
						describe_stats,
						q20_stats,
						stat_set.statDescriptionScope
					)
					if ok_q20_desc and type(q20_descriptions) == "table" then
						q20_line_map = q20_line_map or {}
						for _, line in ipairs(q20_descriptions) do
							local line_str = tostring(line)
							local stat_name = q20_line_map[line]
							local is_new = (stat_name and not seen_stats[stat_name])
								or (not stat_name and not seen_lines[line_str])
							if is_new then
								if stat_name then
									seen_stats[stat_name] = true
								end
								if not seen_lines[line_str] then
									seen_lines[line_str] = true
									described_lines[#described_lines + 1] = line_str
								end
								local mapped = is_stat_mapped(stat_name)
								coverage_lines[#coverage_lines + 1] = {
									line = line_str,
									status = mapped and "full" or "none",
									stat = stat_name and tostring(stat_name) or nil,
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

	local function summarize_level(lvl_tbl)
		if type(lvl_tbl) ~= "table" then
			return nil
		end
		local out = json_object()
		for _, k in ipairs(sorted_keys(lvl_tbl)) do
			if type(k) == "string" then
				local sv = sanitize_value(lvl_tbl[k], 0)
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
		levels_count = levels_count,
		default_level = default_lvl,
		level_1 = summarize_level(levels[1]),
		level_max = summarize_level(levels[default_lvl]),
		color = ge.color,
		cast_time = is_finite_number(ge.castTime) and ge.castTime or nil,
		description = ge.description and tostring(ge.description) or nil,
		from_item = not not ge.fromItem,
		gem_family = gem_family,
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

	-- Sort gems deterministically by gameId.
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
		if gem.grantedEffectId then
			gem_granted_ids[gem.grantedEffectId] = true
		end

		local additional_ids = json_array()
		local idx = 1
		while gem["additionalGrantedEffectId" .. idx] do
			additional_ids[#additional_ids + 1] = tostring(gem["additionalGrantedEffectId" .. idx])
			idx = idx + 1
		end

		-- C6: Collect all granted effects from `gem.grantedEffectList` (matching
		-- `lua/pob2_worker.lua:collect_gem_coverage`) so multi-effect gems aggregate
		-- all stat_sets, coverage_lines, descriptions, and per-effect compatibility info.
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

		local primary_info = nil
		local is_support = not not (ge and ge.support)
		local all_stat_sets = json_array()
		local all_coverage_lines = json_array()
		local granted_effects_out = json_array()
		local active_skill_type_lists = {}
		local active_minion_type_lists = {}
		local descriptions_seen = {}
		local primary_desc = nil
		local additional_descriptions = json_array()

		for _, eff in ipairs(effects) do
			local info = extract_granted_effect_details(eff, gem)
			if eff == ge then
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
				if eff == ge and primary_desc == nil then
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
			granted_effects_out[#granted_effects_out + 1] = {
				id = info.id,
				name = info.name,
				is_support = info.is_support,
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
			id = tostring(gem.gameId or pob_id),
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

	-- Standalone skills in data.skills not directly linked as a gem's primary grantedEffectId.
	local skills_out = json_array()
	for _, skill_id in ipairs(sorted_keys(data.skills or {})) do
		if not gem_granted_ids[skill_id] then
			local ge = data.skills[skill_id]
			local ge_info = extract_granted_effect_details(ge, nil)
			skills_out[#skills_out + 1] = {
				id = tostring(skill_id),
				name = tostring(ge.name or skill_id),
				is_support = not not ge.support,
				from_item = ge_info.from_item,
				color = ge_info.color,
				cast_time = ge_info.cast_time,
				description = ge_info.description,
				gem_family = ge_info.gem_family,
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

-- ---------------------------------------------------------------------------
-- 2. Uniques (enriched via already-loaded main.uniqueDB.list)
-- ---------------------------------------------------------------------------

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
	-- Match upstream legacy markers such as "Pre 0.4.0", "Spirit (Pre 0.2.0)", "Cold (Pre 0.2.1 )",
	-- bare patch versions ("0.2.0", "0.3.0", "0.5.0"), and PoB2's QoL test variant.
	-- Never match item mod names like Mageblood's "Legacy of Amethyst" or "Enduring Legacy".
	if label:find("Pre%s+%d+%.%d+") then
		return true
	end
	if label:match("^%d+%.%d+[%d%.%a]*$") then
		return true
	end
	if label:find("QoL Test Variant", 1, true) then
		return true
	end
	return false
end

local function should_include_unique_mod_line(item, ml)
	if ml.disabled then
		return false
	end
	if item.versionList and ml.versionList then
		if not item.selectedVersion or not ml.versionList[item.selectedVersion] then
			return false
		end
	end
	if item.baseList and ml.baseVariantList then
		if not item.selectedBase or not ml.baseVariantList[item.selectedBase] then
			return false
		end
	end
	if not ml.variantList then
		return true
	end
	if type(item.variantList) ~= "table" or #item.variantList == 0 then
		return not item.CheckModLineVariant or item:CheckModLineVariant(ml)
	end
	-- H11: Preserve all non-legacy multi-option variants (e.g. Prism of Belief, Against the
	-- Darkness, Split Personality, Voices, Rite of Passage, Guiding Palm, Morior Invictus)
	-- while excluding Pre-patch / legacy version lines.
	local has_any_non_legacy = false
	for idx = 1, #item.variantList do
		if not is_legacy_variant_label(item.variantList[idx]) then
			has_any_non_legacy = true
			if ml.variantList[idx] then
				return true
			end
		end
	end
	if not has_any_non_legacy then
		return not item.CheckModLineVariant or item:CheckModLineVariant(ml)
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
				if should_include_unique_mod_line(item, ml) then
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

local function dump_uniques()
	-- Reuse already-parsed Item objects from main.uniqueDB.list (populated during boot).
	local unique_db = (main and main.uniqueDB and main.uniqueDB.list) or {}

	local uniques_out = json_array()
	local seen_ids = {}

	for _, category in ipairs(sorted_keys(data.uniques or {})) do
		local list = data.uniques[category]
		if type(list) == "table" then
			for idx, raw in ipairs(list) do
				local line1, line2 = raw:match("^([^\r\n]+)[\r\n]+([^\r\n]+)")
				local item = (line1 and line2) and unique_db[line1 .. ", " .. line2] or nil
				if not item then
					-- Fallback for uniques with Variant/tag directives on line 2 or special characters.
					item = new("Item"):Item(raw, "UNIQUE", true)
				end
				local full_name = (item and item.name) or (category .. ":" .. tostring(idx))
				local title = (item and item.title) or full_name
				-- Guarantee uniqueness of id even if upstream ever adds a duplicate.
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

				uniques_out[#uniques_out + 1] = {
					id = tostring(unique_id),
					name = tostring(title),
					full_name = tostring(full_name),
					base_name = item and item.baseName and tostring(item.baseName) or nil,
					item_type = item and item.type and tostring(item.type) or nil,
					category = tostring(category),
					league = item and item.league and tostring(item.league) or nil,
					variants = variants,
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

-- ---------------------------------------------------------------------------
-- 3. Mod parsing helper (uses ModCache first; memoizes ranged templates)
-- ---------------------------------------------------------------------------

local function classify_mod_parse(list, extra)
	if not list or #list == 0 then
		return "none", extra and tostring(extra) or nil
	elseif extra then
		return "partial", tostring(extra)
	else
		return "full", nil
	end
end

local mod_template_memo = {}

local function check_mod_line_coverage(line, allow_range_memo)
	if type(line) ~= "string" or line == "" then
		return nil
	end
	local ranged = itemLib and itemLib.applyRange and itemLib.applyRange(line, 0.5) or line
	local cached = modLib and modLib.parseModCache and modLib.parseModCache[ranged]
	if cached then
		local status, extra = classify_mod_parse(cached[1], cached[2])
		return { line = line, status = status, extra = extra }
	end

	if allow_range_memo then
		local key = (line:gsub("%(%-?[%d%.]+%-%-?[%d%.]+%)", "10"))
		local hit = mod_template_memo[key]
		if hit then
			return { line = line, status = hit.status, extra = hit.extra }
		end
		local list, extra = modLib.parseMod(ranged)
		local status, extra_str = classify_mod_parse(list, extra)
		mod_template_memo[key] = { status = status, extra = extra_str }
		return { line = line, status = status, extra = extra_str }
	else
		local list, extra = modLib.parseMod(ranged)
		local status, extra_str = classify_mod_parse(list, extra)
		return { line = line, status = status, extra = extra_str }
	end
end

-- ---------------------------------------------------------------------------
-- 4. Bases (data.itemBases + Data/Bases/traptool.lua)
-- ---------------------------------------------------------------------------

local function dump_bases()
	local merged = {}
	for id, base in pairs(data.itemBases or {}) do
		merged[id] = base
	end

	-- Also load Data/Bases/traptool.lua (present in vendor/Data/Bases but not yet in Data.lua itemTypes).
	local ok_trap, trap_loader = pcall(LoadModule, "Data/Bases/traptool")
	if ok_trap and type(trap_loader) == "function" then
		local trap_bases = {}
		trap_loader(trap_bases)
		for id, base in pairs(trap_bases) do
			if not merged[id] then
				base.id = id
				base.implicitLines = {}
				for line in (base.implicit or ""):gmatch("[^\n]+") do
					base.implicitLines[#base.implicitLines + 1] = line
				end
				merged[id] = base
			end
		end
	end

	local bases_out = json_array()
	for _, id in ipairs(sorted_keys(merged)) do
		local b = merged[id]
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

-- ---------------------------------------------------------------------------
-- 5. Item Mods (Item, Charm, Flask, Jewel, Runes, Corruption, Desecrated, Exclusive, IncursionLimb)
-- ---------------------------------------------------------------------------

local MOD_CATEGORIES = {
	"Item",
	"Charm",
	"Flask",
	"Jewel",
	"Runes",
	"Corruption",
	"Desecrated",
	"Exclusive",
	"IncursionLimb",
}

local function dump_mods()
	local mods_out = json_array()

	for _, category in ipairs(MOD_CATEGORIES) do
		local tbl = data.itemMods and data.itemMods[category]
		if type(tbl) == "table" then
			if category == "Runes" then
				for _, rune_id in ipairs(sorted_keys(tbl)) do
					local rune = tbl[rune_id]
					local slots_obj = json_object()
					local all_lines = json_array()
					local cov_lines = json_array()
					local seen_cov = {}

					for _, slot_key in ipairs(sorted_keys(rune)) do
						local slot_val = rune[slot_key]
						if type(slot_val) == "table" then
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
							slots_obj[tostring(slot_key)] = {
								lines = slot_lines,
								type = slot_val.type and tostring(slot_val.type) or "Rune",
								level_req = is_finite_number(slot_val.levelReq) and slot_val.levelReq or nil,
								local_mod = slot_val.localMod,
								stat_order = copy_flat_array(slot_val.statOrder),
							}
						end
					end

					mods_out[#mods_out + 1] = {
						id = tostring(rune_id),
						name = tostring(rune_id),
						category = category,
						mod_type = "Rune",
						lines = all_lines,
						slots = slots_obj,
						mod_tags = json_array({ "rune" }),
						coverage_lines = cov_lines,
					}
				end
			else
				local use_range_memo = (category == "Item" or category == "Exclusive")
				for _, mod_id in ipairs(sorted_keys(tbl)) do
					local m = tbl[mod_id]
					local lines = json_array()
					local cov_lines = json_array()
					for i = 1, #m do
						if type(m[i]) == "string" and m[i] ~= "" then
							local line_str = m[i]
							lines[#lines + 1] = line_str
							local cov = check_mod_line_coverage(line_str, use_range_memo)
							if cov then
								cov_lines[#cov_lines + 1] = cov
							end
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

-- ---------------------------------------------------------------------------
-- 6. Quest Rewards, Config Options, Inventory Slots
-- ---------------------------------------------------------------------------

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
				default_index = is_finite_number(entry.defaultIndex) and entry.defaultIndex or nil,
				list = list_out,
				tooltip = type(entry.tooltip) == "string" and strip_pob_colors(entry.tooltip) or nil,
				if_cond = sanitize_value(entry.ifCond),
				if_enemy_cond = sanitize_value(entry.ifEnemyCond),
				if_flag = sanitize_value(entry.ifFlag),
				if_mod = sanitize_value(entry.ifMod),
				if_skill_data = sanitize_value(entry.ifSkillData),
				if_skill_type = sanitize_value(entry.ifSkillType),
				if_option = sanitize_value(entry.ifOption),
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

-- ---------------------------------------------------------------------------
-- 7. Passive Tree Coverage & PoB2 Class Metadata
-- ---------------------------------------------------------------------------

local function extract_node_mod_coverage(node)
	local lines = json_array()
	local inspected_mods = false
	local any_none = false
	local any_partial = false
	local is_attribute = not not (node and rawget(node, "isAttribute"))
	if node and node.sd and node.mods then
		inspected_mods = true
		local i = 1
		local n = #node.sd
		while i <= n do
			local m = node.mods[i]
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
				-- Match F1's lua/pob2_worker.lua passive coverage rules (H8):
				-- - nil or empty mod list (`#m.list == 0`) is unparsed ("none"), fixing 167
				--   zero-mod `m.extra` lines (e.g. node 31288 Impale Magnitude) while keeping
				--   generic attribute placeholders (`+5 to any Attribute`) aligned with their
				--   allocated runtime Str/Dex/Int options.
				-- - non-empty `m.list` with `m.extra` is "partial" (PassiveTree.lua:535 drops
				--   `m.extra` lines; Pass 1 and synergy both treat "partial" as unverified).
				if not m.list or (#m.list == 0 and not (is_attribute and not m.extra)) then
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
	-- Derive unknown/extra from actual parsed mods when inspected, falling back to rawget
	-- so metatable __index never leaks base flags onto clean overrides like Witch 64046
	-- (Entropy) or Druid 5777 (Natural Essence) (H8).
	local has_unknown = any_none or (not inspected_mods and not not (node and rawget(node, "unknown")))
	local has_extra = any_partial or (not inspected_mods and not not (node and rawget(node, "extra")))
	return {
		unknown = has_unknown,
		extra = has_extra,
		lines = lines,
	}
end

local function dump_tree_metadata_and_coverage()
	local tree = main and main.tree and main.tree[latestTreeVersion]
	if not tree then
		error("main.tree[" .. tostring(latestTreeVersion) .. "] is not loaded", 2)
	end

	-- Map ascendancy display name -> internalId (e.g. "Abyssal Lich" -> "Witch3b").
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
						id = tostring(asc.id or asc.name),
						internal_id = tostring(internal_id),
						name = tostring(asc.name),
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
				vcov.name = tostring(opt.name or "")
				variants[eff_id] = vcov
			end
			entry.variants = variants
		end

		passive_coverage[tostring(node_id)] = entry
	end

	return {
		tree_version = tostring(latestTreeVersion),
		classes = classes_out,
		passive_coverage = passive_coverage,
	}
end

-- ---------------------------------------------------------------------------
-- Assemble and write JSON dump
-- ---------------------------------------------------------------------------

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

local encoded, enc_err = dkjson.encode(payload)
if not encoded then
	stderr:write("[dump_gamedata] dkjson.encode failed: ", tostring(enc_err), "\n")
	stderr:flush()
	os.exit(3)
end

if output_path then
	local f, open_err = io.open(output_path, "wb")
	if not f then
		stderr:write("[dump_gamedata] failed to open output path ", tostring(output_path), ": ", tostring(open_err), "\n")
		stderr:flush()
		os.exit(4)
	end
	f:write(encoded)
	f:close()
else
	stdout:write(encoded, "\n")
	stdout:flush()
end
