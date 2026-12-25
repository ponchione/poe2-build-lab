local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(script_dir .. "pob2_common.lua")
local json_array = pob2_common.json_array

local M = {}

local QUEST_PASSIVE_META = {
	QuestFlagRewardPassiveCroneDropUsed = { act = 1, area_ids = { "G1_2" }, info = "Beira (Head of the Winter Wolf)" },
	QuestFlagRewardPassiveSpiritDraught1Used = { act = 1, area_ids = { "G1_12" }, info = "King in the Mists (Gembloom Skull)" },
	QuestFlagRewardPassiveManorGargoyleUsed = { act = 1, area_ids = { "G1_15" }, info = "Candlemass (Candlemass' Essence)" },
	QuestFlagRewardPassiveMedallion = { act = 2, area_ids = { "G2_6" }, info = "Medallion (Clan Relics)" },
	QuestFlagRewardPassiveKinarhaShrineActivated = { act = 2, area_ids = { "G2_9_2" }, info = "Sisters of Garukhan Shrine" },
	QuestFlagRewardPassiveSnakeLadyPotion_ = { act = 3, area_ids = { "G3_4" }, info = "Venom Draught" },
	QuestFlagRewardPassiveSoulCoreConsumableUsed = { act = 3, area_ids = { "G3_6_1" }, info = "Blackjaw (The Flame Core)" },
	QuestFlagRewardPassiveSpiritDraught2Used = { act = 3, area_ids = { "G3_7" }, info = "Ignagduk (Gemrot Skull)" },
	QuestFlagRewardPassiveNavaliCorpseActivated = { act = 4, area_ids = { "G4_4_1" }, info = "Silent Hall (Eye of Hinekora)" },
	QuestFlagRewardPassiveJusticeScaleActive = { act = 4, area_ids = { "G4_5_1" }, info = "Goddess of Justice" },
	QuestFlagRewardPassiveTattoo1_ = { act = 4, area_ids = { "G4_4_2" }, info = "Tawhoa's Test (Tattoo of Tawhoa)" },
	QuestFlagRewardPassiveTattoo2 = { act = 4, area_ids = { "G4_4_2" }, info = "Tasalio's Test (Tattoo of Tasalio)" },
	QuestFlagRewardPassiveTattoo3 = { act = 4, area_ids = { "G4_4_2" }, info = "Ngamahu's Test (Tattoo of Ngamahu)" },
	QuestFlagRewardPassiveAct4Totem = { act = 4, area_ids = { "G4_11_1a", "G4_11_1b", "G4_11_2" }, info = "Karui Totem (Karui Lesson)" },
	["QuestFlagRewardPassiveWaterWheelVial-TitansHeadUsed"] = { act = 5, area_ids = { "G5_3_1" }, info = "Mysterious Vial" },
	QuestFlagRewardPassiveGemcrustSkullUsed = { act = 5, area_ids = { "G5_8_2" }, info = "Heart of the Blight (Gemcrust Skull)" },
	QuestFlagRewardPassiveLogbookQuestRune2Used_ = { act = 7, area_ids = {}, area = "Expedition remnants", info = "Vorana's Boon" },
	QuestFlagRewardPassiveLogbookQuestRune3Used = { act = 7, area_ids = {}, area = "Expedition remnants", info = "Uhtred's Boon" },
	QuestFlagRewardPassiveLogbookQuestRune4Used__ = { act = 7, area_ids = {}, area = "Expedition remnants", info = "Medved's Boon" },
}

local function load_build_acts()
	local f = io.open("Modules/Build.lua", "rb")
	if not f then
		error("unable to open Modules/Build.lua to read self.acts", 2)
	end
	local src = f:read("*a")
	f:close()
	local block = src:match("self%.acts%s*=%s*(%b{})")
	if not block then
		error("failed to locate self.acts table in Modules/Build.lua", 2)
	end
	local chunk, err = loadstring("return " .. block)
	if not chunk then
		error("failed to parse self.acts from Modules/Build.lua: " .. tostring(err), 2)
	end
	setfenv(chunk, {})
	local acts = chunk()
	if type(acts) ~= "table" or #acts < 2 then
		error("Modules/Build.lua self.acts table is empty or invalid", 2)
	end
	return acts
end

local function format_variant_option_label(node_name, opt_name, stats_list)
	local stat_text = table.concat(stats_list, "; ")
	if stat_text == "" then return opt_name end
	if opt_name == "" or opt_name == node_name then return stat_text end
	return opt_name .. ": " .. stat_text
end

function M.dump_quest_rewards(tree, world_areas, check_mod_line_coverage)
	local out = json_array()
	local acts = load_build_acts()
	local next_index = 0

	for act = 1, #acts - 1 do
		local prev_pts = acts[act].questPoints or 0
		local delta = (acts[act + 1].questPoints or prev_pts) - prev_pts
		if delta > 0 then
			next_index = next_index + 1
			out[#out + 1] = {
				id = string.format("quest_act%d_weapon_set_points", act),
				index = next_index,
				act = act,
				description = "Act " .. tostring(act),
				area = "Act " .. tostring(act) .. " Campaign",
				area_ids = json_array(),
				info = "Campaign Weapon Set Skill Books",
				stat = string.format("+%d Weapon Set Passive Skill Points", delta),
				options = json_array(),
				variant_options = json_array(),
				quest_points = delta,
				area_level = acts[act + 1].level,
				coverage_lines = json_array(),
			}
		end
	end

	local quest_nodes = {}
	for _, node_id in ipairs(pob2_common.sorted_numeric_keys(tree.nodes)) do
		local node = tree.nodes[node_id]
		if node.isFreeAllocate and node.stringId and node.stringId:match("^QuestFlagRewardPassive") then
			local meta = QUEST_PASSIVE_META[node.stringId] or { act = 6, area_ids = {} }
			local primary_area = world_areas[meta.area_ids[1]]
			local area_name = meta.area or (primary_area and (primary_area.baseName or primary_area.name))
				or tostring(node.dn or node.name or node.stringId)
			local area_level = primary_area and type(primary_area.level) == "number" and primary_area.level or nil
			quest_nodes[#quest_nodes + 1] = {
				node_id = node_id,
				node = node,
				meta = meta,
				area_name = tostring(area_name),
				area_level = area_level,
			}
		end
	end

	table.sort(quest_nodes, function(a, b)
		if a.meta.act ~= b.meta.act then
			return a.meta.act < b.meta.act
		end
		local la = a.area_level or 999
		local lb = b.area_level or 999
		if la ~= lb then
			return la < lb
		end
		return a.node_id < b.node_id
	end)

	for _, item in ipairs(quest_nodes) do
		next_index = next_index + 1
		local node = item.node
		local node_name = tostring(node.dn or node.name or item.node_id)
		local cov_lines = json_array()
		local function collect_clean_stats(raw_lines, dst)
			for _, line in ipairs(raw_lines or {}) do
				local clean = StripEscapes(tostring(line)):gsub("^%s+", ""):gsub("%s+$", "")
				if clean ~= "" then
					dst[#dst + 1] = clean
					cov_lines[#cov_lines + 1] = check_mod_line_coverage(clean, false)
				end
			end
			return dst
		end

		local options_arr, variant_options_arr, stat_str = json_array(), json_array(), nil
		if node.isMultipleChoiceVariant and type(node.options) == "table" and #node.options > 0 then
			for _, opt in ipairs(node.options) do
				local opt_name = tostring(opt.name or opt.dn or "")
				local opt_stats = collect_clean_stats(opt.sd or opt.stats, json_array())
				local label = format_variant_option_label(node_name, opt_name, opt_stats)
				options_arr[#options_arr + 1] = label
				variant_options_arr[#variant_options_arr + 1] = {
					effect_id = opt.effectId, name = opt_name, label = label, stats = opt_stats,
				}
			end
		else
			local lines = collect_clean_stats(node.sd or node.stats, {})
			if #lines > 0 then stat_str = table.concat(lines, "\n") end
		end

		out[#out + 1] = {
			id = tostring(node.stringId),
			index = next_index,
			act = item.meta.act,
			description = item.meta.act == 7 and "Endgame" or "Act " .. tostring(item.meta.act),
			area = item.area_name,
			area_ids = json_array(item.meta.area_ids),
			info = item.meta.info or node_name,
			stat = stat_str,
			options = options_arr,
			variant_options = variant_options_arr,
			quest_points = 0,
			area_level = item.area_level,
			passive_node_id = item.node_id,
			passive_string_id = tostring(node.stringId),
			coverage_lines = cov_lines,
		}
	end

	return out
end

return M
