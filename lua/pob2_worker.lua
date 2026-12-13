local stdout = io.stdout
local stderr = io.stderr
local stdin = io.stdin
stderr:setvbuf("line")

_G.print = function(...)
	local n = select("#", ...)
	if n == 0 then
		stderr:write("\n")
		return
	end
	if n == 1 then
		stderr:write(tostring((...)), "\n")
		return
	end
	local parts = {}
	for i = 1, n do
		parts[i] = tostring((select(i, ...)))
	end
	stderr:write(table.concat(parts, "\t"), "\n")
end

dofile("_SimpleGraphic.def.lua")

function GetVirtualScreenSize()
	return 1920, 1080
end

__callbackTable__ = {}

function runCallback(name, ...)
	if __callbackTable__[name] then
		return __callbackTable__[name](...)
	elseif __mainObject__ and __mainObject__[name] then
		return __mainObject__[name](__mainObject__, ...)
	end
end

local orig_require = require
function require(name)
	if name == "lcurl.safe" then
		return
	end
	return orig_require(name)
end

dofile("Launch.lua")
__mainObject__.continuousIntegrationMode = os.getenv("CI")
runCallback("OnInit")

if __mainObject__ and __mainObject__.promptMsg then
	stderr:write("[pob2_worker] PoB2 startup promptMsg: ", tostring(__mainObject__.promptMsg), "\n")
	stderr:flush()
	os.exit(2)
end

local unique_db_buckets = nil
local unique_db_resolving = false

local function extract_unique_raw_title(raw)
	for line in sanitiseText(raw):gmatch("%s*([^\n]*%S)") do
		line = escapeGGGString(line)
		if not line:match("^Item Class:") and not line:match("^Rarity:") and line ~= "--------" then
			return line
		end
	end
end

local function ensure_unique_db_buckets()
	if unique_db_buckets then return unique_db_buckets end
	local buckets = {}
	if data and data.uniques then
		for _, type_list in pairs(data.uniques) do
			for _, raw in pairs(type_list) do
				local title = extract_unique_raw_title(raw)
				if title then
					local bucket = buckets[title]
					if not bucket then
						bucket = {}
						buckets[title] = bucket
					end
					bucket[#bucket + 1] = raw
				end
			end
		end
	end
	unique_db_buckets = buckets
	return buckets
end

local function install_lazy_unique_db()
	if not main or not main.uniqueDB or not main.uniqueDB.list then return end
	setmetatable(main.uniqueDB.list, {
		__index = function(self, key)
			if unique_db_resolving or type(key) ~= "string" then return nil end
			local buckets = ensure_unique_db_buckets()
			local title = key:match("^(.*), ") or key
			local bucket = buckets[title]
			if bucket == nil then
				local alt = key:match("^(.-), ")
				if alt and alt ~= title then
					title = alt
					bucket = buckets[title]
				end
			end
			if not bucket then return nil end
			buckets[title] = false
			unique_db_resolving = true
			local ok, err = pcall(function()
				for i = 1, #bucket do
					local new_item = new("Item"):Item(bucket[i], "UNIQUE", true)
					if new_item.base then
						itemLib.addRuneforgingBaseVariants(new_item)
						rawset(self, new_item.name, new_item)
					end
				end
			end)
			unique_db_resolving = false
			if not ok then error(err, 0) end
			return rawget(self, key)
		end,
	})
end

if main then
	main.disableDevAutoSave = true
	main.screenW, main.screenH, main.portraitMode = 1920, 1080, false
	main.viewPort = { x = 0, y = 0, width = 1920, height = 1080 }
	if main.onFrameFuncs then
		main.onFrameFuncs["LoadItems"] = nil
		main.onFrameFuncs["FirstFrame"] = nil
	end
	main.newMode, main.newModeArgs = nil, nil
	if main.uniqueDB then main.uniqueDB.loading = nil end
	if main.rareDB then main.rareDB.loading = nil end
	install_lazy_unique_db()
	build = main.modes["BUILD"]
end

if common and common.classes and not common.classes["CompareTab"] then
	local compare_tab_stub = newClass("CompareTab")
	function compare_tab_stub:CompareTab() return self end
end

local calcs_tab_patched = false
local function ensure_calcs_tab_patched()
	if calcs_tab_patched then return end
	if not common.classes["CalcsTab"] then LoadModule("Classes/CalcsTab") end
	local calcs_tab_class = common.classes["CalcsTab"]
	if not calcs_tab_class then return end
	calcs_tab_class.BuildOutput = function(self, validateWeaponSets)
		self.powerBuildFlag = true
		for _, node in pairs(self.build.spec.nodes) do node.finalModList = node.modList end
		self.mainEnv = self.calcs.buildOutput(self.build, "MAIN")
		if self.build.skillsTab:ReconcileSocketGroupWeaponSets(self.mainEnv, validateWeaponSets) then
			wipeGlobalCache()
			self.mainEnv = self.calcs.buildOutput(self.build, "MAIN")
			self.build.skillsTab:CacheSocketGroupWeaponSetValidity(self.mainEnv)
		end
		self.mainOutput = self.mainEnv.player.output
		self.calcsEnv, self.calcsOutput, self.miscCalculator = nil, nil, nil
		if self.build.controls.mainSkillLabel then
			self.build.controls.mainSkillLabel.label = "^7Main Skill: "
				.. self.build.skillsTab:GetSocketGroupWeaponSetLabel(self.build.skillsTab.socketGroupList[self.build.mainSocketGroup])
		end
		self.socketGroupRow.label = "Socket Group: "
			.. self.build.skillsTab:GetSocketGroupWeaponSetLabel(self.build.skillsTab.socketGroupList[self.input.skill_number])
		if self.displayData then
			self.controls.breakdown:SetBreakdownData()
			self.controls.breakdown:SetBreakdownData(self.displayData, self.displayPinned)
		end
	end
	calcs_tab_class.GetMiscCalculator = function(self)
		if not self.miscCalculator then
			local f, b = self.calcs.getMiscCalculator(self.build)
			self.miscCalculator = { f, b }
		end
		return self.miscCalculator[1], self.miscCalculator[2]
	end
	calcs_tab_patched = true
end

_G.Inflate = function() error("Inflate is disabled in headless pob2_worker", 2) end
_G.Deflate = function() error("Deflate is disabled in headless pob2_worker", 2) end

local dkjson = require("dkjson")
local OBJECT_MT, ARRAY_MT, RAW_JSON_MT = { __jsontype = "object" }, { __jsontype = "array" }, {}
local function json_object(t) return setmetatable(t or {}, OBJECT_MT) end
local function json_array(t) return setmetatable(t or {}, ARRAY_MT) end
local function json_raw(s) return setmetatable({ s }, RAW_JSON_MT) end

local s_find, s_gsub, s_byte, s_format, t_concat, m_huge =
	string.find, string.gsub, string.byte, string.format, table.concat, math.huge
local JSON_ESCAPE_MAP = { ['"'] = '\\"', ['\\'] = '\\\\', ['\b'] = '\\b', ['\f'] = '\\f', ['\n'] = '\\n', ['\r'] = '\\r', ['\t'] = '\\t' }

local function json_escape_char(c)
	return JSON_ESCAPE_MAP[c] or s_format("\\u%04x", s_byte(c))
end

local function encode_json_string(s)
	if not s_find(s, '[%z\1-\31"\\\127]') then return '"' .. s .. '"' end
	return '"' .. s_gsub(s, '[%z\1-\31"\\\127]', json_escape_char) .. '"'
end

local encode_json_value
encode_json_value = function(v, buf, idx)
	local vt = type(v)
	if vt == "string" then
		buf[idx + 1] = encode_json_string(v); return idx + 1
	elseif vt == "number" then
		buf[idx + 1] = (v ~= v or v >= m_huge or v <= -m_huge) and "null" or tostring(v); return idx + 1
	elseif vt == "boolean" then
		buf[idx + 1] = v and "true" or "false"; return idx + 1
	elseif vt == "nil" then
		buf[idx + 1] = "null"; return idx + 1
	elseif vt ~= "table" then
		error("fast_json_encode unsupported type: " .. vt, 2)
	end
	local mt = getmetatable(v)
	if mt == RAW_JSON_MT then
		buf[idx + 1] = v[1]; return idx + 1
	end
	local jtype = mt and mt.__jsontype
	local is_array = (jtype == "array")
	if jtype == nil then
		local n = #v
		if n > 0 then
			is_array = true
			local count = 0
			for k in pairs(v) do
				count = count + 1
				if type(k) ~= "number" or k < 1 or k > n or k % 1 ~= 0 then is_array = false; break end
			end
			if count ~= n then is_array = false end
		end
	end
	if is_array then
		idx = idx + 1; buf[idx] = "["
		for i = 1, #v do
			if i > 1 then idx = idx + 1; buf[idx] = "," end
			idx = encode_json_value(v[i], buf, idx)
		end
		idx = idx + 1; buf[idx] = "]"; return idx
	end
	idx = idx + 1; buf[idx] = "{"
	local first = true
	for k, val in pairs(v) do
		local kt = type(k)
		if (kt == "string" or kt == "number") and val ~= nil then
			if not first then idx = idx + 1; buf[idx] = "," else first = false end
			buf[idx + 1] = encode_json_string(kt == "string" and k or tostring(k))
			buf[idx + 2] = ":"
			idx = encode_json_value(val, buf, idx + 2)
		end
	end
	idx = idx + 1; buf[idx] = "}"; return idx
end

local JSON_KEY_COLON_CACHE = {}
local JSON_COMMA_KEY_COLON_CACHE = {}
local JSON_KEY_CACHE_SIZE = 0

local function get_json_key_colon(k, with_comma)
	local cache = with_comma and JSON_COMMA_KEY_COLON_CACHE or JSON_KEY_COLON_CACHE
	local cached = cache[k]
	if cached then return cached end
	local base = encode_json_string(k) .. ":"
	local comma_base = "," .. base
	if JSON_KEY_CACHE_SIZE < 4096 then
		JSON_KEY_COLON_CACHE[k] = base
		JSON_COMMA_KEY_COLON_CACHE[k] = comma_base
		JSON_KEY_CACHE_SIZE = JSON_KEY_CACHE_SIZE + 1
	end
	return with_comma and comma_base or base
end

local JSON_ENCODE_BUF = {}
local function fast_json_encode(val)
	local end_idx = encode_json_value(val, JSON_ENCODE_BUF, 0)
	return t_concat(JSON_ENCODE_BUF, "", 1, end_idx)
end

local function compare_keys(a, b)
	return type(a) == type(b) and (a < b) or (tostring(a) < tostring(b))
end

local function sorted_keys(tbl)
	local keys = {}
	for k in pairs(tbl) do keys[#keys + 1] = k end
	table.sort(keys, compare_keys)
	return keys
end

local function sorted_numeric_keys(tbl)
	local keys = {}
	for k in pairs(tbl) do keys[#keys + 1] = k end
	table.sort(keys)
	return keys
end

local function send_frame(tbl)
	stdout:write(fast_json_encode(tbl), "\n")
	stdout:flush()
end

local function pob2_version_string()
	local num = (launch and launch.versionNumber) or "?"
	local branch = launch and launch.versionBranch
	return (branch and branch ~= "") and (tostring(num) .. " " .. tostring(branch)) or tostring(num)
end

local RPC_ERROR_MT = {}
local function rpc_error(code, message) error(setmetatable({ code = code, message = message }, RPC_ERROR_MT), 0) end
local function is_rpc_error(v) return type(v) == "table" and getmetatable(v) == RPC_ERROR_MT end

local function check_pob_errors()
	if launch and launch.promptMsg then
		local msg = tostring(launch.promptMsg)
		launch.promptMsg = nil
		rpc_error("POB_PROMPT_ERROR", msg)
	end
	if main and main.popups and main.popups[1] then
		local title = tostring(main.popups[1].title or "PoB2 popup")
		wipeTable(main.popups)
		rpc_error("POB_PROMPT_ERROR", "PoB2 opened popup: " .. title)
	end
end

local current_state_id = 0

local function require_loaded_state(params)
	if current_state_id == 0 or not build or not build.spec or not build.calcsTab then
		rpc_error("STATE_ID_MISMATCH", "no build is currently loaded")
	end
	local req_id = params.state_id
	if type(req_id) ~= "number" or req_id ~= current_state_id then
		rpc_error("STATE_ID_MISMATCH", s_format("expected state_id %d, got %s", current_state_id, tostring(req_id)))
	end
end

local function wipe_all_caches()
	if GlobalCache and GlobalCache.cachedData then wipeGlobalCache() end
end

local function wipe_calculator_cache()
	if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCULATOR then
		wipeTable(GlobalCache.cachedData.CALCULATOR)
	end
end

local function rebuild_and_refresh()
	wipe_all_caches()
	build.outputRevision = (build.outputRevision or 0) + 1
	build.buildFlag = false
	build.calcsTab:BuildOutput()
	build:RefreshStatList()
	if build.configTab then
		build.configTab.calcFunc = nil
		build.configTab.calcBase = nil
	end
	check_pob_errors()
end

local ITEM_MOD_LINE_LISTS = { "buffModLines", "enchantModLines", "runeModLines", "classRequirementModLines", "implicitModLines", "explicitModLines" }

local function inspect_item_coverage(item, slot_name)
	if not item then return nil end
	local unparsed, partial = json_array(), json_array()
	for _, list_name in ipairs(ITEM_MOD_LINE_LISTS) do
		local mod_lines = item[list_name]
		if type(mod_lines) == "table" then
			for _, ml in ipairs(mod_lines) do
				if not ml.disabled and (not item.CheckModLineVariant or item:CheckModLineVariant(ml)) and ml.extra then
					local line_text = tostring(ml.line or "")
					if not ml.modList or #ml.modList == 0 then
						unparsed[#unparsed + 1] = line_text
					else
						partial[#partial + 1] = { line = line_text, extra = tostring(ml.extra) }
					end
				end
			end
		end
	end
	if #unparsed == 0 and #partial == 0 then return nil end
	return { slot = slot_name or "", item_id = item.id, name = tostring(item.name or item.title or ""), unparsed_lines = unparsed, partial_lines = partial }
end

local function collect_passive_coverage(alloc_node_ids)
	local issues, total = json_array(), 0
	if not build or not build.spec or not build.spec.allocNodes then return total, issues end
	local node_ids = alloc_node_ids or sorted_numeric_keys(build.spec.allocNodes)
	for _, node_id in ipairs(node_ids) do
		local node = build.spec.allocNodes[node_id]
		if node then
			total = total + 1
			local unparsed, partial, inspected_mods = json_array(), json_array(), false
			if node.sd and node.mods then
				inspected_mods = true
				local n = #node.sd
				for i = 1, n do
					local me = node.mods[i]
					if me and not me.combined then
						local line_parts = { tostring(node.sd[i]) }
						local j = i + 1
						while j <= n and node.mods[j] and node.mods[j].combined do
							line_parts[#line_parts + 1] = tostring(node.sd[j])
							j = j + 1
						end
						local full_line = t_concat(line_parts, " ")
						if not me.list or #me.list == 0 then
							unparsed[#unparsed + 1] = full_line
						elseif me.extra then
							partial[#partial + 1] = { line = full_line, extra = tostring(me.extra) }
						end
					end
				end
			end
			local has_unknown = #unparsed > 0 or (not inspected_mods and not not rawget(node, "unknown"))
			local has_extra = #partial > 0 or (not inspected_mods and not not rawget(node, "extra"))
			if has_unknown or has_extra then
				issues[#issues + 1] = {
					node_id = node_id, name = tostring(node.dn or node.name or ""),
					unknown = has_unknown, extra = has_extra, unparsed_lines = unparsed, partial_lines = partial,
				}
			end
		end
	end
	return total, issues
end

local function collect_equipped_items_coverage()
	local issues, total = json_array(), 0
	if not build or not build.itemsTab or not build.itemsTab.orderedSlots then return total, issues end
	for _, slot in ipairs(build.itemsTab.orderedSlots) do
		local item = nil
		if slot.nodeId then
			if build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId] then
				local jewel_id = build.spec.jewels and build.spec.jewels[slot.nodeId]
				if jewel_id and jewel_id > 0 then item = build.itemsTab.items[jewel_id] end
			end
		elseif slot.selItemId and slot.selItemId > 0 then
			item = build.itemsTab.items[slot.selItemId]
		end
		if item then
			total = total + 1
			local cov = inspect_item_coverage(item, slot.slotName)
			if cov then issues[#issues + 1] = cov end
		end
	end
	return total, issues
end

local function current_include_alt_quality()
	return build and build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
		and build.calcsTab.mainEnv.modDB:Flag(nil, "GemlingQuality") or false
end

local function inspect_single_gem_coverage(group_index, gem_index, gem_instance, describe_stats, skill_stat_map, include_alt_quality)
	if not gem_instance or gem_instance.enabled == false then return false, nil end
	local primary_granted = gem_instance.grantedEffect or (gem_instance.gemData and gem_instance.gemData.grantedEffect)
	local effects, seen_effects = {}, {}
	local function add_effect(eff)
		if eff and eff.statSets then
			local key = eff.id or eff
			if not seen_effects[key] then
				seen_effects[key] = true
				effects[#effects + 1] = eff
			end
		end
	end
	if gem_instance.gemData and type(gem_instance.gemData.grantedEffectList) == "table" then
		for _, eff in ipairs(gem_instance.gemData.grantedEffectList) do add_effect(eff) end
	end
	add_effect(primary_granted)
	if #effects == 0 then return false, nil end

	local header_effect = primary_granted or effects[1]
	local unsupported = json_array()
	if describe_stats then
		local display_instance = gem_instance.displayEffect or gem_instance
		for _, effect in ipairs(effects) do
			for _, stat_set in ipairs(effect.statSets) do
				if stat_set.statDescriptionScope then
					local ok_stats, stats = pcall(calcLib.buildSkillInstanceStats, display_instance, effect, stat_set, include_alt_quality)
					if ok_stats and type(stats) == "table" then
						local ok_desc, descriptions, line_map = pcall(describe_stats, stats, stat_set.statDescriptionScope)
						if ok_desc and type(descriptions) == "table" then
							line_map = line_map or {}
							local local_map = stat_set.statMap
							local label = (stat_set.label and stat_set.label ~= "" and stat_set.label) or effect.name or effect.id or ""
							for _, line in ipairs(descriptions) do
								local stat_name = line_map[line]
								local mapped = stat_name ~= nil and ((local_map and rawget(local_map, stat_name) ~= nil) or skill_stat_map[stat_name] ~= nil)
								if not mapped then
									unsupported[#unsupported + 1] = {
										line = tostring(line),
										stat = stat_name and tostring(stat_name) or nil,
										stat_set = tostring(label),
									}
								end
							end
						end
					end
				end
			end
		end
	end
	if #unsupported > 0 then
		return true, {
			group_index = group_index,
			gem_index = gem_index,
			gem_id = (gem_instance.gemData and gem_instance.gemData.gameId) or gem_instance.gemId,
			skill_id = header_effect.id,
			name = tostring((gem_instance.gemData and gem_instance.gemData.name) or header_effect.name or gem_instance.nameSpec or ""),
			is_support = not not header_effect.support,
			unsupported_lines = unsupported,
		}
	end
	return true, nil
end

local function collect_group_gem_coverage(group_index, socket_group, describe_stats, skill_stat_map, include_alt_quality)
	local total, issues = 0, {}
	if socket_group and socket_group.enabled ~= false then
		for gem_index, gem_instance in ipairs(socket_group.gemList or {}) do
			local counted, issue = inspect_single_gem_coverage(group_index, gem_index, gem_instance, describe_stats, skill_stat_map, include_alt_quality)
			if counted then
				total = total + 1
				if issue then issues[#issues + 1] = issue end
			end
		end
	end
	return { total = total, issues = issues }
end

local function collect_gem_coverage_by_group()
	local by_group, include_alt_quality = {}, current_include_alt_quality()
	if not build or not build.skillsTab or not build.skillsTab.socketGroupList then return by_group, include_alt_quality end
	local describe_stats = build.data and build.data.describeStats
	local skill_stat_map = (build.data and build.data.skillStatMap) or {}
	for gi, sg in ipairs(build.skillsTab.socketGroupList) do
		by_group[gi] = collect_group_gem_coverage(gi, sg, describe_stats, skill_stat_map, include_alt_quality)
	end
	return by_group, include_alt_quality
end

local function flatten_gem_coverage(by_group)
	local total, issues = 0, json_array()
	for i = 1, #by_group do
		local entry = by_group[i]
		if entry then
			total = total + entry.total
			for j = 1, #entry.issues do issues[#issues + 1] = entry.issues[j] end
		end
	end
	return total, issues
end

local coverage_cache = { state_id = 0, total_passives = 0, total_items = 0, include_alt_quality = false }

local function finalize_coverage_cache()
	local total_gems, gem_issues = flatten_gem_coverage(coverage_cache.gem_by_group or {})
	local obj = {
		total_passives = coverage_cache.total_passives, passives = coverage_cache.passives or json_array(),
		total_items = coverage_cache.total_items, items = coverage_cache.items or json_array(),
		total_gems = total_gems, gems = gem_issues,
	}
	coverage_cache.state_id = current_state_id
	coverage_cache.coverage_obj = obj
	coverage_cache.coverage_json_raw = json_raw(fast_json_encode(obj))
	return coverage_cache.coverage_json_raw
end

local function collect_coverage_full(alloc_node_ids)
	coverage_cache.total_passives, coverage_cache.passives = collect_passive_coverage(alloc_node_ids)
	coverage_cache.total_items, coverage_cache.items = collect_equipped_items_coverage()
	coverage_cache.gem_by_group, coverage_cache.include_alt_quality = collect_gem_coverage_by_group()
	return finalize_coverage_cache()
end

local function collect_coverage_incremental(kind, op, alloc_node_ids)
	if coverage_cache.state_id == 0 or not coverage_cache.coverage_obj then
		return collect_coverage_full(alloc_node_ids)
	end
	local alt_qual = current_include_alt_quality()
	local groups = (build and build.skillsTab and build.skillsTab.socketGroupList) or {}
	if alt_qual ~= coverage_cache.include_alt_quality or #groups ~= #(coverage_cache.gem_by_group or {}) then
		coverage_cache.gem_by_group, coverage_cache.include_alt_quality = collect_gem_coverage_by_group()
	elseif kind == "swap_gem" and op and type(op.group_index) == "number" then
		local gi = op.group_index
		coverage_cache.gem_by_group[gi] = collect_group_gem_coverage(
			gi, groups[gi], build.data and build.data.describeStats, (build.data and build.data.skillStatMap) or {}, alt_qual
		)
	end
	if kind == "set_attribute_choice" then
		coverage_cache.total_passives, coverage_cache.passives = collect_passive_coverage(alloc_node_ids)
	end
	return finalize_coverage_cache()
end

local function get_cached_coverage_raw()
	if coverage_cache.state_id == current_state_id and coverage_cache.coverage_json_raw then
		return coverage_cache.coverage_json_raw
	end
	return collect_coverage_full(nil)
end

local function non_empty_attr(v)
	return (type(v) == "string" and v ~= "" and v ~= "nil") and v or nil
end

local function extract_requested_from_xml(xml_text)
	local db_xml, err_msg = common.xml.ParseXML(xml_text)
	if err_msg then rpc_error("LOAD_ERROR", "XML parse error: " .. tostring(err_msg)) end
	if not db_xml or not db_xml[1] or db_xml[1].elem ~= "PathOfBuilding2" then
		rpc_error("LOAD_ERROR", "XML root element must be PathOfBuilding2")
	end

	local root = db_xml[1]
	local req = {
		char_level_auto = false, nodes = {}, weapon_sets = {}, attr_overrides = {}, variant_overrides = {},
		sockets = {}, item_ids = {}, slots = {}, rune_slots = {}, skill_gems = {}, skill_groups = {}, config_inputs = {},
	}
	local active_spec_elem, items_elem, skills_elem, config_elem = nil, nil, nil, nil
	for _, child in ipairs(root) do
		if type(child) == "table" then
			local elem = child.elem
			if elem == "Build" then
				local a = child.attrib or {}
				if a.level then req.level = tonumber(a.level) end
				req.char_level_auto = (a.characterLevelAutoMode == "true")
			elseif elem == "Tree" and not active_spec_elem then
				local active_idx = tonumber((child.attrib or {}).activeSpec) or 1
				local specs = {}
				for _, sub in ipairs(child) do
					if type(sub) == "table" and sub.elem == "Spec" then specs[#specs + 1] = sub end
				end
				active_spec_elem = specs[active_idx] or specs[1]
			elseif elem == "Spec" and not active_spec_elem then
				active_spec_elem = child
			elseif elem == "Items" and not items_elem then
				items_elem = child
			elseif elem == "Skills" and not skills_elem then
				skills_elem = child
			elseif elem == "Config" and not config_elem then
				config_elem = child
			end
		end
	end

	if active_spec_elem then
		local sa = active_spec_elem.attrib or {}
		if sa.classId then req.class_id = tonumber(sa.classId) end
		if sa.classInternalId then req.class_internal_id = tonumber(sa.classInternalId) end
		if sa.ascendClassId then req.ascend_id = tonumber(sa.ascendClassId) end
		if sa.ascendancyInternalId ~= nil then req.ascendancy_internal_id = tostring(sa.ascendancyInternalId) end
		for id_str in (sa.nodes or ""):gmatch("%d+") do
			local nid = tonumber(id_str)
			if nid then req.nodes[nid] = true end
		end
		for _, sub in ipairs(active_spec_elem) do
			if type(sub) == "table" then
				local ws_match = sub.elem and sub.elem:match("^WeaponSet(%d+)$")
				if ws_match then
					local ws = tonumber(ws_match)
					for id_str in ((sub.attrib or {}).nodes or ""):gmatch("%d+") do
						local nid = tonumber(id_str)
						if nid then req.nodes[nid] = true; req.weapon_sets[nid] = ws end
					end
				elseif sub.elem == "Sockets" then
					for _, sock in ipairs(sub) do
						if type(sock) == "table" and sock.elem == "Socket" then
							local nid, iid = tonumber((sock.attrib or {}).nodeId), tonumber((sock.attrib or {}).itemId)
							if nid and iid and iid > 0 then req.sockets[nid] = iid end
						end
					end
				elseif sub.elem == "Overrides" then
					for _, ov in ipairs(sub) do
						if type(ov) == "table" and ov.elem == "AttributeOverride" then
							local oa = ov.attrib or {}
							for id_str in (oa.strNodes or ""):gmatch("%d+") do req.attr_overrides[tonumber(id_str)] = "Strength" end
							for id_str in (oa.dexNodes or ""):gmatch("%d+") do req.attr_overrides[tonumber(id_str)] = "Dexterity" end
							for id_str in (oa.intNodes or ""):gmatch("%d+") do req.attr_overrides[tonumber(id_str)] = "Intelligence" end
							for _, other in ipairs(ov) do
								if type(other) == "table" and other.elem == "other" then
									local oid, dn = tonumber((other.attrib or {}).id), (other.attrib or {}).dn
									if oid and dn then req.attr_overrides[oid] = tostring(dn) end
								end
							end
						elseif type(ov) == "table" and ov.elem == "VariantOverride" then
							local nid, eid = tonumber((ov.attrib or {}).nodeId), tonumber((ov.attrib or {}).effectId)
							if nid and eid then req.variant_overrides[nid] = eid end
						end
					end
				end
			end
		end
	end

	if items_elem then
		local items_attrib = items_elem.attrib or {}
		local active_set_id = tonumber(items_attrib.activeItemSet) or 1
		local active_item_set_elem, first_item_set_elem, legacy_slots = nil, nil, {}
		for _, sub in ipairs(items_elem) do
			if type(sub) == "table" then
				if sub.elem == "Item" then
					local iid = tonumber((sub.attrib or {}).id)
					if iid then req.item_ids[#req.item_ids + 1] = iid end
				elseif sub.elem == "Slot" then
					local name, iid = (sub.attrib or {}).name, tonumber((sub.attrib or {}).itemId)
					if name and iid and iid > 0 then legacy_slots[#legacy_slots + 1] = { slot = name, item_id = iid } end
				elseif sub.elem == "ItemSet" then
					if not first_item_set_elem then first_item_set_elem = sub end
					if tonumber((sub.attrib or {}).id) == active_set_id then active_item_set_elem = sub end
				end
			end
		end
		local chosen_set = active_item_set_elem or first_item_set_elem
		if chosen_set then
			local cs_attrib = chosen_set.attrib or {}
			req.active_weapon_set = tonumber(cs_attrib.weaponSet)
				or (cs_attrib.useSecondWeaponSet == "true" and 2 or nil)
				or tonumber(items_attrib.weaponSet)
			for _, sub in ipairs(chosen_set) do
				if type(sub) == "table" and sub.elem == "Slot" then
					local name, iid = (sub.attrib or {}).name, tonumber((sub.attrib or {}).itemId)
					if name and iid and iid > 0 then req.slots[#req.slots + 1] = { slot = name, item_id = iid } end
				elseif type(sub) == "table" and sub.elem == "RuneSlot" then
					local ra = sub.attrib or {}
					req.rune_slots[#req.rune_slots + 1] = { slot_name = tostring(ra.slotName or ""), rune_name = tostring(ra.runeName or "None") }
				end
			end
		else
			req.active_weapon_set = tonumber(items_attrib.weaponSet) or (items_attrib.useSecondWeaponSet == "true" and 2 or nil)
			req.slots = legacy_slots
		end
	end

	if skills_elem then
		local active_skill_set_id = tonumber((skills_elem.attrib or {}).activeSkillSet) or 1
		local skill_elems, chosen_set, first_set = {}, nil, nil
		for _, sub in ipairs(skills_elem) do
			if type(sub) == "table" then
				if sub.elem == "SkillSet" then
					if not first_set then first_set = sub end
					if tonumber((sub.attrib or {}).id) == active_skill_set_id then chosen_set = sub end
				elseif sub.elem == "Skill" then
					skill_elems[#skill_elems + 1] = sub
				end
			end
		end
		if chosen_set or first_set then
			skill_elems = {}
			for _, sub in ipairs(chosen_set or first_set) do
				if type(sub) == "table" and sub.elem == "Skill" then skill_elems[#skill_elems + 1] = sub end
			end
		end
		local g_idx = 0
		for _, skill_node in ipairs(skill_elems) do
			local sa = skill_node.attrib or {}
			if sa.removed ~= "true" then
				g_idx = g_idx + 1
				local gems, gem_idx = {}, 0
				req.skill_gems[g_idx] = gems
				for _, gem_node in ipairs(skill_node) do
					if type(gem_node) == "table" and gem_node.elem == "Gem" then
						gem_idx = gem_idx + 1
						local ga = gem_node.attrib or {}
						gems[gem_idx] = {
							gem_id = non_empty_attr(ga.gemId), skill_id = non_empty_attr(ga.skillId),
							variant_id = non_empty_attr(ga.variantId), name_spec = non_empty_attr(ga.nameSpec),
							level = tonumber(ga.level),
						}
					end
				end
				req.skill_groups[g_idx] = {
					enabled = (sa.active == "true" or sa.enabled == "true"),
					include_in_full_dps = (sa.includeInFullDPS == "true"),
					source = non_empty_attr(sa.source), slot = non_empty_attr(sa.slot), label = non_empty_attr(sa.label),
					set1 = (sa.set1 ~= nil and sa.set1 ~= "nil") and (sa.set1 == "true") or nil,
					set2 = (sa.set2 ~= nil and sa.set2 ~= "nil") and (sa.set2 == "true") or nil,
					set3 = (sa.set3 ~= nil and sa.set3 ~= "nil") and (sa.set3 == "true") or nil,
					gems = gems,
				}
			end
		end
	end

	if config_elem then
		local active_cfg_id = tonumber((config_elem.attrib or {}).activeConfigSet) or 1
		local chosen_set, first_set, direct_elems = nil, nil, {}
		for _, sub in ipairs(config_elem) do
			if type(sub) == "table" then
				if sub.elem == "ConfigSet" then
					if not first_set then first_set = sub end
					if tonumber((sub.attrib or {}).id) == active_cfg_id then chosen_set = sub end
				elseif sub.elem == "Input" or sub.elem == "Placeholder" then
					direct_elems[#direct_elems + 1] = sub
				end
			end
		end
		local src_elems = direct_elems
		if chosen_set or first_set then
			src_elems = {}
			for _, sub in ipairs(chosen_set or first_set) do
				if type(sub) == "table" and (sub.elem == "Input" or sub.elem == "Placeholder") then
					src_elems[#src_elems + 1] = sub
				end
			end
		end
		for _, cfg_node in ipairs(src_elems) do
			local ia = cfg_node.attrib or {}
			if ia.name and ia.name ~= "" then
				req.config_inputs[#req.config_inputs + 1] = { name = tostring(ia.name), is_placeholder = (cfg_node.elem == "Placeholder") }
			end
		end
	end

	return req, db_xml
end

local function collect_warnings()
	local warnings = json_array()
	if build and build.controls and build.controls.warnings and build.controls.warnings.lines then
		for _, line in ipairs(build.controls.warnings.lines) do warnings[#warnings + 1] = tostring(line) end
	end
	return warnings
end

local COST_WARNING_POOLS = {
	{ "Life", "LifeCostWarningList" }, { "Mana", "ManaCostWarningList" }, { "Runic Ward", "WardCostWarningList" },
	{ "Rage", "RageCostWarningList" }, { "Energy Shield", "ESCostWarningList" },
}
local PCT_COST_WARNING_POOLS = {
	{ "Unreserved life", "LifePercentCostPercentCostWarningList" },
	{ "Unreserved Mana", "ManaPercentCostPercentCostWarningList" },
}
local REQ_WARNING_STATS = { ReqStr = true, ReqDex = true, ReqInt = true }

local function collect_requirement_warnings(output)
	local warnings = json_array()
	if not output or not build or not build.displayStats then return warnings end
	for _, sd in ipairs(build.displayStats) do
		if sd.warnFunc and sd.stat then
			local sv = output[sd.stat]
			if sv and sd.childStat then sv = sv[sd.childStat] end
			if sv and (not sd.condFunc or sd.condFunc(sv, output)) then
				local ok, msg = pcall(sd.warnFunc, sv, output)
				if ok and type(msg) == "string" and msg ~= "" then
					if REQ_WARNING_STATS[sd.stat] or s_find(msg:lower(), "do not meet", 1, true) or s_find(msg:lower(), "requirement", 1, true) then
						warnings[#warnings + 1] = msg
					end
				end
			end
		end
	end
	return warnings
end

local function collect_warnings_for_env(env)
	local warnings, seen = json_array(), {}
	local function add_warning(msg)
		if type(msg) == "string" and not seen[msg] then
			seen[msg] = true
			warnings[#warnings + 1] = msg
		end
	end

	local function collect_actor_warnings(stat_list, actor)
		if not actor or not actor.output then return end
		local skill_flags = actor.mainSkill and actor.mainSkill.activeEffect and actor.mainSkill.activeEffect.statSet
			and actor.mainSkill.activeEffect.statSet.skillFlags or {}
		for _, sd in ipairs(stat_list or {}) do
			if (not sd.flag or skill_flags[sd.flag]) and sd.stat and sd.warnFunc then
				local sv = actor.output[sd.stat]
				if sv and sd.childStat then sv = sv[sd.childStat] end
				if sv and (not sd.condFunc or sd.condFunc(sv, actor.output)) then
					add_warning(sd.warnFunc(sv, actor.output))
				end
			end
		end
		for _, pair in ipairs(COST_WARNING_POOLS) do
			local list = actor.output[pair[2]]
			if list and #list > 0 then
				local label = (actor.output.EnergyShieldProtectsMana and pair[1] == "Mana") and "Energy Shield and Mana" or pair[1]
				add_warning("You do not have enough " .. label .. " to use: " .. t_concat(list, ", "))
			end
		end
		for _, pair in ipairs(PCT_COST_WARNING_POOLS) do
			local list = actor.output[pair[2]]
			if list and #list > 0 then
				add_warning("You do not have enough " .. pair[1] .. "% to use: " .. t_concat(list, ", "))
			end
		end
		if actor.output.EternalLifeWarning then
			add_warning("You cannot pay Life costs of skills while You have Energy Shield and have Eternal Life allocated")
		end
	end

	if env.minion then collect_actor_warnings(build.minionDisplayStats, env.minion) end
	collect_actor_warnings(build.displayStats, env.player)

	local iw = env.itemWarnings or {}
	for _, w in ipairs(iw.jewelLimitWarning or {}) do add_warning("You are exceeding jewel limit with the jewel " .. tostring(w)) end
	for _, w in ipairs(iw.augmentLimitWarning or {}) do add_warning("You are exceeding augment limit with: " .. tostring(w)) end
	for _, w in ipairs(iw.socketLimitWarning or {}) do add_warning("You have too many gems in your " .. tostring(w) .. " socket group") end
	for _, w in ipairs(iw.lineageSupportGemLimitWarning or {}) do
		add_warning("You have too many " .. tostring(w[1]) .. " lineage support gems allocated. Max allowed is " .. tostring(w[2]) .. "." .. (w[3] and (" Locations: " .. t_concat(w[3], ", ")) or ""))
	end
	for _, w in ipairs(iw.gemGroupCountWarning or {}) do
		add_warning("You have too many gem groups allocated. Max allowed is " .. tostring(w[1]) .. ". You have " .. tostring(w[2]) .. " non-item/non-granted gem groups allocated.")
	end
	if build and build.controls and build.controls.warnings and build.controls.warnings.lines then
		for _, line in ipairs(build.controls.warnings.lines) do
			local s = tostring(line)
			if s:match("^You have too many passive points") or s:match("^You have too many ascendancy points")
				or s:match("^You have too many secondary ascendancy points") or s:match("^You have allocated %d+ too many weapon set")
				or s:match("^You have %d+ Weapon set %d+ passives available")
			then
				add_warning(s)
			end
		end
	end
	return warnings
end

local function collect_non_default_config()
	local non_default, custom_mods = json_object(), json_array()
	if not build or not build.configTab then return non_default, custom_mods end
	local config_tab = build.configTab
	local config_set = config_tab.configSets and config_tab.configSets[config_tab.activeConfigSetId]
	if not config_set then return non_default, custom_mods end
	local defaults = config_tab.defaultState or {}
	for k, v in pairs(config_set.input or {}) do
		local vt = type(v)
		if vt == "number" or vt == "boolean" or vt == "string" then
			local dv = defaults[k]
			if dv == nil then
				dv = (vt == "number" and 0) or (vt == "boolean" and false) or ""
			end
			if v ~= dv then non_default[tostring(k)] = v end
		end
	end
	for _, block in ipairs(config_set.customModsList or {}) do
		if block.enabled ~= false and type(block.text) == "string" and block.text:match("%S") then
			custom_mods[#custom_mods + 1] = block.text
		end
	end
	return non_default, custom_mods
end

local function parent_slot_socket_error(slot, items_tab, main_mod_db)
	if not slot or not slot.parentSlot then return nil end
	local parent_slot_name = slot.parentSlot.slotName
	local parent_slot = items_tab.slots[parent_slot_name]
	local parent_item = parent_slot and items_tab.items[parent_slot.selItemId]
	if parent_slot_name == "Ring 3" and not (main_mod_db and main_mod_db:Flag(nil, "AdditionalRingSlot")) then
		return "parent slot 'Ring 3' requires AdditionalRingSlot"
	end
	local socket_count = (parent_item and parent_item.jewelSocketCount) or 0
	local slot_num = slot.slotNum or tonumber((slot.slotName or ""):match("(%d+)$")) or 1
	if not parent_item or socket_count < slot_num then
		return s_format("parent slot '%s' has %d jewel socket(s), cannot hold socket #%d", parent_slot_name, socket_count, slot_num)
	end
	return nil
end

local function config_dropdown_value_valid(control, val)
	if not control or control._className ~= "DropDownControl" or val == nil or type(control.list) ~= "table" then return true end
	for _, opt in ipairs(control.list) do
		if (type(opt) == "table" and opt.val == val) or opt == val then return true end
	end
	return false
end

local function is_option_unlocked(option, alloc_nodes, extra_add_ids)
	if not option or not option.unlockedBy then return true end
	for _, uid in ipairs(option.unlockedBy) do
		if (alloc_nodes and alloc_nodes[uid]) or (extra_add_ids and extra_add_ids[uid]) then return true end
	end
	return false
end

local function collect_applied_state(requested, coverage_kind, coverage_op)
	local spec = build.spec
	local tree = spec.tree
	local cur_class = tree.classes[spec.curClassId]
	local class_internal_id = cur_class and cur_class.integerId or nil
	local cur_asc = cur_class and cur_class.classes and cur_class.classes[spec.curAscendClassId]
	local ascend_internal_id = (cur_asc and cur_asc.internalId) or ""
	local items_tab = build.itemsTab
	local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
	local weapon_set_count = items_tab:GetWeaponSetCount(main_mod_db)

	local identity_mismatches = json_array()
	if requested then
		if requested.level and not requested.char_level_auto and not build.characterLevelAutoMode and build.characterLevel ~= requested.level then
			identity_mismatches[#identity_mismatches + 1] = s_format("level mismatch: requested %d, applied %d", requested.level, build.characterLevel)
		end
		if requested.class_internal_id ~= nil and class_internal_id ~= requested.class_internal_id then
			identity_mismatches[#identity_mismatches + 1] = s_format("class_internal_id mismatch: requested %s, applied %s", tostring(requested.class_internal_id), tostring(class_internal_id))
		elseif requested.class_internal_id == nil and requested.class_id ~= nil and spec.curClassId ~= requested.class_id then
			identity_mismatches[#identity_mismatches + 1] = s_format("class_id mismatch: requested %s, applied %s", tostring(requested.class_id), tostring(spec.curClassId))
		end
		if requested.ascendancy_internal_id ~= nil then
			if requested.ascendancy_internal_id == "" then
				if spec.curAscendClassId ~= 0 then
					identity_mismatches[#identity_mismatches + 1] = s_format("ascendancy mismatch: requested none, applied %s (%d)", tostring(ascend_internal_id), spec.curAscendClassId)
				end
			elseif ascend_internal_id ~= requested.ascendancy_internal_id then
				identity_mismatches[#identity_mismatches + 1] = s_format("ascendancy_internal_id mismatch: requested %s, applied %s", tostring(requested.ascendancy_internal_id), tostring(ascend_internal_id))
			end
		elseif requested.ascend_id ~= nil and spec.curAscendClassId ~= requested.ascend_id then
			identity_mismatches[#identity_mismatches + 1] = s_format("ascend_id mismatch: requested %s, applied %s", tostring(requested.ascend_id), tostring(spec.curAscendClassId))
		end
		if requested.active_weapon_set ~= nil and requested.active_weapon_set > weapon_set_count then
			identity_mismatches[#identity_mismatches + 1] = s_format("active weapon_set %d exceeds available weapon sets (%d)", requested.active_weapon_set, weapon_set_count)
		end
	end

	local alloc_node_ids = sorted_numeric_keys(spec.allocNodes)
	local kept_passives, illegal_weapon_set_nodes = json_array(), json_array()
	local attribute_choices, unassigned_attribute_nodes, attribute_override_mismatches = json_object(), json_array(), json_array()
	local variant_choices, variant_override_mismatches = json_object(), json_array()
	local hash_overrides, tree_nodes = spec.hashOverrides, tree.nodes

	for _, node_id in ipairs(alloc_node_ids) do
		local node = spec.allocNodes[node_id]
		local mode = node.allocMode or 0
		kept_passives[#kept_passives + 1] = {
			node_id = node_id, alloc_mode = mode, name = tostring(node.dn or node.name or ""),
			granted = not not (node.isGrantedPassive and node.isFreeAllocate),
		}
		if mode > weapon_set_count then illegal_weapon_set_nodes[#illegal_weapon_set_nodes + 1] = node_id end
		local tree_node = tree_nodes[node_id]
		if tree_node then
			if tree_node.isAttribute then
				local ov = hash_overrides and hash_overrides[node_id]
				if ov and ov.dn then attribute_choices[tostring(node_id)] = tostring(ov.dn)
				else unassigned_attribute_nodes[#unassigned_attribute_nodes + 1] = node_id end
			end
			if tree_node.isMultipleChoiceVariant then
				local ov = hash_overrides and hash_overrides[node_id]
				if ov and ov.variantEffectId then variant_choices[tostring(node_id)] = ov.variantEffectId
				else variant_override_mismatches[#variant_override_mismatches + 1] = s_format("allocated variant node %d has no variant effect selected", node_id) end
			end
		end
	end

	local dropped_passives, weapon_set_mismatches = json_array(), json_array()
	if requested and requested.nodes then
		for _, node_id in ipairs(sorted_numeric_keys(requested.nodes)) do
			local applied_node = spec.allocNodes[node_id]
			if not applied_node then
				dropped_passives[#dropped_passives + 1] = node_id
			else
				local req_mode = (requested.weapon_sets and requested.weapon_sets[node_id]) or 0
				local app_mode = applied_node.allocMode or 0
				if req_mode ~= app_mode then
					weapon_set_mismatches[#weapon_set_mismatches + 1] = { node_id = node_id, requested_mode = req_mode, applied_mode = app_mode }
				end
			end
		end
	end
	if requested and requested.attr_overrides then
		for _, node_id in ipairs(sorted_numeric_keys(requested.attr_overrides)) do
			local req_attr = requested.attr_overrides[node_id]
			local app_attr = hash_overrides and hash_overrides[node_id] and hash_overrides[node_id].dn or nil
			if app_attr ~= req_attr then
				attribute_override_mismatches[#attribute_override_mismatches + 1] = s_format("node %d attribute override mismatch: requested %s, applied %s", node_id, tostring(req_attr), tostring(app_attr))
			end
		end
	end
	if requested and requested.variant_overrides then
		for _, node_id in ipairs(sorted_numeric_keys(requested.variant_overrides)) do
			local req_eff = requested.variant_overrides[node_id]
			local app_eff = hash_overrides and hash_overrides[node_id] and hash_overrides[node_id].variantEffectId or nil
			if app_eff ~= req_eff then
				variant_override_mismatches[#variant_override_mismatches + 1] = s_format("node %d variant override mismatch: requested %s, applied %s", node_id, tostring(req_eff), tostring(app_eff))
			end
		end
	end

	local unresolved_gems = json_array()
	local skill_mismatches = json_array()
	local seen_unresolved = {}
	local function add_unresolved(group_index, gem_index, name_spec, gem_id, skill_id, err_msg)
		local key = tostring(group_index) .. ":" .. tostring(gem_index)
		if not seen_unresolved[key] then
			seen_unresolved[key] = true
			unresolved_gems[#unresolved_gems + 1] = {
				group_index = group_index,
				gem_index = gem_index,
				name_spec = tostring(name_spec or ""),
				gem_id = gem_id,
				skill_id = skill_id,
				err_msg = err_msg and tostring(err_msg) or nil,
			}
		end
	end

	local applied_groups = (build.skillsTab and build.skillsTab.socketGroupList) or {}

	if requested and requested.skill_groups and #requested.skill_groups > 0 then
		local matched_group_indices = {}

		local function find_matching_applied_group(req_group)
			if req_group.source then
				local first_skill_id = req_group.gems[1] and req_group.gems[1].skill_id
				local fallback_idx = nil
				for idx, sg in ipairs(applied_groups) do
					if not matched_group_indices[idx] and sg.source == req_group.source and sg.slot == req_group.slot then
						local app_first_skill = sg.gemList and sg.gemList[1] and sg.gemList[1].skillId
						if first_skill_id and app_first_skill == first_skill_id then
							return idx, sg
						end
						if not fallback_idx then
							fallback_idx = idx
						end
					end
				end
				if fallback_idx then
					return fallback_idx, applied_groups[fallback_idx]
				end
				return nil, nil
			else
				for idx, sg in ipairs(applied_groups) do
					if not matched_group_indices[idx] and (not sg.source or sg.source == "") then
						return idx, sg
					end
				end
				local first_skill_id = req_group.gems[1] and req_group.gems[1].skill_id
				if first_skill_id then
					for idx, sg in ipairs(applied_groups) do
						local app_first_skill = sg.gemList and sg.gemList[1] and sg.gemList[1].skillId
						if not matched_group_indices[idx] and app_first_skill == first_skill_id then
							return idx, sg
						end
					end
				end
				return nil, nil
			end
		end

		for req_g_idx, req_group in ipairs(requested.skill_groups) do
			local app_idx, app_group = find_matching_applied_group(req_group)
			if not app_group then
				skill_mismatches[#skill_mismatches + 1] = s_format(
					"requested skill group #%d (source=%s, slot=%s, gems=%d) did not survive CalcSetup",
					req_g_idx, tostring(req_group.source or ""), tostring(req_group.slot or ""), #req_group.gems
				)
			else
				matched_group_indices[app_idx] = true

				local app_enabled = (app_group.enabled ~= false)
				if app_enabled ~= req_group.enabled then
					skill_mismatches[#skill_mismatches + 1] = s_format(
						"skill group #%d enabled mismatch: requested %s, applied %s",
						req_g_idx, tostring(req_group.enabled), tostring(app_enabled)
					)
				end

				local app_full_dps = (app_group.includeInFullDPS == true)
				if app_full_dps ~= req_group.include_in_full_dps then
					skill_mismatches[#skill_mismatches + 1] = s_format(
						"skill group #%d includeInFullDPS mismatch: requested %s, applied %s",
						req_g_idx, tostring(req_group.include_in_full_dps), tostring(app_full_dps)
					)
				end

				for ws = 1, 3 do
					local key = "set" .. ws
					if req_group[key] ~= nil then
						local app_ws = (app_group[key] ~= false)
						if app_ws ~= req_group[key] then
							skill_mismatches[#skill_mismatches + 1] = s_format(
								"skill group #%d %s mismatch: requested %s, applied %s",
								req_g_idx, key, tostring(req_group[key]), tostring(app_ws)
							)
						end
					end
				end

				local app_gems = app_group.gemList or {}
				if #app_gems ~= #req_group.gems then
					skill_mismatches[#skill_mismatches + 1] = s_format(
						"skill group #%d gem count mismatch: requested %d, applied %d",
						req_g_idx, #req_group.gems, #app_gems
					)
				end

				for gem_idx, req_gem in ipairs(req_group.gems) do
					local app_gem = app_gems[gem_idx]
					if not app_gem then
						skill_mismatches[#skill_mismatches + 1] = s_format(
							"skill group #%d gem #%d (%s) was dropped during CalcSetup",
							req_g_idx, gem_idx, tostring(req_gem.gem_id or req_gem.skill_id or req_gem.name_spec or "unknown")
						)
					else
						local is_unresolved = (app_gem.gemData == nil and app_gem.grantedEffect == nil)
							or (app_gem.errMsg ~= nil)
						if is_unresolved then
							add_unresolved(
								app_idx, gem_idx,
								(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
								app_gem.gemId or req_gem.gem_id, app_gem.skillId or req_gem.skill_id, app_gem.errMsg
							)
						elseif req_gem.gem_id then
							local resolved_game_id = app_gem.gemData and app_gem.gemData.gameId
							local resolved_id = app_gem.gemData and app_gem.gemData.id
							if not app_gem.gemData
								or (resolved_game_id ~= req_gem.gem_id and resolved_id ~= req_gem.gem_id)
							then
								add_unresolved(
									app_idx, gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									req_gem.gem_id, app_gem.skillId or req_gem.skill_id,
									s_format("requested gemId '%s' did not match resolved gem (%s)",
										tostring(req_gem.gem_id), tostring(resolved_game_id or resolved_id or app_gem.skillId or "nil"))
								)
							elseif req_gem.variant_id and app_gem.gemData.variantId ~= req_gem.variant_id then
								add_unresolved(
									app_idx, gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									req_gem.gem_id, app_gem.skillId or req_gem.skill_id,
									s_format("requested variantId '%s' did not match resolved variantId '%s'",
										tostring(req_gem.variant_id), tostring(app_gem.gemData.variantId))
								)
							end
						elseif req_gem.skill_id then
							if app_gem.skillId ~= req_gem.skill_id then
								add_unresolved(
									app_idx, gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									nil, req_gem.skill_id,
									s_format("requested skillId '%s' did not match applied skillId '%s'",
										tostring(req_gem.skill_id), tostring(app_gem.skillId))
								)
							end
						end

						if req_gem.level ~= nil and not app_gem.fromItem and not app_gem.fromTree then
							if app_gem.level ~= req_gem.level then
								skill_mismatches[#skill_mismatches + 1] = s_format(
									"skill group #%d gem #%d ('%s') level clamped: requested %d, applied %s",
									req_g_idx, gem_idx, tostring(app_gem.nameSpec or req_gem.gem_id or req_gem.skill_id or ""),
									req_gem.level, tostring(app_gem.level)
								)
							end
						end
					end
				end
			end
		end
	end

	if requested and requested.mutated_gem then
		local mg = requested.mutated_gem
		local grp = applied_groups[mg.group_index]
		local inst = grp and grp.gemList and grp.gemList[mg.gem_index]
		if not inst then
			skill_mismatches[#skill_mismatches + 1] = s_format(
				"mutated gem at group #%d index #%d missing after rebuild", mg.group_index, mg.gem_index
			)
		else
			if mg.gem_id then
				local resolved_game_id = inst.gemData and inst.gemData.gameId
				local resolved_id = inst.gemData and inst.gemData.id
				if not inst.gemData or (resolved_game_id ~= mg.gem_id and resolved_id ~= mg.gem_id) then
					add_unresolved(
						mg.group_index, mg.gem_index, inst.nameSpec or "", mg.gem_id, inst.skillId,
						s_format("mutated gemId '%s' did not survive rebuild (applied=%s)",
							tostring(mg.gem_id), tostring(resolved_game_id or resolved_id or inst.skillId or "nil"))
					)
				end
			end
			if mg.level ~= nil and not inst.fromItem and not inst.fromTree and inst.level ~= mg.level then
				skill_mismatches[#skill_mismatches + 1] = s_format(
					"mutated gem #%d.%d ('%s') level clamped: requested %d, applied %s",
					mg.group_index, mg.gem_index, tostring(inst.nameSpec or mg.gem_id or ""),
					mg.level, tostring(inst.level)
				)
			end
		end
	end

	for group_index, socket_group in ipairs(applied_groups) do
		local req_group = requested and requested.skill_gems and requested.skill_gems[group_index]
		for gem_index, gem_instance in ipairs(socket_group.gemList or {}) do
			local is_unresolved = (gem_instance.gemData == nil and gem_instance.grantedEffect == nil)
				or (gem_instance.errMsg ~= nil)
			if is_unresolved then
				local req_gem = req_group and req_group[gem_index]
				add_unresolved(
					group_index, gem_index,
					(gem_instance.nameSpec ~= "" and gem_instance.nameSpec) or (req_gem and req_gem.name_spec) or "",
					gem_instance.gemId or (req_gem and req_gem.gem_id) or nil,
					gem_instance.skillId or (req_gem and req_gem.skill_id) or nil,
					gem_instance.errMsg
				)
			end
		end
	end

	local unequipped_items = json_array()
	local rune_mismatches = json_array()
	local config_mismatches = json_array()
	local function add_unequipped(slot_name, iid, reason)
		unequipped_items[#unequipped_items + 1] = { slot = slot_name, item_id = iid, reason = reason }
	end

	if requested then
		for _, iid in ipairs(requested.item_ids or {}) do
			if not items_tab.items[iid] then
				add_unequipped("", iid, "item failed to parse (unknown base or invalid raw text)")
			end
		end
		for _, entry in ipairs(requested.slots or {}) do
			local slot_name, iid = entry.slot, entry.item_id
			local slot = items_tab.slots[slot_name]
			local item = items_tab.items[iid]
			local parent_err = slot and parent_slot_socket_error(slot, items_tab, main_mod_db) or nil
			if not slot then
				add_unequipped(slot_name, iid, "unknown item slot name")
			elseif not item then
				add_unequipped(slot_name, iid, "referenced item missing or failed to parse")
			elseif slot.selItemId ~= iid then
				add_unequipped(slot_name, iid, s_format("slot selItemId mismatch (applied=%s)", tostring(slot.selItemId)))
			elseif not items_tab:IsItemValidForSlot(item, slot_name) then
				add_unequipped(slot_name, iid, "item is not valid for slot")
			elseif parent_err then
				add_unequipped(slot_name, iid, parent_err)
			elseif slot_name == "Ring 3" and not (main_mod_db and main_mod_db:Flag(nil, "AdditionalRingSlot")) then
				add_unequipped(slot_name, iid, "Ring 3 requires AdditionalRingSlot")
			elseif slot.weaponSet and slot.weaponSet > weapon_set_count then
				add_unequipped(slot_name, iid, s_format("slot requires weapon set %d, but build only has %d weapon sets", slot.weaponSet, weapon_set_count))
			end
		end
		if requested.sockets then
			for _, node_id in ipairs(sorted_numeric_keys(requested.sockets)) do
				local iid = requested.sockets[node_id]
				local slot_name = "Jewel " .. tostring(node_id)
				local item = items_tab.items[iid]
				if not item then
					add_unequipped(slot_name, iid, "jewel item missing or failed to parse")
				elseif spec.jewels[node_id] ~= iid then
					add_unequipped(slot_name, iid, "jewel not bound to socket in spec.jewels")
				elseif not spec.allocNodes[node_id] then
					add_unequipped(slot_name, iid, "jewel socket passive node is not allocated")
				elseif not items_tab:IsItemValidForSlot(item, slot_name) then
					add_unequipped(slot_name, iid, "jewel is not valid for socket")
				elseif item.jewelData and item.jewelData.limitDisabled then
					add_unequipped(slot_name, iid, s_format("jewel '%s' disabled due to jewel limit (Limited to: %s)", tostring(item.title or item.name or ""), tostring(item.limit or 1)))
				end
			end
		end
		for _, entry in ipairs(requested.rune_slots or {}) do
			local slot_name, rune_name = entry.slot_name, entry.rune_name
			local rune_slot = items_tab.runeSlots and items_tab.runeSlots[slot_name]
			if not rune_slot then
				rune_mismatches[#rune_mismatches + 1] = s_format("unknown rune slot '%s' (requested rune '%s')", tostring(slot_name), tostring(rune_name))
			else
				local sel = rune_slot:GetSelValue()
				local applied_name = (sel and sel.name) or "None"
				if applied_name ~= rune_name then
					rune_mismatches[#rune_mismatches + 1] = s_format("rune slot '%s' mismatch: requested '%s', applied '%s'", tostring(slot_name), tostring(rune_name), tostring(applied_name))
				end
			end
		end
		if requested.config_inputs and build.configTab then
			local config_set = build.configTab.configSets and build.configTab.configSets[build.configTab.activeConfigSetId]
			local var_controls = build.configTab.varControls or {}
			for _, entry in ipairs(requested.config_inputs) do
				local name = entry.name
				if name and name ~= "" and name ~= "customMods" then
					local control = var_controls[name]
					if not control then
						config_mismatches[#config_mismatches + 1] = s_format("unknown config key '%s'", tostring(name))
					elseif not entry.is_placeholder and config_set and config_set.input then
						local applied_val = config_set.input[name]
						if not config_dropdown_value_valid(control, applied_val) then
							config_mismatches[#config_mismatches + 1] = s_format("invalid value '%s' for dropdown config key '%s'", tostring(applied_val), tostring(name))
						end
					end
				end
			end
		end
	end

	local non_default_config, custom_mods = collect_non_default_config()
	local warnings = collect_warnings()
	local coverage
	if coverage_kind then
		coverage = collect_coverage_incremental(coverage_kind, coverage_op, alloc_node_ids)
	else
		coverage = collect_coverage_full(alloc_node_ids)
	end

	return {
		class_id = spec.curClassId,
		class_internal_id = class_internal_id,
		class_name = tostring(spec.curClassName or ""),
		ascend_id = spec.curAscendClassId,
		ascend_internal_id = ascend_internal_id,
		ascend_name = tostring(spec.curAscendClassName or ""),
		level = build.characterLevel,
		identity_mismatches = identity_mismatches,
		kept_passives = kept_passives,
		dropped_passives = dropped_passives,
		weapon_set_mismatches = weapon_set_mismatches,
		illegal_weapon_set_nodes = illegal_weapon_set_nodes,
		attribute_choices = attribute_choices,
		unassigned_attribute_nodes = unassigned_attribute_nodes,
		attribute_override_mismatches = attribute_override_mismatches,
		variant_choices = variant_choices,
		variant_override_mismatches = variant_override_mismatches,
		unresolved_gems = unresolved_gems,
		skill_mismatches = skill_mismatches,
		unequipped_items = unequipped_items,
		config_mismatches = config_mismatches,
		rune_mismatches = rune_mismatches,
		non_default_config = non_default_config,
		custom_mods = custom_mods,
		warnings = warnings,
		coverage = coverage,
	}
end

local SCALAR_OUT_BUF = { "{" }
local SCALAR_NF_BUF = { "{" }

local function encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
	local vt = type(v)
	if vt == "number" then
		if v ~= v then
			nf_buf[nf_idx + 1] = get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"nan"'
			return out_idx, nf_idx + 2
		elseif v >= m_huge then
			nf_buf[nf_idx + 1] = get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"inf"'
			return out_idx, nf_idx + 2
		elseif v <= -m_huge then
			nf_buf[nf_idx + 1] = get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"-inf"'
			return out_idx, nf_idx + 2
		else
			out_buf[out_idx + 1] = get_json_key_colon(k, out_idx > 1)
			out_buf[out_idx + 2] = tostring(v)
			return out_idx + 2, nf_idx
		end
	elseif vt == "boolean" then
		out_buf[out_idx + 1] = get_json_key_colon(k, out_idx > 1)
		out_buf[out_idx + 2] = v and "true" or "false"
		return out_idx + 2, nf_idx
	elseif vt == "string" then
		out_buf[out_idx + 1] = get_json_key_colon(k, out_idx > 1)
		out_buf[out_idx + 2] = encode_json_string(v)
		return out_idx + 2, nf_idx
	end
	return out_idx, nf_idx
end

local function encode_scalar_map_pair(tbl, filter_keys)
	if type(tbl) ~= "table" then return json_raw("{}"), json_raw("{}") end
	local out_buf, out_idx, nf_buf, nf_idx = SCALAR_OUT_BUF, 1, SCALAR_NF_BUF, 1
	if filter_keys then
		for i = 1, #filter_keys do
			local k = filter_keys[i]
			local v = tbl[k]
			if v ~= nil then
				out_idx, nf_idx = encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
			end
		end
	else
		for k, v in pairs(tbl) do
			if type(k) == "string" then
				out_idx, nf_idx = encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
			end
		end
	end
	out_buf[out_idx + 1] = "}"
	nf_buf[nf_idx + 1] = "}"
	return json_raw(t_concat(out_buf, "", 1, out_idx + 1)), json_raw(t_concat(nf_buf, "", 1, nf_idx + 1))
end

local function normalize_output_keys(raw_keys)
	if type(raw_keys) ~= "table" then return nil end
	local seen, out = {}, {}
	for i = 1, #raw_keys do
		local k = raw_keys[i]
		if type(k) == "string" and not seen[k] then
			seen[k] = true
			out[#out + 1] = k
		end
	end
	return out
end

local function serialize_skill_dps(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then return out end
	for _, entry in ipairs(tbl) do
		if type(entry) == "table" then
			local dps = entry.dps
			if type(dps) ~= "number" or dps ~= dps or dps >= m_huge or dps <= -m_huge then dps = 0 end
			out[#out + 1] = {
				name = tostring(entry.name or ""), dps = dps, count = tonumber(entry.count) or 1,
				trigger = entry.trigger and tostring(entry.trigger) or nil,
				skill_part = entry.skillPart and tostring(entry.skillPart) or nil,
				source = entry.source and tostring(entry.source) or nil,
			}
		end
	end
	return out
end

local function serialize_output_table(output_tbl, filter_keys, include_skill_dps, include_minion_outputs)
	local scalars, non_finite = encode_scalar_map_pair(output_tbl, filter_keys)
	local skill_dps = (include_skill_dps == false) and json_array() or serialize_skill_dps(output_tbl and output_tbl.SkillDPS)
	local minion_outputs = nil
	if include_minion_outputs ~= false and output_tbl and type(output_tbl.Minion) == "table" then
		minion_outputs = encode_scalar_map_pair(output_tbl.Minion, filter_keys)
	end
	return scalars, non_finite, skill_dps, minion_outputs
end

local function is_ws_condition_tag(tag)
	return type(tag) == "table" and tag.type == "Condition" and type(tag.var) == "string" and tag.var:sub(1, 9) == "WeaponSet"
end

local function node_has_ws_conditions(node)
	local mod_list = node and node.modList
	if not mod_list then return false end
	for i = 1, #mod_list do
		local mod = mod_list[i]
		if type(mod) == "table" then
			for j = 1, #mod do
				if is_ws_condition_tag(mod[j]) then return true end
			end
		end
	end
	return false
end

local function snapshot_node_ws_conditions(node, alloc_mode)
	if not node_has_ws_conditions(node) then
		return alloc_mode ~= 0 and false or nil
	end
	local snap, mod_list = {}, node.modList
	for i = 1, #mod_list do
		local mod = mod_list[i]
		if type(mod) == "table" then
			local ws_vars = {}
			for j = 1, #mod do
				if is_ws_condition_tag(mod[j]) then ws_vars[#ws_vars + 1] = mod[j].var end
			end
			snap[i] = ws_vars
		end
	end
	return snap
end

local function restore_node_ws_conditions(node, snap)
	if snap == nil or not node or not node.modList then return end
	local mod_list = node.modList
	for i = 1, #mod_list do
		local mod = mod_list[i]
		if type(mod) == "table" and (snap == false or snap[i]) then
			for j = #mod, 1, -1 do
				if is_ws_condition_tag(mod[j]) then table.remove(mod, j) end
			end
			if snap ~= false then
				local saved_vars = snap[i]
				for k = 1, #saved_vars do mod[#mod + 1] = { type = "Condition", var = saved_vars[k] } end
			end
		end
	end
end

local FULL_DPS_ACCELERATE = { nodeAlloc = true, requirementsItems = true, requirementsGems = true, skills = true, everything = true }

local function has_full_dps_groups()
	local groups = build and build.skillsTab and build.skillsTab.socketGroupList
	if not groups then return false end
	for i = 1, #groups do
		if groups[i] and groups[i].enabled ~= false and groups[i].includeInFullDPS then return true end
	end
	return false
end

local function run_delta_calc(calcs, override, use_full_dps, skip_ehp, run_full_dps, want_req_warnings)
	wipe_calculator_cache()
	local env, cached_player_db, cached_enemy_db, cached_minion_db = calcs.initEnv(build, "CALCULATOR", override)
	env.triggerSourceCache = {}
	calcs.perform(env, skip_ehp)
	local main_out = env.player.output
	local req_warnings = want_req_warnings and collect_requirement_warnings(main_out) or nil
	if use_full_dps and run_full_dps then
		local full_dps = calcs.calcFullDPS(build, "CALCULATOR", override, {
			cachedPlayerDB = cached_player_db, cachedEnemyDB = cached_enemy_db, cachedMinionDB = cached_minion_db,
			env = env, accelerate = FULL_DPS_ACCELERATE, triggerSourceCache = env.triggerSourceCache,
		})
		if #full_dps.skills > 0 or (build.calcsTab.mainOutput and build.calcsTab.mainOutput.FullDPS ~= nil) then
			main_out.SkillDPS, main_out.FullDPS, main_out.FullDotDPS = full_dps.skills, full_dps.combinedDPS, full_dps.TotalDotDPS
		end
	end
	return main_out, req_warnings
end

local function resolve_gem_data(gem_id, variant_id)
	if not gem_id or gem_id == "" then return nil end
	local direct = build.data.gems[gem_id]
	if direct then return (not variant_id or direct.variantId == variant_id) and direct or nil end
	local by_game = build.data.gemsByGameId[gem_id]
	if by_game then
		if variant_id then return by_game[variant_id] end
		local keys = sorted_keys(by_game)
		return #keys > 0 and by_game[keys[1]] or nil
	end
	return nil
end

local function resolve_gem_or_skill(gem_id, variant_id)
	local gem_data = resolve_gem_data(gem_id, variant_id)
	if gem_data then return gem_data, nil end
	if not variant_id and build.data and build.data.skills then
		local granted = build.data.skills[gem_id]
		if granted then
			local mapped = build.data.gemForSkill and build.data.gemForSkill[granted]
			if mapped and build.data.gems[mapped] then return build.data.gems[mapped], nil end
			return nil, granted
		end
	end
	return nil, nil
end

local function make_gem_instance(gem_data, granted_only, opts, attach_support_effect)
	local level = opts.level or (gem_data and gem_data.naturalMaxLevel) or 20
	local quality = opts.quality or 0
	local enabled = (opts.enabled == nil) and true or (not not opts.enabled)
	local inst = {
		gemId = gem_data and gem_data.id or nil,
		skillId = gem_data and gem_data.grantedEffectId or (granted_only and granted_only.id) or nil,
		nameSpec = (gem_data and (gem_data.nameSpec or gem_data.name)) or (granted_only and granted_only.name) or "",
		gemData = gem_data, grantedEffect = gem_data and nil or granted_only, errMsg = nil,
		level = level, quality = quality, enabled = enabled, enableGlobal1 = true, enableGlobal2 = false,
		count = opts.count or 1, corrupted = false, corruptLevel = 0,
		statSet = {}, statSetCalcs = {}, skillMinionSkillStatSetIndexLookup = {}, skillMinionSkillStatSetIndexLookupCalcs = {},
	}
	if attach_support_effect and enabled then
		local primary_granted = (gem_data and gem_data.grantedEffect) or granted_only
		if primary_granted and primary_granted.support then
			inst.supportEffect = { grantedEffect = primary_granted, level = level, quality = quality, srcInstance = inst, gemData = gem_data }
		end
	end
	return inst
end

local should_exit = false
local handlers = {}

handlers.shutdown = function()
	should_exit = true
	return { status = "bye" }
end

handlers.load = function(params)
	if type(params.xml) ~= "string" or params.xml == "" then
		rpc_error("INVALID_REQUEST", "load requires non-empty string field 'xml'")
	end

	local requested, db_xml = extract_requested_from_xml(params.xml)

	if launch then
		launch.promptMsg = nil
	end
	if main and main.popups then
		wipeTable(main.popups)
	end
	ensure_calcs_tab_patched()
	wipe_all_caches()

	main:CallMode("Shutdown")
	main.newMode = nil
	main.newModeArgs = nil
	main.mode = "BUILD"

	local orig_parse_xml = common.xml.ParseXML
	common.xml.ParseXML = function(text)
		if text == params.xml then
			return db_xml, nil
		end
		return orig_parse_xml(text)
	end
	local ok_init, init_err = xpcall(function()
		build:Init(false, "poe2lab", params.xml)
	end, debug.traceback)
	common.xml.ParseXML = orig_parse_xml
	if not ok_init then
		error(init_err, 0)
	end
	check_pob_errors()

	if main.newMode and main.newMode ~= "BUILD" then
		main.newMode = nil
		rpc_error("LOAD_ERROR", "build:Init exited BUILD mode")
	end
	if not main or main.mode ~= "BUILD" or not build or not build.targetVersion or not build.spec then
		rpc_error("LOAD_ERROR", "build:Init did not enter active BUILD mode")
	end

	local init_level = math.max(1, math.min(100, requested.level or main.defaultCharLevel or 1))
	if build.buildFlag or (build.characterLevelAutoMode and build.characterLevel ~= init_level) then
		rebuild_and_refresh()
	end

	current_state_id = current_state_id + 1
	local applied_state = collect_applied_state(requested)
	if collectgarbage("count") > 300 * 1024 then
		collectgarbage("collect")
	end
	return {
		state_id = current_state_id,
		applied_state = applied_state,
	}
end

local function snapshot_group_weapon_sets()
	local snap = {}
	if build and build.skillsTab and build.skillsTab.socketGroupList then
		for i, grp in ipairs(build.skillsTab.socketGroupList) do
			snap[i] = grp.usingSkillSet
		end
	end
	return snap
end

local function restore_group_weapon_sets(snap)
	if not snap or not build or not build.skillsTab or not build.skillsTab.socketGroupList then
		return
	end
	for i, grp in ipairs(build.skillsTab.socketGroupList) do
		grp.usingSkillSet = snap[i]
	end
end

local COST_POOL_PAIRS = {
	{ "LifeUnreserved", "LifeCost" }, { "ManaUnreserved", "ManaCost" }, { "Rage", "RageCost" },
	{ "Ward", "WardCost" }, { "EnergyShield", "ESCost" },
}
local PCT_COST_POOL_PAIRS = {
	{ "LifeUnreservedPercent", "LifePercentCost" }, { "ManaUnreservedPercent", "ManaPercentCost" },
}

local function populate_env_cost_warnings(env)
	local calcs, mode, output = build.calcsTab.calcs, env.mode, env.player.output
	local cache = GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData[mode]
	if not cache then return end
	for _, skill in ipairs(env.player.activeSkillList or {}) do
		local uuid = cacheSkillUUID(skill, env)
		local group = skill.socketGroup
		local deferred = group and group.source == "Default Attack" and #group.gemList == 1
			and not group.includeInFullDPS and group.usingSkillSet ~= env.weaponSet
		if not deferred and not cache[uuid] then calcs.buildActiveSkill(env, mode, skill, uuid) end
		local cached = cache[uuid]
		if cached and (not skill.triggeredBy or skill.triggeredBy.grantedEffect.id ~= "SupportBlasphemyPlayer") then
			output.EnergyShieldProtectsMana = env.modDB:Flag(nil, "EnergyShieldProtectsMana")
			local cached_out = cached.Env.player.output
			local skill_name = skill.activeEffect.grantedEffect.name
			for _, pair in ipairs(COST_POOL_PAIRS) do
				local pool, cost_resource = pair[1], pair[2]
				local cached_cost = cached_out[cost_resource]
				if cached_cost then
					local total_pool = (output.EnergyShieldProtectsMana and cost_resource == "ManaCost" and output.EnergyShield or 0) + (output[pool] or 0)
					if total_pool < cached_cost then
						local raw_pool = pool:gsub("Unreserved$", "")
						local res = cached.Env.player.mainSkill and cached.Env.player.mainSkill.skillData[raw_pool .. "ReservedPercent"]
						if not res or (total_pool + math.ceil((output[raw_pool] or 0) * res / 100)) < cached_cost then
							if env.player.mainSkill and env.player.mainSkill.activeEffect.grantedEffect.name == skill_name then
								output[cost_resource .. "Warning"] = true
							end
							local wl = output[cost_resource .. "WarningList"]
							if not wl then wl = {}; output[cost_resource .. "WarningList"] = wl end
							wl[#wl + 1] = skill_name
						end
					end
					output.EternalLifeWarning = output.EternalLifeWarning
						or (env.modDB:Flag(nil, "EternalLife") and cost_resource == "LifeCost" and cached_cost > 0 and (output.EnergyShieldRecoveryCap or 0) > 0)
				end
			end
			for _, pair in ipairs(PCT_COST_POOL_PAIRS) do
				local cached_cost = cached_out[pair[2]]
				if cached_cost and (output[pair[1]] or 0) < cached_cost then
					local wl = output[pair[2] .. "PercentCostWarningList"]
					if not wl then wl = {}; output[pair[2] .. "PercentCostWarningList"] = wl end
					wl[#wl + 1] = skill_name
				end
			end
		end
	end
end

local function run_overridden_eval(calcs, override, include_warnings)
	wipe_calculator_cache()
	local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "CALCULATOR", override)
	env.triggerSourceCache = {}
	calcs.perform(env, false)
	local main_out, main_skill, main_minion = env.player.output, env.player.mainSkill, env.minion
	local main_minion_out = main_minion and main_minion.output
	local main_ws, main_sg, main_iw = env.weaponSet, env.mainSocketGroup, env.itemWarnings
	if has_full_dps_groups() then
		local full_dps = calcs.calcFullDPS(build, "CALCULATOR", override, {
			cachedPlayerDB = c_player, cachedEnemyDB = c_enemy, cachedMinionDB = c_minion,
			env = env, accelerate = FULL_DPS_ACCELERATE, triggerSourceCache = env.triggerSourceCache,
		})
		if #full_dps.skills > 0 then
			main_out.SkillDPS, main_out.FullDPS, main_out.FullDotDPS = full_dps.skills, full_dps.combinedDPS, full_dps.TotalDotDPS
		end
	end
	local derived_warnings = json_array()
	if include_warnings then
		env.player.output, env.player.mainSkill, env.minion = main_out, main_skill, main_minion
		if main_minion then main_minion.output = main_minion_out end
		env.weaponSet, env.mainSocketGroup, env.itemWarnings = main_ws, main_sg, main_iw
		populate_env_cost_warnings(env)
		derived_warnings = collect_warnings_for_env(env)
	end
	return { output = main_out, weapon_set = main_ws, main_socket_group = main_sg, warnings = derived_warnings }
end

handlers.eval = function(params)
	require_loaded_state(params)
	local weapon_set = params.weapon_set
	if weapon_set ~= nil and (type(weapon_set) ~= "number" or (weapon_set ~= 1 and weapon_set ~= 2 and weapon_set ~= 3)) then
		rpc_error("INVALID_REQUEST", "weapon_set must be 1, 2, or 3")
	end
	local main_socket_group = params.main_socket_group
	if main_socket_group ~= nil then
		local group_count = #(build.skillsTab.socketGroupList or {})
		if type(main_socket_group) ~= "number" or main_socket_group < 1 or (group_count > 0 and main_socket_group > group_count) then
			rpc_error("INVALID_REQUEST", s_format("main_socket_group %s out of range (1..%d)", tostring(main_socket_group), group_count))
		end
	end

	local include_coverage = (params.include_coverage ~= false)
	local include_warnings = (params.include_warnings ~= false)
	local filter_keys = normalize_output_keys(params.output_keys)
	local main_env = build.calcsTab.mainEnv
	local active_item_set = build.itemsTab and build.itemsTab.activeItemSet
	local base_active_ws = active_item_set and active_item_set.weaponSet or 1
	local resolved_ws = weapon_set or (main_env and main_env.weaponSet) or 1
	local resolved_group = main_socket_group or (main_env and main_env.mainSocketGroup) or build.mainSocketGroup or 1
	local output_tbl, warnings

	if (weapon_set == nil and main_socket_group == nil)
		or (main_env and resolved_ws == main_env.weaponSet and resolved_group == main_env.mainSocketGroup
			and (weapon_set == nil or base_active_ws == weapon_set))
	then
		output_tbl = build.calcsTab.mainOutput
		warnings = include_warnings and collect_warnings() or json_array()
	else
		local override = { weaponSet = weapon_set, mainSocketGroup = main_socket_group }
		local saved_group_ws = snapshot_group_weapon_sets()
		local prev_active_ws = active_item_set and active_item_set.weaponSet
		if weapon_set ~= nil and active_item_set then active_item_set.weaponSet = weapon_set end
		local ok_eval, eval_res = xpcall(run_overridden_eval, debug.traceback, build.calcsTab.calcs, override, include_warnings)
		if active_item_set then active_item_set.weaponSet = prev_active_ws end
		restore_group_weapon_sets(saved_group_ws)
		wipe_calculator_cache()
		if not ok_eval then error(eval_res, 0) end
		check_pob_errors()
		output_tbl = eval_res.output
		resolved_ws = eval_res.weapon_set or resolved_ws
		resolved_group = eval_res.main_socket_group or resolved_group
		warnings = eval_res.warnings
	end

	local outputs, non_finite, skill_dps, minion_outputs =
		serialize_output_table(output_tbl, filter_keys, params.include_skill_dps ~= false, params.include_minion_outputs ~= false)
	local resp = {
		state_id = current_state_id, weapon_set = resolved_ws, main_socket_group = resolved_group,
		outputs = outputs, non_finite_outputs = non_finite, skill_dps = skill_dps,
		minion_outputs = minion_outputs, warnings = warnings,
	}
	if include_coverage then resp.coverage = get_cached_coverage_raw() end
	return resp
end

handlers.valid_slots = function(params)
	require_loaded_state(params)

	if type(params.item_raw) ~= "string" or params.item_raw == "" then
		rpc_error("INVALID_ITEM", "valid_slots requires non-empty string field 'item_raw'")
	end
	local item = new("Item"):Item(params.item_raw)
	if not item or not item.base then
		rpc_error("INVALID_ITEM", "failed to parse item_raw")
	end

	local items_tab = build.itemsTab
	items_tab:UpdateSockets()
	local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
	local weapon_set_count = items_tab:GetWeaponSetCount(main_mod_db)
	local has_ring3 = not not (main_mod_db and main_mod_db:Flag(nil, "AdditionalRingSlot"))

	local valid_slots = json_array()
	for _, slot in ipairs(items_tab.orderedSlots or {}) do
		local slot_name = slot.slotName
		local eligible = not slot.inactive
		if eligible and slot.weaponSet and slot.weaponSet > weapon_set_count then eligible = false end
		if eligible and slot_name == "Ring 3" and not has_ring3 then eligible = false end
		if eligible and slot.nodeId and not (build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId]) then eligible = false end
		if eligible and slot.parentSlot and parent_slot_socket_error(slot, items_tab, main_mod_db) ~= nil then eligible = false end
		if eligible and items_tab:IsItemValidForSlot(item, slot_name) then
			valid_slots[#valid_slots + 1] = slot_name
		end
	end

	return {
		state_id = current_state_id,
		item_name = tostring(item.name or item.title or ""),
		base_name = tostring(item.baseName or ""),
		item_type = tostring(item.type or ""),
		sub_type = item.base and item.base.subType and tostring(item.base.subType) or nil,
		rarity = tostring(item.rarity or ""),
		is_two_handed = not not (item.base and item.base.tags and item.base.tags.twohand),
		valid_slots = valid_slots,
		item_coverage = inspect_item_coverage(item, ""),
	}
end

handlers.delta = function(params)
	require_loaded_state(params)
	if type(params.overrides) ~= "table" then
		rpc_error("INVALID_REQUEST", "delta requires array field 'overrides'")
	end

	local filter_keys = normalize_output_keys(params.output_keys)
	local include_skill_dps = (params.include_skill_dps ~= false)
	local include_minion_outputs = (params.include_minion_outputs ~= false)
	local default_req_warnings = not not params.include_requirement_warnings
	local calcs, base_has_full_dps, results = build.calcsTab.calcs, has_full_dps_groups(), json_array()
	local items_tab = build.itemsTab
	local main_env = build.calcsTab and build.calcsTab.mainEnv
	local main_mod_db = main_env and main_env.modDB
	local active_item_set = items_tab and items_tab.activeItemSet
	local describe_stats = build.data and build.data.describeStats
	local skill_stat_map = (build.data and build.data.skillStatMap) or {}
	local include_alt_quality = current_include_alt_quality()

	for idx, entry in ipairs(params.overrides) do
		if type(entry) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d must be an object", idx)) end
		local override, pending_add_nodes, rep_item_coverage = {}, nil, nil
		local extra_parsed_mods, extra_mods_coverage, pending_enemy_is_boss, pending_swap_gem, swap_gem_coverage = nil, nil, nil, nil, nil
		local remove_id_set = nil

		if entry.remove_nodes then
			if type(entry.remove_nodes) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d: remove_nodes must be an array", idx)) end
			override.removeNodes, remove_id_set = {}, {}
			for _, nid in ipairs(entry.remove_nodes) do
				local node = build.spec.nodes[nid]
				if not node then rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown remove node_id %s", idx, tostring(nid))) end
				override.removeNodes[node], override.removeNodes[node.id], remove_id_set[nid] = true, true, true
			end
		end

		if entry.add_nodes then
			if type(entry.add_nodes) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d: add_nodes must be an array", idx)) end
			local add_id_set = nil
			override.addNodes, pending_add_nodes = {}, {}
			for _, add_spec in ipairs(entry.add_nodes) do
				local nid, alloc_mode, attr_choice
				if type(add_spec) == "number" then nid, alloc_mode = add_spec, 0
				elseif type(add_spec) == "table" then nid, alloc_mode, attr_choice = add_spec.node_id, add_spec.alloc_mode or 0, add_spec.attribute
				else rpc_error("INVALID_OVERRIDE", s_format("override #%d: invalid add_nodes element", idx)) end
				if alloc_mode ~= 0 and alloc_mode ~= 1 and alloc_mode ~= 2 and alloc_mode ~= 3 then
					rpc_error("INVALID_OVERRIDE", s_format("override #%d: invalid alloc_mode %s", idx, tostring(alloc_mode)))
				end
				local node = build.spec.nodes[nid]
				if not node then rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown add node_id %s", idx, tostring(nid))) end
				local target_node = node
				if attr_choice ~= nil then
					if type(attr_choice) ~= "string" or attr_choice == "" then
						rpc_error("INVALID_OVERRIDE", s_format("override #%d: attribute must be a non-empty string", idx))
					end
					if not add_id_set then
						add_id_set = {}
						for _, s in ipairs(entry.add_nodes) do
							local sid = (type(s) == "number") and s or (type(s) == "table" and s.node_id)
							if sid ~= nil then add_id_set[sid] = true end
						end
					end
					local tree_node = build.spec.tree.nodes[nid]
					if not tree_node or not tree_node.isAttribute then
						rpc_error("INVALID_OVERRIDE", s_format("override #%d: node %d is not a generic attribute node", idx, nid))
					end
					local attr_index = build.spec:GetAttributeIndexForNodeId(nid, attr_choice)
					if attr_index == 0 or not tree_node.options or not tree_node.options[attr_index] then
						rpc_error("INVALID_OVERRIDE", s_format("override #%d: attribute '%s' is not valid for node %d", idx, attr_choice, nid))
					end
					local option = tree_node.options[attr_index]
					if not is_option_unlocked(option, build.spec.allocNodes, add_id_set) then
						rpc_error("INVALID_OVERRIDE", s_format("override #%d: attribute '%s' is locked for node %d", idx, attr_choice, nid))
					end
					target_node = option
				end
				if not build.spec.allocNodes[nid] or (remove_id_set and remove_id_set[nid]) then
					pending_add_nodes[#pending_add_nodes + 1] = { node = target_node, alloc_mode = alloc_mode }
				end
			end
		end

		if entry.rep_slot_name ~= nil then
			local slot_name = tostring(entry.rep_slot_name)
			local slot = items_tab.slots[slot_name]
			if not slot then rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown rep_slot_name '%s'", idx, slot_name)) end
			override.repSlotName = slot_name
			if entry.rep_item_raw ~= nil then
				if type(entry.rep_item_raw) ~= "string" or entry.rep_item_raw == "" then
					rpc_error("INVALID_ITEM", s_format("override #%d: rep_item_raw must be a non-empty string", idx))
				end
				local new_item = new("Item"):Item(entry.rep_item_raw)
				if not new_item or not new_item.base then
					rpc_error("INVALID_ITEM", s_format("override #%d: failed to parse rep_item_raw", idx))
				end
				if not items_tab:IsItemValidForSlot(new_item, slot_name) then
					rpc_error("INVALID_ITEM", s_format("override #%d: item '%s' (%s) is not valid for slot '%s'",
						idx, tostring(new_item.name or new_item.baseName or ""), tostring(new_item.type or ""), slot_name))
				end
				local parent_err = parent_slot_socket_error(slot, items_tab, main_mod_db)
				if parent_err then rpc_error("INVALID_ITEM", s_format("override #%d: %s", idx, parent_err)) end
				override.repItem = new_item
				rep_item_coverage = inspect_item_coverage(new_item, slot_name)
			else
				override.repItem = nil
			end
		end

		if entry.toggle_flask ~= nil then
			local slot_name = tostring(entry.toggle_flask)
			local slot = items_tab.slots[slot_name]
			if not slot then rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown flask slot '%s'", idx, slot_name)) end
			local item = (override.repSlotName == slot_name) and override.repItem or items_tab.items[slot.selItemId]
			if not item then rpc_error("INVALID_OVERRIDE", s_format("override #%d: no flask equipped in '%s'", idx, slot_name)) end
			override.toggleFlask = item
		end
		if entry.toggle_charm ~= nil then
			local slot_name = tostring(entry.toggle_charm)
			local slot = items_tab.slots[slot_name]
			if not slot then rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown charm slot '%s'", idx, slot_name)) end
			local item = (override.repSlotName == slot_name) and override.repItem or items_tab.items[slot.selItemId]
			if not item then rpc_error("INVALID_OVERRIDE", s_format("override #%d: no charm equipped in '%s'", idx, slot_name)) end
			override.toggleCharm = item
		end
		if entry.weapon_set ~= nil then
			local ws = entry.weapon_set
			if ws ~= 1 and ws ~= 2 and ws ~= 3 then rpc_error("INVALID_OVERRIDE", s_format("override #%d: invalid weapon_set %s", idx, tostring(ws))) end
			override.weaponSet = ws
		end
		if entry.main_socket_group ~= nil then
			local msg, gc = entry.main_socket_group, #(build.skillsTab.socketGroupList or {})
			if type(msg) ~= "number" or msg < 1 or (gc > 0 and msg > gc) then
				rpc_error("INVALID_OVERRIDE", s_format("override #%d: main_socket_group %s out of range", idx, tostring(msg)))
			end
			override.mainSocketGroup = msg
		end
		if entry.conditions ~= nil then
			if type(entry.conditions) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d: conditions must be an array", idx)) end
			override.conditions = entry.conditions
		end
		if entry.enemy_is_boss ~= nil then
			if type(entry.enemy_is_boss) ~= "string" or entry.enemy_is_boss == "" then
				rpc_error("INVALID_OVERRIDE", s_format("override #%d: enemy_is_boss must be a non-empty string", idx))
			end
			local boss_ctrl = build.configTab and build.configTab.varControls and build.configTab.varControls.enemyIsBoss
			if not config_dropdown_value_valid(boss_ctrl, entry.enemy_is_boss) then
				rpc_error("INVALID_OVERRIDE", s_format("override #%d: invalid enemy_is_boss '%s'", idx, entry.enemy_is_boss))
			end
			pending_enemy_is_boss = entry.enemy_is_boss
		end
		if entry.swap_gem ~= nil then
			local sg = entry.swap_gem
			if type(sg) ~= "table" or type(sg.group_index) ~= "number" or type(sg.gem_index) ~= "number" then
				rpc_error("INVALID_OVERRIDE", s_format("override #%d: swap_gem requires numeric group_index and gem_index", idx))
			end
			local group = build.skillsTab and build.skillsTab.socketGroupList and build.skillsTab.socketGroupList[sg.group_index]
			if not group then rpc_error("INVALID_OVERRIDE", s_format("override #%d: socket group %d does not exist", idx, sg.group_index)) end
			if group.source ~= nil and sg.gem_index == 1 then rpc_error("INVALID_OVERRIDE", s_format("override #%d: cannot modify granted skill at gem_index 1", idx)) end
			if group.noSupports and sg.gem_index > 1 then rpc_error("INVALID_OVERRIDE", s_format("override #%d: socket group %d does not accept support gems", idx, sg.group_index)) end
			local gem_inst = nil
			if sg.gem_id == nil then
				if sg.gem_index < 1 or sg.gem_index > #group.gemList then
					rpc_error("INVALID_OVERRIDE", s_format("override #%d: gem_index %d out of range for removal", idx, sg.gem_index))
				end
			else
				if sg.gem_index < 1 or sg.gem_index > #group.gemList + 1 then
					rpc_error("INVALID_OVERRIDE", s_format("override #%d: gem_index %d out of range", idx, sg.gem_index))
				end
				local gem_data, granted_only = resolve_gem_or_skill(tostring(sg.gem_id), sg.variant_id)
				if not gem_data and not granted_only then
					rpc_error("INVALID_OVERRIDE", s_format("override #%d: unknown gem_id '%s'", idx, tostring(sg.gem_id)))
				end
				gem_inst = make_gem_instance(gem_data, granted_only, sg, true)
			end
			pending_swap_gem = {
				group = group, group_index = sg.group_index, gem_index = sg.gem_index,
				gem_inst = gem_inst, slot_name = sg.slot_name, include_coverage = not not entry.include_swap_gem_coverage,
			}
		end
		if entry.extra_mods ~= nil then
			if type(entry.extra_mods) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d: extra_mods must be an array of strings", idx)) end
			extra_parsed_mods = {}
			local unparsed_extra, partial_extra = json_array(), json_array()
			for m_idx, raw_line in ipairs(entry.extra_mods) do
				if type(raw_line) ~= "string" then rpc_error("INVALID_OVERRIDE", s_format("override #%d: extra_mods[%d] must be a string", idx, m_idx)) end
				local stripped = StripEscapes(raw_line):match("^%s*(.-)%s*$")
				if stripped ~= "" then
					local mods, extra = modLib.parseMod(stripped)
					if mods and #mods > 0 and not extra then
						for _, m in ipairs(mods) do
							if m then extra_parsed_mods[#extra_parsed_mods + 1] = modLib.setSource(m, "Custom:DeltaProbe") end
						end
					elseif mods and #mods > 0 and extra then
						partial_extra[#partial_extra + 1] = { line = stripped, extra = tostring(extra) }
					else
						unparsed_extra[#unparsed_extra + 1] = stripped
					end
				end
			end
			if #unparsed_extra > 0 or #partial_extra > 0 then
				extra_mods_coverage = { slot = "extra_mods", item_id = nil, name = "extra_mods", unparsed_lines = unparsed_extra, partial_lines = partial_extra }
			end
		end

		local use_full_dps, skip_ehp = (entry.use_full_dps ~= false), not not entry.skip_ehp
		local want_req_warnings = (entry.include_requirement_warnings ~= nil) and (not not entry.include_requirement_warnings) or default_req_warnings

		local saved_nodes = nil
		if pending_add_nodes and #pending_add_nodes > 0 then
			saved_nodes = {}
			for i = 1, #pending_add_nodes do
				local pending = pending_add_nodes[i]
				local target_node = pending.node
				saved_nodes[i] = { node = target_node, prev_alloc_mode = rawget(target_node, "allocMode"), prev_ws_conds = snapshot_node_ws_conditions(target_node, pending.alloc_mode) }
				target_node.allocMode = pending.alloc_mode
				override.addNodes[target_node] = true
			end
		end

		local saved_group_ws, prev_active_ws = nil, active_item_set and active_item_set.weaponSet
		if override.weaponSet ~= nil and active_item_set then
			saved_group_ws = snapshot_group_weapon_sets()
			active_item_set.weaponSet = override.weaponSet
		end

		local saved_boss_state = nil
		if pending_enemy_is_boss ~= nil and build.configTab then
			local cfg_set = build.configTab.configSets[build.configTab.activeConfigSetId]
			if cfg_set and cfg_set.input and cfg_set.input.enemyIsBoss ~= pending_enemy_is_boss then
				local boss_ctrl = build.configTab.varControls and build.configTab.varControls.enemyIsBoss
				local placeholder_snap = {}
				for pk, pv in pairs(cfg_set.placeholder or {}) do placeholder_snap[pk] = pv end
				saved_boss_state = { cfg_set = cfg_set, prev_val = cfg_set.input.enemyIsBoss, boss_ctrl = boss_ctrl, prev_sel = boss_ctrl and boss_ctrl.selIndex, placeholder_snap = placeholder_snap }
				cfg_set.input.enemyIsBoss = pending_enemy_is_boss
				if boss_ctrl then boss_ctrl:SelByValue(pending_enemy_is_boss, "val") end
				build.configTab:BuildModList()
			end
		end

		local prev_config_mod_list = nil
		if extra_parsed_mods and #extra_parsed_mods > 0 and build.configTab then
			prev_config_mod_list = build.configTab.modList
			local probe_list = new("ModList"):ModList()
			probe_list:AddList(prev_config_mod_list)
			for i = 1, #extra_parsed_mods do probe_list:AddMod(extra_parsed_mods[i]) end
			build.configTab.modList = probe_list
		end

		local saved_swap_gem = nil
		if pending_swap_gem then
			local grp, prev_gems = pending_swap_gem.group, {}
			for i = 1, #grp.gemList do prev_gems[i] = grp.gemList[i] end
			local prev_sock_warn = main_env and main_env.itemWarnings and main_env.itemWarnings.socketLimitWarning
			saved_swap_gem = {
				group = grp, prev_gems = prev_gems, prev_slot = grp.slot, prev_label = grp.displayLabel,
				prev_using_set = grp.usingSkillSet, prev_set1 = grp.set1, prev_set2 = grp.set2, prev_set3 = grp.set3,
				had_sock_warn = prev_sock_warn ~= nil, prev_sock_warn_len = prev_sock_warn and #prev_sock_warn or 0,
			}
			if pending_swap_gem.gem_inst == nil then table.remove(grp.gemList, pending_swap_gem.gem_index)
			else grp.gemList[pending_swap_gem.gem_index] = pending_swap_gem.gem_inst end
			if pending_swap_gem.slot_name ~= nil then grp.slot = pending_swap_gem.slot_name end
			build.skillsTab:ProcessSocketGroup(grp)
			if pending_swap_gem.include_coverage and pending_swap_gem.gem_inst then
				local _, cov = inspect_single_gem_coverage(
					pending_swap_gem.group_index, pending_swap_gem.gem_index, pending_swap_gem.gem_inst,
					describe_stats, skill_stat_map, include_alt_quality
				)
				swap_gem_coverage = cov
			end
		end

		local ok_calc, calc_out, req_warnings = xpcall(run_delta_calc, debug.traceback, calcs, override, use_full_dps, skip_ehp, base_has_full_dps, want_req_warnings)

		if saved_swap_gem then
			local grp = saved_swap_gem.group
			for i = #grp.gemList, 1, -1 do grp.gemList[i] = nil end
			for i = 1, #saved_swap_gem.prev_gems do grp.gemList[i] = saved_swap_gem.prev_gems[i] end
			grp.slot, grp.displayLabel, grp.usingSkillSet = saved_swap_gem.prev_slot, saved_swap_gem.prev_label, saved_swap_gem.prev_using_set
			grp.set1, grp.set2, grp.set3 = saved_swap_gem.prev_set1, saved_swap_gem.prev_set2, saved_swap_gem.prev_set3
			build.skillsTab:ProcessSocketGroup(grp)
			if main_env and main_env.itemWarnings then
				if not saved_swap_gem.had_sock_warn then main_env.itemWarnings.socketLimitWarning = nil
				elseif main_env.itemWarnings.socketLimitWarning then
					local sw = main_env.itemWarnings.socketLimitWarning
					for i = #sw, saved_swap_gem.prev_sock_warn_len + 1, -1 do sw[i] = nil end
				end
			end
		end
		if prev_config_mod_list ~= nil and build.configTab then build.configTab.modList = prev_config_mod_list end
		if saved_boss_state then
			local cfg_set = saved_boss_state.cfg_set
			cfg_set.input.enemyIsBoss = saved_boss_state.prev_val
			if saved_boss_state.boss_ctrl then saved_boss_state.boss_ctrl.selIndex = saved_boss_state.prev_sel end
			if cfg_set.placeholder then
				wipeTable(cfg_set.placeholder)
				for pk, pv in pairs(saved_boss_state.placeholder_snap) do cfg_set.placeholder[pk] = pv end
			end
			build.configTab:BuildModList()
		end
		if saved_group_ws ~= nil then
			if active_item_set then active_item_set.weaponSet = prev_active_ws end
			restore_group_weapon_sets(saved_group_ws)
		end
		wipe_calculator_cache()
		if saved_nodes then
			for i = #saved_nodes, 1, -1 do
				local saved = saved_nodes[i]
				saved.node.allocMode = saved.prev_alloc_mode
				restore_node_ws_conditions(saved.node, saved.prev_ws_conds)
			end
		end

		if not ok_calc then error(calc_out, 0) end
		check_pob_errors()

		local outputs, non_finite, skill_dps, minion_outputs = serialize_output_table(calc_out, filter_keys, include_skill_dps, include_minion_outputs)
		local entry_res = {
			outputs = outputs, non_finite_outputs = non_finite, skill_dps = skill_dps, minion_outputs = minion_outputs,
			rep_item_coverage = rep_item_coverage, extra_mods_coverage = extra_mods_coverage, swap_gem_coverage = swap_gem_coverage,
		}
		if req_warnings ~= nil then entry_res.requirement_warnings = req_warnings end
		results[#results + 1] = entry_res
	end

	return { state_id = current_state_id, results = results }
end

local function snapshot_current_tree_expectation()
	local req = {
		nodes = {},
		weapon_sets = {},
		attr_overrides = {},
		variant_overrides = {},
		skill_gems = {},
	}
	for node_id, node in pairs(build.spec.allocNodes) do
		if not (node.isGrantedPassive and node.isFreeAllocate) then
			req.nodes[node_id] = true
			if node.allocMode and node.allocMode ~= 0 then
				req.weapon_sets[node_id] = node.allocMode
			end
		end
	end
	if build.spec.hashOverrides then
		for node_id, ov in pairs(build.spec.hashOverrides) do
			if build.spec.allocNodes[node_id] then
				if ov.isAttribute and ov.dn then
					req.attr_overrides[node_id] = ov.dn
				elseif ov.isMultipleChoiceVariant and ov.variantEffectId then
					req.variant_overrides[node_id] = ov.variantEffectId
				end
			end
		end
	end
	return req
end

handlers.mutate = function(params)
	require_loaded_state(params)

	local op = params.op
	if type(op) ~= "table" or type(op.kind) ~= "string" then
		rpc_error("INVALID_MUTATION", "mutate requires object 'op' with string field 'kind'")
	end

	local kind = op.kind
	local expected = snapshot_current_tree_expectation()

	if kind == "move_node_weapon_set" then
		local node_id = op.node_id
		local ws = op.weapon_set
		if type(node_id) ~= "number" or (ws ~= 0 and ws ~= 1 and ws ~= 2 and ws ~= 3) then
			rpc_error("INVALID_MUTATION", "move_node_weapon_set requires numeric node_id and weapon_set in 0..3")
		end
		local node = build.spec.allocNodes[node_id]
		if not node then
			rpc_error("INVALID_MUTATION", s_format("passive node %d is not allocated", node_id))
		end
		if node.type == "ClassStart" or node.type == "AscendClassStart" then
			rpc_error("INVALID_MUTATION", s_format("start node %d (%s) cannot change weapon set", node_id, tostring(node.dn or node.type)))
		end
		if node.isFreeAllocate or node.isGrantedPassive then
			rpc_error("INVALID_MUTATION", s_format("free/granted node %d (%s) cannot change weapon set", node_id, tostring(node.dn or node.type)))
		end
		if ws > 0 and (node.ascendancyName or node.type == "Keystone" or node.type == "Socket" or node.containJewelSocket or node.isJewelSocket) then
			rpc_error("INVALID_MUTATION", s_format("global node %d (%s) cannot be moved to weapon set %d", node_id, tostring(node.dn or node.type), ws))
		end
		local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
		local weapon_set_count = build.itemsTab:GetWeaponSetCount(main_mod_db)
		if ws > weapon_set_count then
			rpc_error("INVALID_MUTATION", s_format("weapon set %d exceeds available weapon sets (%d)", ws, weapon_set_count))
		end
		node.allocMode = ws
		expected.weapon_sets[node_id] = (ws ~= 0) and ws or nil
		build.spec:BuildAllDependsAndPaths()
		rebuild_and_refresh()
	elseif kind == "set_attribute_choice" then
		local node_id = op.node_id
		local attr = op.attribute
		if type(node_id) ~= "number" or type(attr) ~= "string" then
			rpc_error("INVALID_MUTATION", "set_attribute_choice requires numeric node_id and string attribute")
		end
		if not build.spec.allocNodes[node_id] then
			rpc_error("INVALID_MUTATION", s_format("passive node %d is not allocated", node_id))
		end
		local tree_node = build.spec.tree.nodes[node_id]
		if not tree_node or not tree_node.isAttribute then
			rpc_error("INVALID_MUTATION", s_format("node %d is not a generic attribute node", node_id))
		end
		local attr_index = build.spec:GetAttributeIndexForNodeId(node_id, attr)
		if attr_index == 0 or not tree_node.options or not tree_node.options[attr_index] then
			rpc_error("INVALID_MUTATION", s_format("attribute '%s' is not valid for node %d", attr, node_id))
		end
		if not is_option_unlocked(tree_node.options[attr_index], build.spec.allocNodes, nil) then
			rpc_error("INVALID_MUTATION", s_format("attribute '%s' is locked for node %d", attr, node_id))
		end
		build.spec:SwitchAttributeNode(node_id, attr_index)
		expected.attr_overrides[node_id] = attr
		build.spec:BuildAllDependsAndPaths()
		rebuild_and_refresh()
	elseif kind == "swap_gem" then
		local group_index = op.group_index
		local gem_index = op.gem_index
		if type(group_index) ~= "number" or type(gem_index) ~= "number" then
			rpc_error("INVALID_MUTATION", "swap_gem requires numeric group_index and gem_index (1-based)")
		end
		local group = build.skillsTab.socketGroupList[group_index]
		if not group then
			rpc_error("INVALID_MUTATION", s_format("socket group %d does not exist", group_index))
		end
		if group.source ~= nil and gem_index == 1 then
			rpc_error(
				"INVALID_MUTATION",
				s_format("cannot modify or remove granted skill at gem_index 1 of sourced group %d (source=%s)", group_index, tostring(group.source))
			)
		end
		if group.noSupports and gem_index > 1 then
			rpc_error(
				"INVALID_MUTATION",
				s_format("socket group %d (source=%s) does not accept support gems", group_index, tostring(group.source))
			)
		end
		if op.gem_id == nil then
			if gem_index < 1 or gem_index > #group.gemList then
				rpc_error("INVALID_MUTATION", s_format("gem_index %d out of range for removal (1..%d)", gem_index, #group.gemList))
			end
			table.remove(group.gemList, gem_index)
		else
			if gem_index < 1 or gem_index > #group.gemList + 1 then
				rpc_error("INVALID_MUTATION", s_format("gem_index %d out of range (1..%d)", gem_index, #group.gemList + 1))
			end
			local gem_id = tostring(op.gem_id)
			local gem_data = resolve_gem_data(gem_id, op.variant_id)
			if not gem_data then
				rpc_error(
					"INVALID_MUTATION",
					s_format("unknown gem_id '%s'%s", gem_id, op.variant_id and (" (variant_id='" .. tostring(op.variant_id) .. "')") or "")
				)
			end
			group.gemList[gem_index] = make_gem_instance(gem_data, nil, op, false)
			expected.mutated_gem = {
				group_index = group_index,
				gem_index = gem_index,
				gem_id = gem_data.gameId or gem_data.id,
				level = op.level,
			}
		end
		build.skillsTab:ProcessSocketGroup(group)
		rebuild_and_refresh()
	elseif kind == "set_config" then
		local name = op.name
		if type(name) ~= "string" or name == "" then
			rpc_error("INVALID_MUTATION", "set_config requires non-empty string 'name'")
		end
		local config_set = build.configTab.configSets[build.configTab.activeConfigSetId]
		if not config_set then
			rpc_error("INVALID_MUTATION", "no active config set")
		end
		local control = build.configTab.varControls and build.configTab.varControls[name]
		if not control then
			rpc_error("INVALID_MUTATION", "unknown config key: " .. name)
		end
		if op.value == nil then
			config_set.input[name] = build.configTab.defaultState[name]
		else
			local vt = type(op.value)
			if vt ~= "boolean" and vt ~= "number" and vt ~= "string" then
				rpc_error("INVALID_MUTATION", "set_config value must be boolean, number, string, or null")
			end
			if not config_dropdown_value_valid(control, op.value) then
				rpc_error(
					"INVALID_MUTATION",
					s_format("invalid value '%s' for dropdown config key '%s'", tostring(op.value), name)
				)
			end
			config_set.input[name] = op.value
		end
		build.configTab:UpdateControls()
		build.configTab:BuildModList()
		rebuild_and_refresh()
	else
		rpc_error("INVALID_MUTATION", "unknown mutate op kind: " .. kind)
	end

	current_state_id = current_state_id + 1
	return {
		state_id = current_state_id,
		applied_state = collect_applied_state(expected, kind, op),
	}
end

handlers.save_xml = function(params)
	require_loaded_state(params)
	if build.calcsTab and not build.calcsTab.calcsOutput then
		build.calcsTab.calcsEnv = build.calcsTab.calcs.buildOutput(build, "CALCS")
		build.calcsTab.calcsOutput = build.calcsTab.calcsEnv.player.output
	end
	local xml = build:SaveDB("poe2lab")
	check_pob_errors()
	if type(xml) ~= "string" or xml == "" then
		rpc_error("SAVE_ERROR", "build:SaveDB returned empty output")
	end
	return {
		state_id = current_state_id,
		xml = xml,
	}
end

handlers._debug_fault = function(params)
	local kind = params.kind or "lua_error"
	if kind == "lua_error" then
		error(tostring(params.message or "forced lua error"), 2)
	elseif kind == "prompt_error" then
		launch:ShowErrMsg("%s", tostring(params.message or "forced prompt error"))
		check_pob_errors()
	elseif kind == "inflate" then
		return _G.Inflate("test")
	elseif kind == "deflate" then
		return _G.Deflate("test")
	elseif kind == "busy_wait" then
		local ms = tonumber(params.ms) or 500
		local start = os.clock()
		while (os.clock() - start) * 1000 < ms do
		end
		return { waited_ms = ms }
	else
		rpc_error("INVALID_REQUEST", "unknown _debug_fault kind: " .. tostring(kind))
	end
end

send_frame({
	event = "hello",
	tree_version = tostring(latestTreeVersion or (build and build.spec and build.spec.treeVersion) or ""),
	luajit_version = tostring((jit and jit.version) or _VERSION),
	pob2_version = pob2_version_string(),
})

local function dispatch_error_handler(err)
	if is_rpc_error(err) then
		return err
	end
	return debug.traceback(tostring(err), 2)
end

local function dispatch(req)
	if type(req) ~= "table" then
		return nil, { code = "INVALID_REQUEST", message = "request must be a JSON object" }
	end
	local method = req.method
	if type(method) ~= "string" then
		return nil, { code = "INVALID_REQUEST", message = "missing string field 'method'" }
	end
	local fn = handlers[method]
	if not fn then
		return nil, { code = "UNKNOWN_METHOD", message = "unknown method: " .. method }
	end

	local ok, result = xpcall(fn, dispatch_error_handler, req.params or {})

	if not ok then
		if is_rpc_error(result) then
			return nil, { code = result.code, message = result.message }
		end
		return nil, { code = "LUA_ERROR", message = tostring(result) }
	end
	if launch and launch.promptMsg then
		local msg = tostring(launch.promptMsg)
		launch.promptMsg = nil
		return nil, { code = "POB_PROMPT_ERROR", message = msg }
	end
	return result, nil
end

while not should_exit do
	local line = stdin:read("*l")
	if not line then
		break
	end
	if line ~= "" then
		local req, _, decode_err = dkjson.decode(line)
		if not req then
			send_frame({
				id = nil,
				ok = false,
				error = { code = "PARSE_ERROR", message = tostring(decode_err) },
			})
		else
			local res, err = dispatch(req)
			if err then
				send_frame({ id = req.id, ok = false, error = err })
			else
				send_frame({ id = req.id, ok = true, result = res })
			end
		end
	end
end
