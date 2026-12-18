local M = {}

function M.make_stat_describer_inspector(describe_stats, skill_stat_map)
	local scope_cache = {}
	local resolved_scope_names = {}

	local function get_scope(scope_name)
		local cached = scope_cache[scope_name]
		if cached ~= nil then
			return cached or nil
		end
		local normalized = scope_name:gsub("^specific_skill_stat_descriptions/", "")
		local scope = nil
		local f = io.open("Data/StatDescriptions/Specific_Skill_Stat_Descriptions/" .. normalized .. ".lua", "rb")
		if f then
			f:close()
			local ok, mod = pcall(LoadModule, "Data/StatDescriptions/Specific_Skill_Stat_Descriptions/" .. normalized)
			if ok and type(mod) == "table" then
				scope = mod
			end
		else
			local ok, mod = pcall(LoadModule, "Data/StatDescriptions/" .. normalized)
			if ok and type(mod) == "table" then
				scope = mod
			end
		end
		if not scope then
			scope_cache[scope_name] = false
			return nil
		end
		local list = { scope }
		if scope.parent then
			local parent = get_scope(scope.parent)
			if parent and parent.scopeList then
				for i = 1, #parent.scopeList do
					list[#list + 1] = parent.scopeList[i]
				end
			end
		end
		scope.scopeList = list
		scope_cache[scope_name] = scope
		return scope
	end

	local function find_descriptor_stats(scope_name, stat_name)
		local root = get_scope(scope_name)
		if not root or not root.scopeList then
			return nil
		end
		for _, sc in ipairs(root.scopeList) do
			local idx = sc[stat_name]
			if idx and sc[idx] and sc[idx].stats then
				return sc[idx].stats
			end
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
		if not describe_stats or not scope_name then
			return false, "missing describer or scope"
		end
		local eff_scope = resolved_scope_names[scope_name] or scope_name
		local ok, descriptions, line_map = pcall(describe_stats, stats, eff_scope, quality)
		if not ok and eff_scope == scope_name then
			local lower_scope = scope_name:lower()
			if lower_scope ~= scope_name then
				local ok2, desc2, map2 = pcall(describe_stats, stats, lower_scope, quality)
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
			if not st then
				return false
			end
			if local_map and rawget(local_map, st) ~= nil then
				return true
			end
			return skill_stat_map[st] ~= nil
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
	local parse_cache = modLib and modLib.parseModCache

	local function classify_mod_parse(list, extra)
		if not list or (extra and #list == 0) then
			return "none", extra and tostring(extra) or nil
		elseif extra then
			return "partial", tostring(extra)
		else
			return "full", nil
		end
	end

	local function strip_mod_tags(line)
		if not line:find("{", 1, true) then
			return line
		end
		return (line:gsub("{[^}]*}", ""))
	end

	local function parse_ranged_line(ranged)
		local exact_hit = mod_ranged_memo[ranged]
		if exact_hit then
			return exact_hit.status, exact_hit.extra
		end
		local cached = parse_cache and parse_cache[ranged]
		if cached then
			local status, extra = classify_mod_parse(cached[1], cached[2])
			mod_ranged_memo[ranged] = { status = status, extra = extra }
			return status, extra
		end
		local list, extra = modLib.parseMod(ranged)
		local status, extra_str = classify_mod_parse(list, extra)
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
		if type(line) ~= "string" or line == "" then
			return nil
		end
		local clean = strip_mod_tags(line)
		local has_range = clean:find("(", 1, true) ~= nil
		if allow_range_memo and has_range then
			local key = build_range_memo_key(clean)
			local hit = mod_template_memo[key]
			if hit then
				return { line = line, status = hit.status, extra = hit.extra }
			end
			local ranged = itemLib and itemLib.applyRange and itemLib.applyRange(clean, 0.5) or clean
			local status, extra_str = parse_ranged_line(ranged)
			if status ~= "full" and should_retry_upper_range(clean, ranged) then
				local ranged_hi = itemLib.applyRange(clean, 1)
				if ranged_hi ~= ranged then
					local st2, ex2 = parse_ranged_line(ranged_hi)
					if st2 == "full" or (status == "none" and st2 == "partial") then
						status, extra_str = st2, ex2
					end
				end
			end
			local entry = { status = status, extra = extra_str }
			mod_template_memo[key] = entry
			mod_ranged_memo[ranged] = entry
			return { line = line, status = status, extra = extra_str }
		end
		local ranged = (has_range and itemLib and itemLib.applyRange) and itemLib.applyRange(clean, 0.5) or clean
		local exact_hit = mod_ranged_memo[ranged]
		if exact_hit then
			return { line = line, status = exact_hit.status, extra = exact_hit.extra }
		end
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
		mod_ranged_memo[ranged] = { status = status, extra = extra_str }
		return { line = line, status = status, extra = extra_str }
	end

	local function check_multiline_mod_coverage(lines, allow_range_memo)
		local out = {}
		local n = #lines
		local i = 1
		while i <= n do
			local cov = check_mod_line_coverage(lines[i], allow_range_memo)
			if cov and cov.status ~= "full" and i < n then
				local combined_ok = false
				local comb = lines[i]
				local max_j = math.min(n, i + 2)
				for j = i + 1, max_j do
					comb = comb .. " " .. lines[j]
					local comb_cov = check_mod_line_coverage(comb, true)
					if comb_cov and comb_cov.status == "full" then
						out[#out + 1] = comb_cov
						i = j + 1
						combined_ok = true
						break
					end
				end
				if not combined_ok then
					out[#out + 1] = cov
					i = i + 1
				end
			else
				if cov then
					out[#out + 1] = cov
				end
				i = i + 1
			end
		end
		return out
	end

	return check_mod_line_coverage, check_multiline_mod_coverage, classify_mod_parse
end

function M.extract_node_mod_coverage(node, array_mt)
	local lines = setmetatable({}, array_mt)
	local granted_skill_ids = setmetatable({}, array_mt)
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
				for _, parsed in ipairs(m.list or {}) do
					if parsed.name == "ExtraSkill" and type(parsed.value) == "table" and parsed.value.skillId then
						granted_skill_ids[#granted_skill_ids + 1] = tostring(parsed.value.skillId)
					end
				end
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
		granted_skill_ids = granted_skill_ids,
	}
end

return M
