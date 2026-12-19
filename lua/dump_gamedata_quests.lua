local M = {}

local QUEST_PASSIVE_META = {
	QuestFlagRewardPassiveCroneDropUsed = {
		act = 1,
		area_ids = { "G1_2" },
		info = "Beira (Head of the Winter Wolf)",
	},
	QuestFlagRewardPassiveSpiritDraught1Used = {
		act = 1,
		area_ids = { "G1_12" },
		info = "King in the Mists (Gembloom Skull)",
	},
	QuestFlagRewardPassiveManorGargoyleUsed = {
		act = 1,
		area_ids = { "G1_15" },
		info = "Candlemass (Candlemass' Essence)",
	},
	QuestFlagRewardPassiveMedallion = {
		act = 2,
		area_ids = { "G2_6" },
		info = "Medallion (Clan Relics)",
	},
	QuestFlagRewardPassiveLogbookQuestRune2Used_ = {
		act = 2,
		area_ids = { "ExpeditionSubArea_Kalguur_Act2" },
		info = "Vorana's Boon",
	},
	QuestFlagRewardPassiveKinarhaShrineActivated = {
		act = 2,
		area_ids = { "G2_9_2" },
		info = "Sisters of Garukhan Shrine",
	},
	QuestFlagRewardPassiveSnakeLadyPotion_ = {
		act = 3,
		area_ids = { "G3_4" },
		info = "Venom Draught",
	},
	QuestFlagRewardPassiveLogbookQuestRune3Used = {
		act = 3,
		area_ids = { "ExpeditionSubArea_Kalguur_Act3" },
		info = "Uhtred's Boon",
	},
	QuestFlagRewardPassiveSoulCoreConsumableUsed = {
		act = 3,
		area_ids = { "G3_6_1" },
		info = "Blackjaw (The Flame Core)",
	},
	QuestFlagRewardPassiveSpiritDraught2Used = {
		act = 3,
		area_ids = { "G3_7" },
		info = "Ignagduk (Gemrot Skull)",
	},
	QuestFlagRewardPassiveGemcrustSkullUsed = {
		act = 3,
		area_ids = { "Conquerors_Picts_Village", "Conquerors_Picts_Village2" },
		info = "Lythara (Gemcrust Skull)",
	},
	QuestFlagRewardPassiveNavaliCorpseActivated = {
		act = 4,
		area_ids = { "G4_4_1" },
		info = "Silent Hall (Eye of Hinekora)",
	},
	QuestFlagRewardPassiveJusticeScaleActive = {
		act = 4,
		area_ids = { "G4_5_1" },
		info = "Goddess of Justice",
	},
	QuestFlagRewardPassiveTattoo1_ = {
		act = 4,
		area_ids = { "G4_4_2" },
		info = "Tawhoa's Test (Tattoo of Tawhoa)",
	},
	QuestFlagRewardPassiveTattoo2 = {
		act = 4,
		area_ids = { "G4_4_2" },
		info = "Tasalio's Test (Tattoo of Tasalio)",
	},
	QuestFlagRewardPassiveTattoo3 = {
		act = 4,
		area_ids = { "G4_4_2" },
		info = "Ngamahu's Test (Tattoo of Ngamahu)",
	},
	QuestFlagRewardPassiveAct4Totem = {
		act = 4,
		area_ids = { "G4_11_1a", "G4_11_1b", "G4_11_2" },
		info = "Karui Totem (Karui Lesson)",
	},
	QuestFlagRewardPassiveLogbookQuestRune4Used__ = {
		act = 4,
		area_ids = { "ExpeditionSubArea_Kalguur_Act4" },
		info = "Medved's Boon",
	},
	["QuestFlagRewardPassiveWaterWheelVial-TitansHeadUsed"] = {
		act = 5,
		area_ids = { "G5_3_1" },
		info = "Mysterious Vial",
	},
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
	if opt_name ~= "" and opt_name ~= node_name then
		if stat_text ~= "" then
			return opt_name .. ": " .. stat_text
		end
		return opt_name
	end
	if stat_text ~= "" then
		return stat_text
	end
	return opt_name
end

function M.dump_quest_rewards(tree, world_areas, check_mod_line_coverage, strip_pob_colors, sorted_numeric_keys, array_mt)
	local function json_array(t)
		return setmetatable(t or {}, array_mt)
	end

	local out = json_array()
	local acts = load_build_acts()
	local next_index = 0

	for act = 1, #acts - 1 do
		local prev_pts = (acts[act] and acts[act].questPoints) or 0
		local next_pts = (acts[act + 1] and acts[act + 1].questPoints) or prev_pts
		local delta = next_pts - prev_pts
		local lvl = acts[act + 1] and acts[act + 1].level or nil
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
				area_level = lvl,
				passive_node_id = nil,
				passive_string_id = nil,
				coverage_lines = json_array(),
			}
		end
	end

	local quest_nodes = {}
	for _, node_id in ipairs(sorted_numeric_keys((tree and tree.nodes) or {})) do
		local node = tree.nodes[node_id]
		if type(node) == "table" and node.isFreeAllocate and type(node.stringId) == "string" and node.stringId:match("^QuestFlagRewardPassive") then
			local meta = QUEST_PASSIVE_META[node.stringId]
			local act = (meta and meta.act) or 6
			local area_ids = (meta and meta.area_ids) or {}
			local primary_area = area_ids[1] and world_areas and world_areas[area_ids[1]] or nil
			local area_name = (primary_area and (primary_area.baseName or primary_area.name))
				or tostring(node.dn or node.name or node.stringId)
			local area_level = primary_area and type(primary_area.level) == "number" and primary_area.level or nil
			quest_nodes[#quest_nodes + 1] = {
				node_id = node_id,
				node = node,
				meta = meta,
				act = act,
				area_ids = area_ids,
				area_name = tostring(area_name),
				area_level = area_level,
			}
		end
	end

	table.sort(quest_nodes, function(a, b)
		if a.act ~= b.act then
			return a.act < b.act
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
		local function add_cov(line)
			local stripped = strip_pob_colors(tostring(line)):gsub("^%s+", ""):gsub("%s+$", "")
			if stripped ~= "" then
				local cov = check_mod_line_coverage(stripped, false)
				if cov then
					cov_lines[#cov_lines + 1] = cov
				end
			end
		end

		local options_arr = json_array()
		local variant_options_arr = json_array()
		local stat_str = nil

		if node.isMultipleChoiceVariant and type(node.options) == "table" and #node.options > 0 then
			for _, opt in ipairs(node.options) do
				local opt_name = tostring(opt.name or opt.dn or "")
				local opt_stats = json_array()
				for _, line in ipairs(opt.sd or opt.stats or {}) do
					local clean = strip_pob_colors(tostring(line)):gsub("^%s+", ""):gsub("%s+$", "")
					if clean ~= "" then
						opt_stats[#opt_stats + 1] = clean
						add_cov(clean)
					end
				end
				local label = format_variant_option_label(node_name, opt_name, opt_stats)
				options_arr[#options_arr + 1] = label
				variant_options_arr[#variant_options_arr + 1] = {
					effect_id = opt.effectId,
					name = opt_name,
					label = label,
					stats = opt_stats,
				}
			end
		else
			local lines = {}
			for _, line in ipairs(node.sd or node.stats or {}) do
				local clean = strip_pob_colors(tostring(line)):gsub("^%s+", ""):gsub("%s+$", "")
				if clean ~= "" then
					lines[#lines + 1] = clean
					add_cov(clean)
				end
			end
			if #lines > 0 then
				stat_str = table.concat(lines, "\n")
			end
		end

		local area_ids_out = json_array()
		for _, aid in ipairs(item.area_ids) do
			area_ids_out[#area_ids_out + 1] = aid
		end

		out[#out + 1] = {
			id = tostring(node.stringId),
			index = next_index,
			act = item.act,
			description = "Act " .. tostring(item.act),
			area = item.area_name,
			area_ids = area_ids_out,
			info = (item.meta and item.meta.info) or node_name,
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
