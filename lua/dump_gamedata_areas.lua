local M = {}

local function to_sorted_string_array(tbl, array_mt)
	local out = setmetatable({}, array_mt)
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

function M.dump_inventory_slots(slot_map, sorted_keys, array_mt)
	local out = setmetatable({}, array_mt)
	local map = slot_map or {}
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

function M.dump_world_areas(world_areas, sorted_keys, array_mt)
	local out = setmetatable({}, array_mt)
	local areas = world_areas or {}
	for _, area_id in ipairs(sorted_keys(areas)) do
		local area = areas[area_id]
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
				tags = to_sorted_string_array(area.tags, array_mt),
				boss_varieties = to_sorted_string_array(area.bossVarieties, array_mt),
			}
		end
	end
	return out
end

return M
