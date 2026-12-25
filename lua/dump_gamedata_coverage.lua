local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(script_dir .. "pob2_common.lua")

local json_array = pob2_common.json_array

local M = {}

function M.classify_mod_parse(mods, extra)
	if not mods or (extra and #mods == 0) then
		return "none", extra and tostring(extra) or nil
	elseif extra then
		return "partial", tostring(extra)
	end
	return "full", nil
end

function M.make_stat_describer_inspector()
	local scope_cache = {}
	local resolved_scope_names = {}

	local function get_scope(scope_name)
		if scope_cache[scope_name] ~= nil then return scope_cache[scope_name] or nil end
		local path = "Data/StatDescriptions/Specific_Skill_Stat_Descriptions/" .. scope_name:gsub("^specific_skill_stat_descriptions/", "")
		local f = io.open(path .. ".lua", "rb")
		if f then f:close() else path = path:gsub("Specific_Skill_Stat_Descriptions/", "", 1) end
		local ok, scope = pcall(LoadModule, path)
		if not ok or type(scope) ~= "table" then
			scope_cache[scope_name] = false
			return nil
		end
		local parent = scope.parent and get_scope(scope.parent)
		scope.scopeList = { scope, unpack(parent and parent.scopeList or {}) }
		scope_cache[scope_name] = scope
		return scope
	end

	local function find_descriptor_stats(scope_name, stat_name)
		local root = get_scope(scope_name)
		for _, sc in ipairs(root and root.scopeList or {}) do
			local idx = sc[stat_name]
			if idx and sc[idx] and sc[idx].stats then return sc[idx].stats end
		end
		return nil
	end

	local function is_nonzero_stat(v)
		if type(v) == "number" then
			return v ~= 0
		elseif type(v) == "table" then
			return (v.min or 0) ~= 0 or (v.max or 0) ~= 0
		end
		return false
	end

	return function(stats, scope_name, quality, local_map)
		local eff_scope = resolved_scope_names[scope_name] or scope_name
		local ok, descriptions, line_map = pcall(data.describeStats, stats, eff_scope, quality)
		if not ok and eff_scope == scope_name then
			local lower_scope = scope_name:lower()
			if lower_scope ~= scope_name then
				local ok2, desc2, map2 = pcall(data.describeStats, stats, lower_scope, quality)
				if ok2 then
					resolved_scope_names[scope_name] = lower_scope
					eff_scope = lower_scope
					ok, descriptions, line_map = ok2, desc2, map2
				end
			end
		end
		if not ok or type(descriptions) ~= "table" then
			return false, tostring(descriptions)
		end

		line_map = line_map or {}
		local function is_mapped(st)
			return st ~= nil and ((local_map and rawget(local_map, st) ~= nil) or data.skillStatMap[st] ~= nil)
		end

		local entries = {}
		for _, line in ipairs(descriptions) do
			local line_str = tostring(line)
			local rep_stat = line_map[line]
			local status
			local active_stats = nil
			if rep_stat then
				local desc_stats = find_descriptor_stats(eff_scope, rep_stat)
				if desc_stats and #desc_stats > 1 then
					local total_active = 0
					local mapped_active = 0
					active_stats = {}
					for _, st in ipairs(desc_stats) do
						if is_nonzero_stat(stats[st]) then
							total_active = total_active + 1
							active_stats[#active_stats + 1] = st
							if is_mapped(st) then
								mapped_active = mapped_active + 1
							end
						end
					end
					if total_active > 0 then
						if mapped_active == total_active then
							status = "full"
						elseif mapped_active == 0 then
							status = "none"
						else
							status = "partial"
						end
					end
				end
			end
			if not status then
				status = is_mapped(rep_stat) and "full" or "none"
			end
			entries[#entries + 1] = {
				line = line_str,
				status = status,
				stat = rep_stat and tostring(rep_stat) or nil,
				active_stats = active_stats,
			}
		end
		return true, entries
	end
end

function M.make_mod_coverage_checker()
	local mod_template_memo = {}
	local mod_ranged_memo = {}
	local function parse_ranged_line(ranged)
		local hit = mod_ranged_memo[ranged]
		if hit then return hit.status, hit.extra end
		local cached = modLib.parseModCache[ranged]
		local list, extra
		if cached then list, extra = cached[1], cached[2] else list, extra = modLib.parseMod(ranged) end
		local status, extra_str = M.classify_mod_parse(list, extra)
		mod_ranged_memo[ranged] = { status = status, extra = extra_str }
		return status, extra_str
	end

	local function build_range_memo_key(clean)
		local key = clean:gsub("%(%-?%d+%.%d+%-%-?%d+%.%d+%)", "1.5")
		key = key:gsub("%(%-%d+%-%-%d+%)", "-10")
		key = key:gsub("%(%-%d+%-%d+%)", "-10")
		key = key:gsub("%(%d+%-%d+%)", "10")
		return key
	end

	local function should_retry_upper_range(clean, ranged)
		return ranged ~= clean
			and (ranged:find("%f[%d]0%f[%D]") ~= nil or clean:find("%.", 1, true) ~= nil or clean:find("%(%-", 1, true) ~= nil)
	end

	local function check_mod_line_coverage(line, allow_range_memo)
		local clean = line:gsub("{[^}]*}", "")
		local has_range = clean:find("(", 1, true) ~= nil
		local memo_key = (allow_range_memo and has_range) and build_range_memo_key(clean) or nil
		if memo_key then
			local hit = mod_template_memo[memo_key]
			if hit then return { line = line, status = hit.status, extra = hit.extra } end
		end
		local ranged = has_range and itemLib.applyRange(clean, 0.5) or clean
		local exact_hit = not memo_key and mod_ranged_memo[ranged] or nil
		if exact_hit then return { line = line, status = exact_hit.status, extra = exact_hit.extra } end
		local status, extra_str = parse_ranged_line(ranged)
		if status ~= "full" and has_range and should_retry_upper_range(clean, ranged) then
			local ranged_hi = itemLib.applyRange(clean, 1)
			if ranged_hi ~= ranged then
				local st2, ex2 = parse_ranged_line(ranged_hi)
				if st2 == "full" or (status == "none" and st2 == "partial") then
					status, extra_str = st2, ex2
				end
			end
		end
		local entry = { status = status, extra = extra_str }
		if memo_key then mod_template_memo[memo_key] = entry end
		mod_ranged_memo[ranged] = entry
		return { line = line, status = status, extra = extra_str }
	end

	local function check_multiline_mod_coverage(lines, allow_range_memo)
		local out, i = json_array(), 1
		while i <= #lines do
			local cov, next_i = check_mod_line_coverage(lines[i], allow_range_memo), i + 1
			local combined = lines[i]
			for j = i + 1, cov.status ~= "full" and math.min(#lines, i + 2) or i do
				combined = combined .. " " .. lines[j]
				local combined_cov = check_mod_line_coverage(combined, true)
				if combined_cov.status == "full" then
					cov, next_i = combined_cov, j + 1
					break
				end
			end
			out[#out + 1] = cov
			i = next_i
		end
		return out
	end

	return check_mod_line_coverage, check_multiline_mod_coverage
end

function M.extract_node_mod_coverage(node)
	local lines, granted_skill_ids = json_array(), json_array()
	local any_none, any_partial = false, false
	local inspected_mods = pob2_common.iter_node_mod_lines(node, function(full_line, m)
		local status, extra = M.classify_mod_parse(m.list, m.extra)
		any_none, any_partial = any_none or status == "none", any_partial or status == "partial"
		lines[#lines + 1] = { line = full_line, status = status, extra = extra }
		for _, parsed in ipairs(m.list or {}) do
			if parsed.name == "ExtraSkill" and type(parsed.value) == "table" and parsed.value.skillId then
				granted_skill_ids[#granted_skill_ids + 1] = tostring(parsed.value.skillId)
			end
		end
	end)
	return {
		unknown = any_none or (not inspected_mods and not not rawget(node, "unknown")),
		extra = any_partial or (not inspected_mods and not not rawget(node, "extra")),
		no_radius = not not rawget(node, "noRadius"),
		contain_jewel_socket = not not rawget(node, "containJewelSocket"),
		lines = lines,
		granted_skill_ids = granted_skill_ids,
	}
end

return M
