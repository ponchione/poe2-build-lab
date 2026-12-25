local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(script_dir .. "pob2_common.lua")
local json_array, sorted_keys = pob2_common.json_array, pob2_common.sorted_keys

local M = {}

local function to_sorted_string_array(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	local seen = {}
	for _, v in ipairs(tbl) do
		local s = tostring(v)
		if s ~= "" and not seen[s] then
			seen[s] = true
			out[#out + 1] = s
		end
	end
	table.sort(out)
	return out
end

function M.dump_inventory_slots(slot_map)
	local out = json_array()
	for _, slot_name in ipairs(sorted_keys(slot_map)) do
		local entry = slot_map[slot_name]
		out[#out + 1] = {
			slot_name = tostring(slot_name),
			id = tostring(entry.id or ""),
			slot_x = entry.slot_x or 0,
		}
	end
	return out
end

function M.dump_world_areas(world_areas)
	local out = json_array()
	for _, area_id in ipairs(sorted_keys(world_areas)) do
		local area = world_areas[area_id]
		if type(area) == "table" then
			local base_name = type(area.baseName) == "string" and area.baseName or ""
			local full_name = type(area.name) == "string" and area.name or ""
			local name = base_name ~= "" and base_name or full_name
			if name == "" then
				name = tostring(area_id)
			end
			out[#out + 1] = {
				id = tostring(area_id),
				name = name,
				display_name = full_name ~= "" and full_name or name,
				act = type(area.act) == "number" and area.act or 0,
				level = type(area.level) == "number" and area.level or 0,
				is_map = area.isMap == true,
				is_hideout = area.isHideout == true,
				description = type(area.description) == "string" and area.description ~= "" and area.description or nil,
				tags = to_sorted_string_array(area.tags),
				boss_varieties = to_sorted_string_array(area.bossVarieties),
			}
		end
	end
	return out
end

return M
