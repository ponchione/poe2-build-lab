local stdout, stderr, stdin = io.stdout, io.stderr, io.stdin
local worker_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(worker_dir .. "pob2_common.lua")
pob2_common.install_stderr_print(stderr, false)
pob2_common.bootstrap_pob2_env()

local worker_json = dofile(worker_dir .. "pob2_worker_json.lua")
local worker_fast = dofile(worker_dir .. "pob2_worker_fast.lua")
local worker_fulldps = dofile(worker_dir .. "pob2_worker_fulldps.lua")
local worker_slots = dofile(worker_dir .. "pob2_worker_slots.lua")
local worker_delta = dofile(worker_dir .. "pob2_worker_delta.lua")

dofile("Launch.lua")
worker_fast.install_boot_hooks()
__mainObject__.continuousIntegrationMode = os.getenv("CI")
runCallback("OnInit")
pob2_common.check_startup_prompt(stderr, "pob2_worker")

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
	worker_fast.install_headless_refresh_stat_list(build)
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
		self.mainEnv = worker_fast.build_headless_main_env(self.build, self.calcs)
		if self.build.skillsTab:ReconcileSocketGroupWeaponSets(self.mainEnv, validateWeaponSets) then
			wipeGlobalCache()
			self.mainEnv = worker_fast.build_headless_main_env(self.build, self.calcs)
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

pob2_common.disable_zlib("headless pob2_worker")

local dkjson = require("dkjson")
local json_object, json_array, json_raw = pob2_common.json_object, pob2_common.json_array, worker_json.json_raw
local fast_json_encode, encode_scalar_map_pair, normalize_output_keys =
	worker_json.fast_json_encode, worker_json.encode_scalar_map_pair, worker_json.normalize_output_keys
local sorted_keys, sorted_numeric_keys, pob2_version_string =
	pob2_common.sorted_keys, pob2_common.sorted_numeric_keys, pob2_common.pob2_version_string
local s_find, s_format, t_concat, m_huge = string.find, string.format, table.concat, math.huge

local function send_frame(tbl)
	stdout:write(fast_json_encode(tbl), "\n")
	stdout:flush()
end

local RPC_ERROR_MT = {}
local function rpc_error(code, message) error(setmetatable({ code = code, message = message }, RPC_ERROR_MT), 0) end
local function is_rpc_error(v) return type(v) == "table" and getmetatable(v) == RPC_ERROR_MT end

local function failer(code, prefix)
	return function(fmt, ...) rpc_error(code, prefix .. s_format(fmt, ...)) end
end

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
local delta_state_cache = nil

local function require_loaded_state(params)
	if current_state_id == 0 then
		rpc_error("STATE_ID_MISMATCH", "no build is currently loaded")
	end
	local req_id = params.state_id
	if type(req_id) ~= "number" or req_id ~= current_state_id then
		rpc_error("STATE_ID_MISMATCH", s_format("expected state_id %d, got %s", current_state_id, tostring(req_id)))
	end
end

local function active_config_set()
	return build.configTab.configSets[build.configTab.activeConfigSetId]
end

local function rebuild_and_refresh()
	wipeGlobalCache()
	build.outputRevision = (build.outputRevision or 0) + 1
	build.buildFlag = false
	build.calcsTab:BuildOutput()
	build:RefreshStatList()
	build.configTab.calcFunc, build.configTab.calcBase = nil, nil
	check_pob_errors()
end

local function push_coverage_gap(unparsed, partial, line, mods, extra)
	if mods and #mods > 0 then
		partial[#partial + 1] = { line = line, extra = tostring(extra) }
	else
		unparsed[#unparsed + 1] = line
	end
end

local function inspect_item_coverage(item, slot_name)
	local unparsed, partial = json_array(), json_array()
	for _, list_name in ipairs(pob2_common.ITEM_MOD_LINE_LISTS) do
		for _, ml in ipairs(item[list_name] or {}) do
			if ml.extra and not ml.disabled and (not item.CheckModLineVariant or item:CheckModLineVariant(ml)) then
				push_coverage_gap(unparsed, partial, tostring(ml.line or ""), ml.modList, ml.extra)
			end
		end
	end
	if #unparsed == 0 and #partial == 0 then return nil end
	return { slot = slot_name, item_id = item.id, name = tostring(item.name or item.title or ""), unparsed_lines = unparsed, partial_lines = partial }
end

local function collect_passive_coverage()
	local issues, node_ids = json_array(), sorted_numeric_keys(build.spec.allocNodes)
	for _, node_id in ipairs(node_ids) do
		local node = build.spec.allocNodes[node_id]
		local unparsed, partial = json_array(), json_array()
		local inspected_mods = pob2_common.iter_node_mod_lines(node, function(full_line, me)
			if not me.list or me.extra then push_coverage_gap(unparsed, partial, full_line, me.list, me.extra) end
		end)
		local has_unknown = #unparsed > 0 or (not inspected_mods and not not rawget(node, "unknown"))
		local has_extra = #partial > 0 or (not inspected_mods and not not rawget(node, "extra"))
		if has_unknown or has_extra then
			issues[#issues + 1] = {
				node_id = node_id, name = tostring(node.dn or node.name or ""),
				unknown = has_unknown, extra = has_extra, unparsed_lines = unparsed, partial_lines = partial,
			}
		end
	end
	return #node_ids, issues
end

local function collect_equipped_items_coverage()
	local issues, total = json_array(), 0
	for _, slot in ipairs(build.itemsTab.orderedSlots) do
		local item_id = slot.selItemId
		if slot.nodeId then item_id = build.spec.allocNodes[slot.nodeId] and build.spec.jewels[slot.nodeId] end
		local item = item_id and item_id > 0 and build.itemsTab.items[item_id]
		if item then
			total = total + 1
			issues[#issues + 1] = inspect_item_coverage(item, slot.slotName)
		end
	end
	return total, issues
end

local function current_include_alt_quality()
	return build.calcsTab.mainEnv.modDB:Flag(nil, "GemlingQuality") or false
end

local function describe_stats(stats, scope)
	local ok, descriptions, line_map = pcall(data.describeStats, stats, scope)
	if not ok and scope:lower() ~= scope then
		ok, descriptions, line_map = pcall(data.describeStats, stats, scope:lower())
	end
	if not ok then return {}, {} end
	return descriptions, line_map or {}
end

local function inspect_single_gem_coverage(group_index, gem_index, gem_instance, include_alt_quality)
	if gem_instance.enabled == false then return false, nil end
	local gem_data = gem_instance.gemData or {}
	local primary_granted = gem_instance.grantedEffect or gem_data.grantedEffect
	local effects = pob2_common.collect_unique_effects(gem_data.grantedEffectList, primary_granted, true)
	if #effects == 0 then return false, nil end

	local unsupported = json_array()
	local function inspect_stat_set(effect, stat_set)
		local ok, stats = pcall(calcLib.buildSkillInstanceStats, gem_instance.displayEffect or gem_instance, effect, stat_set, include_alt_quality)
		if not ok then return end
		local descriptions, line_map = describe_stats(stats, stat_set.statDescriptionScope)
		for _, line in ipairs(descriptions) do
			local stat_name = line_map[line]
			local mapped = stat_name ~= nil
				and ((stat_set.statMap and rawget(stat_set.statMap, stat_name) ~= nil) or data.skillStatMap[stat_name] ~= nil)
			if not mapped then
				unsupported[#unsupported + 1] = {
					line = tostring(line),
					stat = stat_name and tostring(stat_name) or nil,
					stat_set = tostring((stat_set.label ~= "" and stat_set.label) or effect.name or effect.id or ""),
				}
			end
		end
	end
	for _, effect in ipairs(effects) do
		for _, stat_set in ipairs(effect.statSets) do
			if stat_set.statDescriptionScope then inspect_stat_set(effect, stat_set) end
		end
	end
	if #unsupported == 0 then return true, nil end

	local header_effect = primary_granted or effects[1]
	return true, {
		group_index = group_index,
		gem_index = gem_index,
		gem_id = gem_data.gameId or gem_instance.gemId,
		skill_id = header_effect.id,
		name = tostring(gem_data.name or header_effect.name or gem_instance.nameSpec or ""),
		is_support = not not header_effect.support,
		unsupported_lines = unsupported,
	}
end

local function collect_group_gem_coverage(group_index, include_alt_quality)
	local socket_group = build.skillsTab.socketGroupList[group_index]
	local total, issues = 0, {}
	if socket_group.enabled ~= false then
		for gem_index, gem_instance in ipairs(socket_group.gemList) do
			local counted, issue = inspect_single_gem_coverage(group_index, gem_index, gem_instance, include_alt_quality)
			if counted then total = total + 1 end
			issues[#issues + 1] = issue
		end
	end
	return { total = total, issues = issues }
end

local coverage_cache = nil

local function refresh_passive_coverage()
	coverage_cache.total_passives, coverage_cache.passives = collect_passive_coverage()
end

local function refresh_all_gem_coverage(include_alt_quality)
	coverage_cache.include_alt_quality, coverage_cache.gem_by_group = include_alt_quality, {}
	for group_index in ipairs(build.skillsTab.socketGroupList) do
		coverage_cache.gem_by_group[group_index] = collect_group_gem_coverage(group_index, include_alt_quality)
	end
end

local function finalize_coverage_cache()
	local total_gems, gem_issues = 0, json_array()
	for _, group in ipairs(coverage_cache.gem_by_group) do
		total_gems = total_gems + group.total
		for _, issue in ipairs(group.issues) do gem_issues[#gem_issues + 1] = issue end
	end
	coverage_cache.raw = json_raw(fast_json_encode({
		total_passives = coverage_cache.total_passives, passives = coverage_cache.passives,
		total_items = coverage_cache.total_items, items = coverage_cache.items,
		total_gems = total_gems, gems = gem_issues,
	}))
	return coverage_cache.raw
end

local function collect_coverage_full()
	coverage_cache = {}
	refresh_passive_coverage()
	coverage_cache.total_items, coverage_cache.items = collect_equipped_items_coverage()
	refresh_all_gem_coverage(current_include_alt_quality())
	return finalize_coverage_cache()
end

local function collect_coverage_after_mutation(op)
	if not coverage_cache then return collect_coverage_full() end
	local include_alt_quality = current_include_alt_quality()
	if include_alt_quality ~= coverage_cache.include_alt_quality or #build.skillsTab.socketGroupList ~= #coverage_cache.gem_by_group then
		refresh_all_gem_coverage(include_alt_quality)
	elseif op.kind == "swap_gem" then
		coverage_cache.gem_by_group[op.group_index] = collect_group_gem_coverage(op.group_index, include_alt_quality)
	end
	if op.kind == "set_attribute_choice" then refresh_passive_coverage() end
	return finalize_coverage_cache()
end

local function non_empty_attr(v)
	return (type(v) == "string" and v ~= "" and v ~= "nil") and v or nil
end

local function xml_children(parent, elem)
	local children = {}
	for _, child in ipairs(parent) do
		if type(child) == "table" and (not elem or child.elem == elem) then children[#children + 1] = child end
	end
	return children
end

local function active_xml_set(parent, set_tag, active_attr)
	local active_id, sets, chosen = tonumber(parent.attrib[active_attr]) or 1, xml_children(parent, set_tag), nil
	for _, set in ipairs(sets) do
		if tonumber(set.attrib.id) == active_id then chosen = set end
	end
	return chosen or sets[1]
end

local function xml_node_ids(list) return (list or ""):gmatch("%d+") end

local ATTRIBUTE_NODE_LISTS = { { "strNodes", "Strength" }, { "dexNodes", "Dexterity" }, { "intNodes", "Intelligence" } }

local function empty_expectation()
	return {
		char_level_auto = false, nodes = {}, weapon_sets = {}, attr_overrides = {}, variant_overrides = {},
		sockets = {}, item_ids = {}, slots = {}, rune_slots = {}, skill_groups = {}, config_inputs = {},
	}
end

local function read_requested_spec(req, spec)
	local attrib = spec.attrib
	req.class_id, req.class_internal_id = tonumber(attrib.classId), tonumber(attrib.classInternalId)
	req.ascend_id, req.ascendancy_internal_id = tonumber(attrib.ascendClassId), attrib.ascendancyInternalId
	for id in xml_node_ids(attrib.nodes) do req.nodes[tonumber(id)] = true end
	for _, section in ipairs(xml_children(spec)) do
		local weapon_set = tonumber(section.elem:match("^WeaponSet(%d+)$"))
		if weapon_set then
			for id in xml_node_ids(section.attrib.nodes) do
				req.nodes[tonumber(id)], req.weapon_sets[tonumber(id)] = true, weapon_set
			end
		elseif section.elem == "Sockets" then
			for _, socket in ipairs(xml_children(section, "Socket")) do
				local node_id, item_id = tonumber(socket.attrib.nodeId), tonumber(socket.attrib.itemId)
				if node_id and item_id and item_id > 0 then req.sockets[node_id] = item_id end
			end
		elseif section.elem == "Overrides" then
			for _, override in ipairs(xml_children(section, "AttributeOverride")) do
				for _, list in ipairs(ATTRIBUTE_NODE_LISTS) do
					for id in xml_node_ids(override.attrib[list[1]]) do req.attr_overrides[tonumber(id)] = list[2] end
				end
				for _, other in ipairs(xml_children(override, "other")) do
					local node_id = tonumber(other.attrib.id)
					if node_id and other.attrib.dn then req.attr_overrides[node_id] = other.attrib.dn end
				end
			end
			for _, override in ipairs(xml_children(section, "VariantOverride")) do
				local node_id, effect_id = tonumber(override.attrib.nodeId), tonumber(override.attrib.effectId)
				if node_id and effect_id then req.variant_overrides[node_id] = effect_id end
			end
		end
	end
end

local function read_requested_items(req, items)
	for _, item in ipairs(xml_children(items, "Item")) do
		req.item_ids[#req.item_ids + 1] = tonumber(item.attrib.id)
	end
	local item_set = active_xml_set(items, "ItemSet", "activeItemSet")
	local source = item_set or items
	req.active_weapon_set = tonumber(source.attrib.weaponSet)
		or (source.attrib.useSecondWeaponSet == "true" and 2 or nil)
		or tonumber(items.attrib.weaponSet)
	for _, slot in ipairs(xml_children(source, "Slot")) do
		local item_id = tonumber(slot.attrib.itemId)
		if slot.attrib.name and item_id and item_id > 0 then
			req.slots[#req.slots + 1] = { slot = slot.attrib.name, item_id = item_id }
		end
	end
	for _, rune in ipairs(item_set and xml_children(item_set, "RuneSlot") or {}) do
		req.rune_slots[#req.rune_slots + 1] = { slot_name = rune.attrib.slotName or "", rune_name = rune.attrib.runeName or "None" }
	end
end

local function read_requested_skills(req, skills)
	for _, skill in ipairs(xml_children(active_xml_set(skills, "SkillSet", "activeSkillSet") or skills, "Skill")) do
		local sa = skill.attrib
		if sa.removed ~= "true" then
			local gems = {}
			for gem_index, gem in ipairs(xml_children(skill, "Gem")) do
				gems[gem_index] = {
					gem_id = non_empty_attr(gem.attrib.gemId), skill_id = non_empty_attr(gem.attrib.skillId),
					variant_id = non_empty_attr(gem.attrib.variantId), name_spec = non_empty_attr(gem.attrib.nameSpec),
					level = tonumber(gem.attrib.level),
				}
			end
			req.skill_groups[#req.skill_groups + 1] = {
				enabled = (sa.active == "true" or sa.enabled == "true"),
				include_in_full_dps = (sa.includeInFullDPS == "true"),
				source = non_empty_attr(sa.source), slot = non_empty_attr(sa.slot),
				set1 = sa.set1 == "true" or nil, set2 = sa.set2 == "true" or nil, set3 = sa.set3 == "true" or nil,
				gems = gems,
			}
		end
	end
end

local function extract_requested_from_xml(xml_text)
	local db_xml, err_msg = common.xml.ParseXML(xml_text)
	if err_msg then rpc_error("LOAD_ERROR", "XML parse error: " .. tostring(err_msg)) end
	local root = db_xml and db_xml[1]
	if not root or root.elem ~= "PathOfBuilding2" then
		rpc_error("LOAD_ERROR", "XML root element must be PathOfBuilding2")
	end

	local req, spec, sections = empty_expectation(), nil, {}
	for _, child in ipairs(xml_children(root)) do
		if child.elem == "Build" then
			req.level = tonumber(child.attrib.level)
			req.char_level_auto = child.attrib.characterLevelAutoMode == "true"
		elseif child.elem == "Tree" and not spec then
			local specs = xml_children(child, "Spec")
			spec = specs[tonumber(child.attrib.activeSpec) or 1] or specs[1]
		elseif child.elem == "Spec" and not spec then
			spec = child
		else
			sections[child.elem] = sections[child.elem] or child
		end
	end
	if spec then read_requested_spec(req, spec) end
	if sections.Items then read_requested_items(req, sections.Items) end
	if sections.Skills then read_requested_skills(req, sections.Skills) end
	if sections.Config then
		for _, entry in ipairs(xml_children(active_xml_set(sections.Config, "ConfigSet", "activeConfigSet") or sections.Config)) do
			local name, is_placeholder = entry.attrib.name, entry.elem == "Placeholder"
			if (is_placeholder or entry.elem == "Input") and name and name ~= "" and name ~= "customMods" then
				req.config_inputs[#req.config_inputs + 1] = { name = name, is_placeholder = is_placeholder }
			end
		end
	end
	return req, db_xml
end

local function collect_warnings()
	local warnings = json_array()
	for _, line in ipairs(build.controls.warnings.lines or {}) do warnings[#warnings + 1] = tostring(line) end
	return warnings
end

local REQ_WARNING_STATS = { ReqStr = true, ReqDex = true, ReqInt = true }

local function collect_requirement_warnings(output)
	local warnings = json_array()
	local warn_stats = worker_fast.ensure_warn_stats(build)
	for i = 1, #warn_stats do
		local sd = warn_stats[i]
		local sv = output[sd.stat]
		if sv and sd.childStat then sv = sv[sd.childStat] end
		if sv and (not sd.condFunc or sd.condFunc(sv, output)) then
			local ok, msg = pcall(sd.warnFunc, sv, output)
			if ok and type(msg) == "string" and msg ~= "" then
				local low = msg:lower()
				if REQ_WARNING_STATS[sd.stat] or s_find(low, "do not meet", 1, true) or s_find(low, "requirement", 1, true) then
					warnings[#warnings + 1] = msg
				end
			end
		end
	end
	return warnings
end

local function collect_warnings_for_env(env)
	local warnings, seen = json_array(), {}
	local function add_warning(msg) worker_fast.insert_if_new(warnings, seen, msg) end
	local player_ws, minion_ws = worker_fast.ensure_warn_stats(build)
	if env.minion then worker_fast.collect_actor_stat_warnings(warnings, seen, minion_ws, env.minion, false) end
	worker_fast.collect_actor_stat_warnings(warnings, seen, player_ws, env.player, false)

	local iw = env.itemWarnings
	for _, w in ipairs(iw.jewelLimitWarning or {}) do add_warning("You are exceeding jewel limit with the jewel " .. tostring(w)) end
	for _, w in ipairs(iw.augmentLimitWarning or {}) do add_warning("You are exceeding augment limit with: " .. tostring(w)) end
	for _, w in ipairs(iw.socketLimitWarning or {}) do add_warning("You have too many gems in your " .. tostring(w) .. " socket group") end
	for _, w in ipairs(iw.lineageSupportGemLimitWarning or {}) do
		add_warning("You have too many " .. tostring(w[1]) .. " lineage support gems allocated. Max allowed is " .. tostring(w[2]) .. "." .. (w[3] and (" Locations: " .. t_concat(w[3], ", ")) or ""))
	end
	for _, w in ipairs(iw.gemGroupCountWarning or {}) do
		add_warning("You have too many gem groups allocated. Max allowed is " .. tostring(w[1]) .. ". You have " .. tostring(w[2]) .. " non-item/non-granted gem groups allocated.")
	end
	for _, line in ipairs(collect_warnings()) do
		if line:match("^You have too many passive points") or line:match("^You have too many ascendancy points")
			or line:match("^You have too many secondary ascendancy points") or line:match("^You have allocated %d+ too many weapon set")
			or line:match("^You have %d+ Weapon set %d+ passives available")
		then
			add_warning(line)
		end
	end
	return warnings
end

local function collect_non_default_config()
	local non_default, custom_mods = json_object(), json_array()
	local config_set, defaults = active_config_set(), build.configTab.defaultState
	for k, v in pairs(config_set.input) do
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

local function config_dropdown_value_valid(control, val)
	if not control or control._className ~= "DropDownControl" or val == nil or type(control.list) ~= "table" then return true end
	for _, opt in ipairs(control.list) do
		if (type(opt) == "table" and opt.val == val) or opt == val then return true end
	end
	return false
end

local EMPTY_COVERAGE_RAW = json_raw('{"total_passives":0,"passives":[],"total_items":0,"items":[],"total_gems":0,"gems":[]}')

local function add_issue(list, fmt, ...) list[#list + 1] = s_format(fmt, ...) end

local function collect_identity_mismatches(requested, applied, weapon_set_count)
	local issues = json_array()
	if requested.level and not requested.char_level_auto and not build.characterLevelAutoMode and applied.level ~= requested.level then
		add_issue(issues, "level mismatch: requested %d, applied %d", requested.level, applied.level)
	end
	if requested.class_internal_id ~= nil then
		if applied.class_internal_id ~= requested.class_internal_id then
			add_issue(issues, "class_internal_id mismatch: requested %s, applied %s", requested.class_internal_id, applied.class_internal_id)
		end
	elseif requested.class_id ~= nil and applied.class_id ~= requested.class_id then
		add_issue(issues, "class_id mismatch: requested %s, applied %s", requested.class_id, applied.class_id)
	end
	if requested.ascendancy_internal_id == "" then
		if applied.ascend_id ~= 0 then
			add_issue(issues, "ascendancy mismatch: requested none, applied %s (%d)", applied.ascend_internal_id, applied.ascend_id)
		end
	elseif requested.ascendancy_internal_id ~= nil then
		if applied.ascend_internal_id ~= requested.ascendancy_internal_id then
			add_issue(issues, "ascendancy_internal_id mismatch: requested %s, applied %s", requested.ascendancy_internal_id, applied.ascend_internal_id)
		end
	elseif requested.ascend_id ~= nil and applied.ascend_id ~= requested.ascend_id then
		add_issue(issues, "ascend_id mismatch: requested %s, applied %s", requested.ascend_id, applied.ascend_id)
	end
	if requested.active_weapon_set ~= nil and requested.active_weapon_set > weapon_set_count then
		add_issue(issues, "active weapon_set %d exceeds available weapon sets (%d)", requested.active_weapon_set, weapon_set_count)
	end
	return issues
end

local function fill_passive_state(applied, requested, weapon_set_count)
	local spec = build.spec
	for _, node_id in ipairs(sorted_numeric_keys(spec.allocNodes)) do
		local node, tree_node, override = spec.allocNodes[node_id], spec.tree.nodes[node_id] or {}, spec.hashOverrides[node_id] or {}
		local mode = node.allocMode or 0
		applied.kept_passives[#applied.kept_passives + 1] = {
			node_id = node_id, alloc_mode = mode, name = tostring(node.dn or node.name or ""),
			granted = not not (node.isGrantedPassive and node.isFreeAllocate),
		}
		if mode > weapon_set_count then applied.illegal_weapon_set_nodes[#applied.illegal_weapon_set_nodes + 1] = node_id end
		if tree_node.isAttribute then
			if override.dn then applied.attribute_choices[tostring(node_id)] = tostring(override.dn)
			else applied.unassigned_attribute_nodes[#applied.unassigned_attribute_nodes + 1] = node_id end
		end
		if tree_node.isMultipleChoiceVariant then
			if override.variantEffectId then applied.variant_choices[tostring(node_id)] = override.variantEffectId
			else add_issue(applied.variant_override_mismatches, "allocated variant node %d has no variant effect selected", node_id) end
		end
	end

	for _, node_id in ipairs(sorted_numeric_keys(requested.nodes)) do
		local node = spec.allocNodes[node_id]
		local requested_mode, applied_mode = requested.weapon_sets[node_id] or 0, node and node.allocMode or 0
		if not node then
			applied.dropped_passives[#applied.dropped_passives + 1] = node_id
		elseif requested_mode ~= applied_mode then
			applied.weapon_set_mismatches[#applied.weapon_set_mismatches + 1] = { node_id = node_id, requested_mode = requested_mode, applied_mode = applied_mode }
		end
	end
	local function check_overrides(expected, field, issues, label)
		for _, node_id in ipairs(sorted_numeric_keys(expected)) do
			local value = spec.hashOverrides[node_id] and spec.hashOverrides[node_id][field] or nil
			if value ~= expected[node_id] then
				add_issue(issues, "node %d %s override mismatch: requested %s, applied %s", node_id, label, expected[node_id], value)
			end
		end
	end
	check_overrides(requested.attr_overrides, "dn", applied.attribute_override_mismatches, "attribute")
	check_overrides(requested.variant_overrides, "variantEffectId", applied.variant_override_mismatches, "variant")
end

local function fill_skill_state(applied, requested)
	local applied_groups, seen_unresolved = build.skillsTab.socketGroupList, {}
	local skill_mismatches = applied.skill_mismatches

	local function add_unresolved(group_index, gem_index, inst, req_gem, gem_id, skill_id, err_msg)
		local key = group_index .. ":" .. gem_index
		if seen_unresolved[key] then return end
		seen_unresolved[key] = true
		applied.unresolved_gems[#applied.unresolved_gems + 1] = {
			group_index = group_index,
			gem_index = gem_index,
			name_spec = tostring((inst.nameSpec ~= "" and inst.nameSpec) or req_gem.name_spec or ""),
			gem_id = gem_id,
			skill_id = skill_id,
			err_msg = err_msg and tostring(err_msg) or nil,
		}
	end
	local function check_unresolved(group_index, gem_index, inst, req_gem)
		local unresolved = (inst.gemData == nil and inst.grantedEffect == nil) or inst.errMsg ~= nil
		if unresolved then
			add_unresolved(group_index, gem_index, inst, req_gem, inst.gemId or req_gem.gem_id, inst.skillId or req_gem.skill_id, inst.errMsg)
		end
		return unresolved
	end
	local function check_gem_id_match(group_index, gem_index, inst, req_gem, label)
		local gem_id, skill_id, gem_data = req_gem.gem_id, req_gem.skill_id, inst.gemData or {}
		if gem_id then
			if gem_data.gameId ~= gem_id and gem_data.id ~= gem_id then
				add_unresolved(group_index, gem_index, inst, req_gem, gem_id, inst.skillId or skill_id,
					s_format("%s gemId '%s' did not match resolved gem (%s)", label, gem_id, gem_data.gameId or gem_data.id or inst.skillId))
			elseif req_gem.variant_id and gem_data.variantId ~= req_gem.variant_id then
				add_unresolved(group_index, gem_index, inst, req_gem, gem_id, inst.skillId or skill_id,
					s_format("requested variantId '%s' did not match resolved variantId '%s'", req_gem.variant_id, gem_data.variantId))
			end
		elseif skill_id and inst.skillId ~= skill_id then
			add_unresolved(group_index, gem_index, inst, req_gem, nil, skill_id,
				s_format("requested skillId '%s' did not match applied skillId '%s'", skill_id, inst.skillId))
		end
	end
	local function level_clamped(inst, level)
		return level ~= nil and not inst.fromItem and not inst.fromTree and inst.level ~= level
	end

	local matched_group_indices = {}
	for req_index, req_group in ipairs(requested.skill_groups) do
		local app_index, app_group = worker_slots.find_matching_applied_group(req_group, applied_groups, matched_group_indices)
		if not app_group then
			add_issue(skill_mismatches, "requested skill group #%d (source=%s, slot=%s, gems=%d) did not survive CalcSetup",
				req_index, req_group.source or "", req_group.slot or "", #req_group.gems)
		else
			matched_group_indices[app_index] = true
			local app_enabled, app_full_dps = (app_group.enabled ~= false), (app_group.includeInFullDPS == true)
			if app_enabled ~= req_group.enabled then
				add_issue(skill_mismatches, "skill group #%d enabled mismatch: requested %s, applied %s", req_index, req_group.enabled, app_enabled)
			end
			if app_full_dps ~= req_group.include_in_full_dps then
				add_issue(skill_mismatches, "skill group #%d includeInFullDPS mismatch: requested %s, applied %s", req_index, req_group.include_in_full_dps, app_full_dps)
			end
			for _, key in ipairs({ "set1", "set2", "set3" }) do
				local app_set = app_group[key] ~= false
				if req_group[key] ~= nil and app_set ~= req_group[key] then
					add_issue(skill_mismatches, "skill group #%d %s mismatch: requested %s, applied %s", req_index, key, req_group[key], app_set)
				end
			end
			local app_gems = app_group.gemList
			if #app_gems ~= #req_group.gems then
				add_issue(skill_mismatches, "skill group #%d gem count mismatch: requested %d, applied %d", req_index, #req_group.gems, #app_gems)
			end
			for gem_index, req_gem in ipairs(req_group.gems) do
				local app_gem = app_gems[gem_index]
				if not app_gem then
					add_issue(skill_mismatches, "skill group #%d gem #%d (%s) was dropped during CalcSetup",
						req_index, gem_index, req_gem.gem_id or req_gem.skill_id or req_gem.name_spec or "unknown")
				else
					if not check_unresolved(app_index, gem_index, app_gem, req_gem) then
						check_gem_id_match(app_index, gem_index, app_gem, req_gem, "requested")
					end
					if level_clamped(app_gem, req_gem.level) then
						add_issue(skill_mismatches, "skill group #%d gem #%d ('%s') level clamped: requested %d, applied %s",
							req_index, gem_index, app_gem.nameSpec or req_gem.gem_id or req_gem.skill_id or "", req_gem.level, app_gem.level)
					end
				end
			end
		end
	end

	local mutated = requested.mutated_gem
	if mutated then
		local group = applied_groups[mutated.group_index]
		local inst = group and group.gemList[mutated.gem_index]
		if not inst then
			add_issue(skill_mismatches, "mutated gem at group #%d index #%d missing after rebuild", mutated.group_index, mutated.gem_index)
		else
			check_gem_id_match(mutated.group_index, mutated.gem_index, inst, mutated, "mutated")
			if level_clamped(inst, mutated.level) then
				add_issue(skill_mismatches, "mutated gem #%d.%d ('%s') level clamped: requested %d, applied %s",
					mutated.group_index, mutated.gem_index, inst.nameSpec or mutated.gem_id or "", mutated.level, inst.level)
			end
		end
	end

	for group_index, group in ipairs(applied_groups) do
		local req_group = requested.skill_groups[group_index]
		for gem_index, inst in ipairs(group.gemList) do
			check_unresolved(group_index, gem_index, inst, req_group and req_group.gems[gem_index] or {})
		end
	end
end

local function fill_item_state(applied, requested, main_mod_db)
	local spec, items_tab = build.spec, build.itemsTab
	local function add_unequipped(slot_name, item_id, reason)
		if reason then applied.unequipped_items[#applied.unequipped_items + 1] = { slot = slot_name, item_id = item_id, reason = reason } end
	end

	for _, item_id in ipairs(requested.item_ids) do
		if not items_tab.items[item_id] then add_unequipped("", item_id, "item failed to parse (unknown base or invalid raw text)") end
	end
	for _, entry in ipairs(requested.slots) do
		local slot_name, item_id = entry.slot, entry.item_id
		local slot, item = items_tab.slots[slot_name], items_tab.items[item_id]
		if not slot then
			add_unequipped(slot_name, item_id, "unknown item slot name")
		elseif not item then
			add_unequipped(slot_name, item_id, "referenced item missing or failed to parse")
		elseif slot.selItemId ~= item_id then
			add_unequipped(slot_name, item_id, s_format("slot selItemId mismatch (applied=%s)", slot.selItemId))
		elseif not items_tab:IsItemValidForSlot(item, slot_name) then
			add_unequipped(slot_name, item_id, "item is not valid for slot")
		else
			add_unequipped(slot_name, item_id, worker_slots.parent_slot_socket_error(slot, items_tab, main_mod_db) or worker_slots.locked_slot_reason(slot, main_mod_db))
		end
	end
	for _, node_id in ipairs(sorted_numeric_keys(requested.sockets)) do
		local item_id, slot_name = requested.sockets[node_id], "Jewel " .. node_id
		local item = items_tab.items[item_id]
		if not item then
			add_unequipped(slot_name, item_id, "jewel item missing or failed to parse")
		elseif spec.jewels[node_id] ~= item_id then
			add_unequipped(slot_name, item_id, "jewel not bound to socket in spec.jewels")
		elseif not spec.allocNodes[node_id] then
			add_unequipped(slot_name, item_id, "jewel socket passive node is not allocated")
		elseif not items_tab:IsItemValidForSlot(item, slot_name) then
			add_unequipped(slot_name, item_id, "jewel is not valid for socket")
		elseif item.jewelData and item.jewelData.limitDisabled then
			add_unequipped(slot_name, item_id, s_format("jewel '%s' disabled due to jewel limit (Limited to: %s)", item.title or item.name or "", item.limit or 1))
		end
	end
	for _, entry in ipairs(requested.rune_slots) do
		local rune_slot = items_tab.runeSlots[entry.slot_name]
		if not rune_slot then
			add_issue(applied.rune_mismatches, "unknown rune slot '%s' (requested rune '%s')", entry.slot_name, entry.rune_name)
		else
			local selected = rune_slot:GetSelValue()
			local applied_name = (selected and selected.name) or "None"
			if applied_name ~= entry.rune_name then
				add_issue(applied.rune_mismatches, "rune slot '%s' mismatch: requested '%s', applied '%s'", entry.slot_name, entry.rune_name, applied_name)
			end
		end
	end
end

local function collect_config_mismatches(requested)
	local issues, input = json_array(), active_config_set().input
	for _, entry in ipairs(requested.config_inputs) do
		local control = build.configTab.varControls[entry.name]
		if not control then
			add_issue(issues, "unknown config key '%s'", entry.name)
		elseif not entry.is_placeholder and not config_dropdown_value_valid(control, input[entry.name]) then
			add_issue(issues, "invalid value '%s' for dropdown config key '%s'", input[entry.name], entry.name)
		end
	end
	return issues
end

local function collect_applied_state(requested)
	local spec, main_mod_db = build.spec, build.calcsTab.mainEnv.modDB
	local weapon_set_count = worker_slots.effective_weapon_set_count(main_mod_db)
	local cur_class = spec.tree.classes[spec.curClassId]
	local cur_asc = cur_class and cur_class.classes and cur_class.classes[spec.curAscendClassId]
	local non_default_config, custom_mods = collect_non_default_config()
	local applied = {
		class_id = spec.curClassId,
		class_internal_id = cur_class and cur_class.integerId,
		class_name = tostring(spec.curClassName or ""),
		ascend_id = spec.curAscendClassId,
		ascend_internal_id = (cur_asc and cur_asc.internalId) or "",
		ascend_name = tostring(spec.curAscendClassName or ""),
		level = build.characterLevel,
		kept_passives = json_array(),
		dropped_passives = json_array(),
		weapon_set_mismatches = json_array(),
		illegal_weapon_set_nodes = json_array(),
		attribute_choices = json_object(),
		unassigned_attribute_nodes = json_array(),
		attribute_override_mismatches = json_array(),
		variant_choices = json_object(),
		variant_override_mismatches = json_array(),
		unresolved_gems = json_array(),
		skill_mismatches = json_array(),
		unequipped_items = json_array(),
		rune_mismatches = json_array(),
		config_mismatches = collect_config_mismatches(requested),
		non_default_config = non_default_config,
		custom_mods = custom_mods,
		warnings = collect_warnings(),
	}
	applied.identity_mismatches = collect_identity_mismatches(requested, applied, weapon_set_count)
	fill_passive_state(applied, requested, weapon_set_count)
	fill_skill_state(applied, requested)
	fill_item_state(applied, requested, main_mod_db)
	return applied
end

local function serialize_skill_dps(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then return out end
	for _, entry in ipairs(tbl) do
		if type(entry) == "table" then
			local dps, nf_dps = entry.dps, nil
			if type(dps) ~= "number" then dps = 0
			elseif dps ~= dps then dps, nf_dps = 0, "nan"
			elseif dps >= m_huge then dps, nf_dps = 0, "inf"
			elseif dps <= -m_huge then dps, nf_dps = 0, "-inf" end
			out[#out + 1] = json_object({
				name = tostring(entry.name or ""), dps = dps, non_finite_dps = nf_dps,
				count = tonumber(entry.count) or 1,
				trigger = entry.trigger and tostring(entry.trigger) or nil,
				skill_part = entry.skillPart and tostring(entry.skillPart) or nil,
				source = entry.source and tostring(entry.source) or nil,
			})
		end
	end
	return out
end

local function serialize_output_table(output_tbl, params, filter_keys)
	local resp = {}
	resp.outputs, resp.non_finite_outputs = encode_scalar_map_pair(output_tbl, filter_keys)
	resp.skill_dps = serialize_skill_dps(params.include_skill_dps ~= false and output_tbl.SkillDPS)
	if params.include_minion_outputs ~= false and type(output_tbl.Minion) == "table" then
		resp.minion_outputs, resp.minion_non_finite_outputs = encode_scalar_map_pair(output_tbl.Minion, filter_keys)
	end
	return resp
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
		if alloc_mode ~= 0 then return false else return nil end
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

local function has_full_dps_groups()
	for _, group in ipairs(build.skillsTab.socketGroupList) do
		if group.enabled ~= false and group.includeInFullDPS then return true end
	end
	return false
end

local function run_delta_calc(calcs, override, entry, run_full_dps, want_req_warnings, boss_key)
	local env, c_player, c_enemy, c_minion = worker_delta.init_delta_env(calcs, build, override, entry, delta_state_cache, boss_key)
	env.triggerSourceCache = {}
	worker_fast.perform(calcs, env, entry.skip_ehp)
	local main_out = env.player.output
	worker_fast.apply_main_extra_outputs(env, main_out)
	local req_warnings = want_req_warnings and collect_requirement_warnings(main_out) or nil
	if run_full_dps then
		worker_fulldps.apply_full_dps(build, calcs, override, env, c_player, c_enemy, c_minion, false)
	end
	return main_out, req_warnings
end

local function resolve_gem_data(gem_id, variant_id)
	local direct = data.gems[gem_id]
	if direct then return (not variant_id or direct.variantId == variant_id) and direct or nil end
	local by_game = data.gemsByGameId[gem_id]
	return by_game and by_game[variant_id or sorted_keys(by_game)[1]]
end

local function resolve_gem_or_skill(gem_id, variant_id)
	local gem_data = resolve_gem_data(gem_id, variant_id)
	local granted = not gem_data and not variant_id and data.skills[gem_id] or nil
	local mapped = granted and data.gems[data.gemForSkill[granted]]
	if mapped then return mapped, nil end
	return gem_data, granted
end

local function make_gem_instance(gem_data, granted_only, opts, attach_support_effect)
	local level = opts.level or (gem_data and gem_data.naturalMaxLevel) or 20
	local quality = opts.quality or 0
	local enabled = opts.enabled ~= false
	local inst = {
		gemId = gem_data and gem_data.id,
		skillId = gem_data and gem_data.grantedEffectId or (granted_only and granted_only.id),
		nameSpec = (gem_data and (gem_data.nameSpec or gem_data.name)) or (granted_only and granted_only.name) or "",
		gemData = gem_data, grantedEffect = granted_only,
		level = level, quality = quality, enabled = enabled, enableGlobal1 = true, enableGlobal2 = false,
		count = 1, corrupted = false, corruptLevel = 0,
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

local function start_new_state()
	current_state_id = current_state_id + 1
	delta_state_cache = worker_delta.new_state_cache(active_config_set().input.enemyIsBoss)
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

	launch.promptMsg = nil
	wipeTable(main.popups)
	ensure_calcs_tab_patched()
	wipeGlobalCache()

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
	if main.mode ~= "BUILD" or not build.targetVersion or not build.spec then
		rpc_error("LOAD_ERROR", "build:Init did not enter active BUILD mode")
	end

	local init_level = math.max(1, math.min(100, requested.level or main.defaultCharLevel or 1))
	if build.buildFlag or (build.characterLevelAutoMode and build.characterLevel ~= init_level) then
		rebuild_and_refresh()
	end

	start_new_state()
	local applied_state = collect_applied_state(requested)
	if params.include_coverage == false then
		coverage_cache = nil
		applied_state.coverage = EMPTY_COVERAGE_RAW
	else
		applied_state.coverage = collect_coverage_full()
	end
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
	for i, group in ipairs(build.skillsTab.socketGroupList) do snap[i] = group.usingSkillSet end
	return snap
end

local function restore_group_weapon_sets(snap)
	for i, group in ipairs(build.skillsTab.socketGroupList) do group.usingSkillSet = snap[i] end
end

local function run_overridden_eval(override, include_warnings)
	worker_delta.wipe_calculator_cache()
	local calcs = build.calcsTab.calcs
	local iw_snap = worker_fast.snapshot_item_warnings(build.calcsTab.mainEnv)
	local ok_run, res_or_err = xpcall(function()
		local tier = worker_delta.ensure_tier(delta_state_cache, delta_state_cache.base_boss, build, calcs)
		local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "CALCULATOR", override, worker_delta.tier_spec_env(tier))
		env.triggerSourceCache = {}
		worker_fast.perform(calcs, env, false)
		local main_out = env.player.output
		if has_full_dps_groups() then
			worker_fulldps.apply_full_dps(build, calcs, override, env, c_player, c_enemy, c_minion, true)
		else
			main_out.SkillDPS, main_out.FullDPS, main_out.FullDotDPS = {}, 0, 0
		end
		worker_fast.apply_main_extra_outputs(env, main_out)
		worker_fast.restore_item_warnings(iw_snap, env)
		iw_snap = nil
		if include_warnings then worker_slots.populate_env_cost_warnings(build, calcs, env) end
		return {
			output = main_out, weapon_set = env.weaponSet, main_socket_group = env.mainSocketGroup,
			warnings = include_warnings and collect_warnings_for_env(env) or json_array(),
		}
	end, debug.traceback)
	if iw_snap then worker_fast.restore_item_warnings(iw_snap, nil) end
	if not ok_run then error(res_or_err, 0) end
	return res_or_err
end

local function validate_ws_and_group(weapon_set, main_socket_group, fail)
	if weapon_set ~= nil and weapon_set ~= 1 and weapon_set ~= 2 and weapon_set ~= 3 then
		fail("weapon_set must be 1, 2, or 3 (got %s)", weapon_set)
	end
	if main_socket_group ~= nil then
		local group_count = #build.skillsTab.socketGroupList
		if type(main_socket_group) ~= "number" or main_socket_group < 1 or (group_count > 0 and main_socket_group > group_count) then
			fail("main_socket_group %s out of range (1..%d)", main_socket_group, group_count)
		end
	end
end

local function resolve_attribute_option(node_id, attribute, extra_add_ids, fail)
	local tree_node = build.spec.tree.nodes[node_id]
	if not tree_node or not tree_node.isAttribute then
		fail("node %d is not a generic attribute node", node_id)
	end
	local attr_index = build.spec:GetAttributeIndexForNodeId(node_id, attribute)
	local option = attr_index ~= 0 and tree_node.options and tree_node.options[attr_index] or nil
	if not option then fail("attribute '%s' is not valid for node %d", attribute, node_id) end
	local unlocked = not option.unlockedBy
	for _, uid in ipairs(option.unlockedBy or {}) do
		unlocked = unlocked or build.spec.allocNodes[uid] or extra_add_ids[uid]
	end
	if not unlocked then fail("attribute '%s' is locked for node %d", attribute, node_id) end
	return attr_index, option
end

local function validate_swap_gem_target(sg, orig_count_override, fail)
	if type(sg) ~= "table" or type(sg.group_index) ~= "number" or type(sg.gem_index) ~= "number" then
		fail("swap_gem requires numeric group_index and gem_index")
	end
	local group = build.skillsTab.socketGroupList[sg.group_index]
	if not group then fail("socket group %d does not exist", sg.group_index) end
	if group.source ~= nil and sg.gem_index == 1 then
		fail("cannot modify granted skill at gem_index 1 of sourced group %d (source=%s)", sg.group_index, group.source)
	end
	if group.noSupports and sg.gem_index > 1 then
		fail("socket group %d does not accept support gems", sg.group_index)
	end
	local orig_count = orig_count_override or #group.gemList
	local max_idx = (sg.gem_id == nil) and orig_count or (orig_count + 1)
	if sg.gem_index < 1 or sg.gem_index > max_idx then
		fail("gem_index %d out of range (1..%d)", sg.gem_index, max_idx)
	end
	return group
end

handlers.eval = function(params)
	require_loaded_state(params)
	local weapon_set, main_socket_group = params.weapon_set, params.main_socket_group
	validate_ws_and_group(weapon_set, main_socket_group, failer("INVALID_REQUEST", ""))

	local include_warnings = (params.include_warnings ~= false)
	local main_env, active_item_set = build.calcsTab.mainEnv, build.itemsTab.activeItemSet
	local result = {
		output = build.calcsTab.mainOutput,
		weapon_set = weapon_set or main_env.weaponSet,
		main_socket_group = main_socket_group or main_env.mainSocketGroup,
	}
	if (weapon_set == nil or (weapon_set == main_env.weaponSet and weapon_set == (active_item_set.weaponSet or 1)))
		and result.main_socket_group == main_env.mainSocketGroup
	then
		result.warnings = include_warnings and collect_warnings() or json_array()
	else
		local saved_group_ws, prev_active_ws = snapshot_group_weapon_sets(), active_item_set.weaponSet
		if weapon_set ~= nil then active_item_set.weaponSet = weapon_set end
		local ok_eval, eval_res = xpcall(run_overridden_eval, debug.traceback, { weaponSet = weapon_set, mainSocketGroup = main_socket_group }, include_warnings)
		active_item_set.weaponSet = prev_active_ws
		restore_group_weapon_sets(saved_group_ws)
		worker_delta.wipe_calculator_cache()
		if not ok_eval then error(eval_res, 0) end
		check_pob_errors()
		result = eval_res
	end

	local resp = serialize_output_table(result.output, params, normalize_output_keys(params.output_keys))
	resp.state_id, resp.weapon_set, resp.main_socket_group = current_state_id, result.weapon_set, result.main_socket_group
	resp.warnings = result.warnings
	if params.include_coverage ~= false then resp.coverage = coverage_cache and coverage_cache.raw or collect_coverage_full() end
	return resp
end

handlers.valid_slots = function(params)
	require_loaded_state(params)

	if type(params.item_raw) ~= "string" or params.item_raw == "" then
		rpc_error("INVALID_ITEM", "valid_slots requires non-empty string field 'item_raw'")
	end
	local item = worker_delta.get_or_parse_item(delta_state_cache, params.item_raw)
	if not item then
		rpc_error("INVALID_ITEM", "failed to parse item_raw")
	end
	local info = worker_slots.collect_valid_slots_info(build, item)
	info.state_id = current_state_id
	info.item_coverage = inspect_item_coverage(item, "")
	return info
end

local function resolve_toggle_item(kind, slot_raw, override, fail)
	local items_tab, slot_name = build.itemsTab, tostring(slot_raw)
	local slot = items_tab.slots[slot_name]
	if not slot then fail("unknown %s slot '%s'", kind, slot_name) end
	local item = (override.repSlotName == slot_name) and override.repItem or items_tab.items[slot.selItemId]
	if not item then fail("no %s equipped in '%s'", kind, slot_name) end
	return item
end

local function resolve_add_node(add_spec, add_nodes, fail)
	if type(add_spec) ~= "table" then fail("invalid add_nodes element") end
	local node_id, alloc_mode, attribute, effect_id = add_spec.node_id, add_spec.alloc_mode or 0, add_spec.attribute, add_spec.variant_effect_id
	if alloc_mode ~= 0 and alloc_mode ~= 1 and alloc_mode ~= 2 and alloc_mode ~= 3 then fail("invalid alloc_mode %s", alloc_mode) end
	local node = build.spec.nodes[node_id]
	if not node then fail("unknown add node_id %s", node_id) end
	if effect_id ~= nil then
		local tree_node = build.spec.tree.nodes[node_id]
		if not tree_node or not tree_node.isMultipleChoiceVariant or not tree_node.options then
			fail("node %d is not a variant node", node_id)
		end
		for _, option in ipairs(tree_node.options) do
			if option.variantEffectId == effect_id then return option, alloc_mode end
		end
		fail("variant_effect_id %s invalid for node %d", effect_id, node_id)
	elseif attribute ~= nil then
		if type(attribute) ~= "string" or attribute == "" then fail("attribute must be a non-empty string") end
		local add_ids = {}
		for _, other in ipairs(add_nodes) do
			if type(other) == "table" and other.node_id ~= nil then add_ids[other.node_id] = true end
		end
		local _, option = resolve_attribute_option(node_id, attribute, add_ids, fail)
		return option, alloc_mode
	end
	return node, alloc_mode
end

local function parse_replacement_item(raw, slot, fail)
	if type(raw) ~= "string" or raw == "" then fail("rep_item_raw must be a non-empty string") end
	local item, items_tab, main_env = worker_delta.get_or_parse_item(delta_state_cache, raw), build.itemsTab, build.calcsTab.mainEnv
	if not item then fail("failed to parse rep_item_raw") end
	local ws_flags = slot.weaponSet and worker_slots.weapon_flag_state_for_ws(slot.weaponSet, main_env) or nil
	if not items_tab:IsItemValidForSlot(item, slot.slotName, nil, ws_flags) then
		fail("item '%s' (%s) is not valid for slot '%s'", item.name or item.baseName or "", item.type or "", slot.slotName)
	end
	local parent_err = worker_slots.parent_slot_socket_error(slot, items_tab, main_env.modDB)
	if parent_err then fail("%s", parent_err) end
	return item
end

local function parse_extra_mods(lines, fail)
	if type(lines) ~= "table" then fail("extra_mods must be an array of strings") end
	local parsed, unparsed, partial = {}, json_array(), json_array()
	for i, raw_line in ipairs(lines) do
		if type(raw_line) ~= "string" then fail("extra_mods[%d] must be a string", i) end
		local line = StripEscapes(raw_line):match("^%s*(.-)%s*$")
		if line ~= "" then
			local mods, extra = modLib.parseMod(line)
			if extra or not mods or #mods == 0 then
				push_coverage_gap(unparsed, partial, line, mods, extra)
			else
				for _, m in ipairs(mods) do parsed[#parsed + 1] = modLib.setSource(m, "Custom:DeltaProbe") end
			end
		end
	end
	local coverage = (#unparsed > 0 or #partial > 0)
		and { slot = "extra_mods", name = "extra_mods", unparsed_lines = unparsed, partial_lines = partial } or nil
	return parsed, coverage
end

local function swap_gem_coverage(swap)
	local sg, cache = swap.target, delta_state_cache.swap_gem_cov
	local key = t_concat({ tostring(sg.gem_id), tostring(sg.variant_id or ""), tostring(sg.level or ""), tostring(sg.quality or 0), tostring(sg.enabled ~= false) }, "\0")
	if cache[key] == nil then
		local _, issue = inspect_single_gem_coverage(sg.group_index, sg.gem_index, swap.gem, current_include_alt_quality())
		cache[key] = issue or false
	end
	local cached = cache[key]
	return cached and json_object({
		group_index = sg.group_index, gem_index = sg.gem_index,
		gem_id = cached.gem_id, skill_id = cached.skill_id, name = cached.name,
		is_support = cached.is_support, unsupported_lines = cached.unsupported_lines,
	}) or nil
end

local SWAP_RESTORED_FIELDS = { "displayLabel", "usingSkillSet", "set1", "set2", "set3" }

handlers.delta = function(params)
	require_loaded_state(params)
	if type(params.overrides) ~= "table" then
		rpc_error("INVALID_REQUEST", "delta requires array field 'overrides'")
	end

	local filter_keys = normalize_output_keys(params.output_keys)
	local calcs, base_has_full_dps, results = build.calcsTab.calcs, has_full_dps_groups(), json_array()
	local items_tab, config_tab, main_env = build.itemsTab, build.configTab, build.calcsTab.mainEnv
	local active_item_set, config_set, boss_ctrl = items_tab.activeItemSet, active_config_set(), config_tab.varControls.enemyIsBoss
	local base_boss = delta_state_cache.base_boss
	local batch_boss, batch_swap = nil, nil

	local function reset_swapped_group()
		local group = batch_swap.group
		for i = #group.gemList, 1, -1 do group.gemList[i] = nil end
		for i, gem in ipairs(batch_swap.gems) do group.gemList[i] = gem end
		for _, field in ipairs(SWAP_RESTORED_FIELDS) do group[field] = batch_swap.fields[field] end
	end

	local function restore_batch_swap()
		if not batch_swap then return end
		local group = batch_swap.group
		reset_swapped_group()
		batch_swap = nil
		build.skillsTab:ProcessSocketGroup(group)
	end

	local function apply_swap(swap)
		local sg, group = swap.target, swap.group
		if batch_swap then
			reset_swapped_group()
		else
			batch_swap = { target = sg, group = group, gems = copyTable(group.gemList, true), fields = {} }
			for _, field in ipairs(SWAP_RESTORED_FIELDS) do batch_swap.fields[field] = group[field] end
		end
		if swap.gem then group.gemList[sg.gem_index] = swap.gem else table.remove(group.gemList, sg.gem_index) end
		build.skillsTab:ProcessSocketGroup(group)
	end

	local function restore_batch_boss()
		if not batch_boss then return end
		config_set.input.enemyIsBoss = batch_boss.prev_val
		boss_ctrl.selIndex = batch_boss.prev_sel
		wipeTable(config_set.placeholder)
		for k, v in pairs(batch_boss.placeholder) do config_set.placeholder[k] = v end
		batch_boss = nil
		config_tab:BuildModList()
	end

	local function apply_boss(boss)
		if boss == (batch_boss and batch_boss.cur_val or base_boss) then return end
		if boss == base_boss then return restore_batch_boss() end
		batch_boss = batch_boss or {
			prev_val = config_set.input.enemyIsBoss, prev_sel = boss_ctrl.selIndex, placeholder = copyTable(config_set.placeholder, true),
		}
		batch_boss.cur_val = boss
		config_set.input.enemyIsBoss = boss
		boss_ctrl:SelByValue(boss, "val")
		config_tab:BuildModList()
	end

	local function run_override(idx, entry)
		if type(entry) ~= "table" then rpc_error("INVALID_OVERRIDE", s_format("override #%d must be an object", idx)) end
		local prefix = s_format("override #%d: ", idx)
		local fail = failer("INVALID_OVERRIDE", prefix)
		local override, pending_add_nodes, extra_mods, swap = {}, {}, nil, nil
		local rep_item_coverage, extra_mods_coverage, swap_coverage

		if entry.remove_nodes then
			if type(entry.remove_nodes) ~= "table" then fail("remove_nodes must be an array") end
			override.removeNodes = {}
			for _, nid in ipairs(entry.remove_nodes) do
				local node = build.spec.nodes[nid]
				if not node then fail("unknown remove node_id %s", nid) end
				override.removeNodes[node], override.removeNodes[node.id] = true, true
			end
		end
		if entry.add_nodes then
			if type(entry.add_nodes) ~= "table" then fail("add_nodes must be an array") end
			override.addNodes = {}
			for _, add_spec in ipairs(entry.add_nodes) do
				local node, alloc_mode = resolve_add_node(add_spec, entry.add_nodes, fail)
				if not build.spec.allocNodes[add_spec.node_id] or (override.removeNodes and override.removeNodes[add_spec.node_id]) then
					pending_add_nodes[#pending_add_nodes + 1] = { node = node, alloc_mode = alloc_mode }
				end
			end
		end
		if entry.rep_slot_name ~= nil then
			local slot_name = tostring(entry.rep_slot_name)
			local slot = items_tab.slots[slot_name]
			if not slot then fail("unknown rep_slot_name '%s'", slot_name) end
			override.repSlotName = slot_name
			if entry.rep_item_raw ~= nil then
				override.repItem = parse_replacement_item(entry.rep_item_raw, slot, failer("INVALID_ITEM", prefix))
				rep_item_coverage = inspect_item_coverage(override.repItem, slot_name)
			end
		end
		if entry.toggle_flask ~= nil then override.toggleFlask = resolve_toggle_item("flask", entry.toggle_flask, override, fail) end
		if entry.toggle_charm ~= nil then override.toggleCharm = resolve_toggle_item("charm", entry.toggle_charm, override, fail) end
		validate_ws_and_group(entry.weapon_set, entry.main_socket_group, fail)
		override.weaponSet, override.mainSocketGroup = entry.weapon_set, entry.main_socket_group
		if entry.enemy_is_boss ~= nil then
			if type(entry.enemy_is_boss) ~= "string" or entry.enemy_is_boss == "" then fail("enemy_is_boss must be a non-empty string") end
			if not config_dropdown_value_valid(boss_ctrl, entry.enemy_is_boss) then fail("invalid enemy_is_boss '%s'", entry.enemy_is_boss) end
		end
		if entry.swap_gem ~= nil then
			local sg = entry.swap_gem
			local orig_count = (batch_swap and type(sg) == "table" and batch_swap.target.group_index == sg.group_index) and #batch_swap.gems or nil
			swap = { target = sg, group = validate_swap_gem_target(sg, orig_count, fail) }
			if sg.gem_id ~= nil then
				local gem_data, granted_only = resolve_gem_or_skill(tostring(sg.gem_id), sg.variant_id)
				if not gem_data and not granted_only then fail("unknown gem_id '%s'", sg.gem_id) end
				swap.gem = make_gem_instance(gem_data, granted_only, sg, true)
			end
		end
		if entry.extra_mods ~= nil then extra_mods, extra_mods_coverage = parse_extra_mods(entry.extra_mods, fail) end

		local saved_nodes = {}
		for i, pending in ipairs(pending_add_nodes) do
			local node = pending.node
			saved_nodes[i] = { node = node, prev_alloc_mode = rawget(node, "allocMode"), prev_ws_conds = snapshot_node_ws_conditions(node, pending.alloc_mode) }
			node.allocMode = pending.alloc_mode
			override.addNodes[node] = true
		end

		local saved_group_ws, prev_active_ws = nil, active_item_set.weaponSet
		if override.weaponSet ~= nil and override.weaponSet ~= prev_active_ws then
			saved_group_ws = snapshot_group_weapon_sets()
			active_item_set.weaponSet = override.weaponSet
		end

		local boss = entry.enemy_is_boss or base_boss
		apply_boss(boss)

		local prev_config_mod_list = config_tab.modList
		if extra_mods and #extra_mods > 0 then
			config_tab.modList = new("ModList"):ModList()
			config_tab.modList:AddList(prev_config_mod_list)
			for _, m in ipairs(extra_mods) do config_tab.modList:AddMod(m) end
		end

		if batch_swap and (not swap or batch_swap.target.group_index ~= swap.target.group_index or batch_swap.target.gem_index ~= swap.target.gem_index) then
			restore_batch_swap()
		end
		local iw_snap, clamp_err = worker_fast.snapshot_item_warnings(main_env), nil
		if swap then
			apply_swap(swap)
			local sg, gem = swap.target, swap.gem
			if gem and sg.level ~= nil and not gem.fromItem and not gem.fromTree and gem.level ~= sg.level then
				clamp_err = s_format("%sswap_gem #%d.%d ('%s') level clamped: requested %d, applied %s",
					prefix, sg.group_index, sg.gem_index, gem.nameSpec or gem.gemId or "", sg.level, gem.level)
			elseif gem and entry.include_swap_gem_coverage then
				swap_coverage = swap_gem_coverage(swap)
			end
		end

		local want_req_warnings = entry.include_requirement_warnings
		if want_req_warnings == nil then want_req_warnings = params.include_requirement_warnings end
		local ok_calc, calc_out, req_warnings = false, nil, nil
		if not clamp_err then
			ok_calc, calc_out, req_warnings = xpcall(
				run_delta_calc, debug.traceback, calcs, override, entry, base_has_full_dps and entry.use_full_dps ~= false,
				want_req_warnings, boss
			)
		end

		worker_fast.restore_item_warnings(iw_snap, nil)
		config_tab.modList = prev_config_mod_list
		if saved_group_ws then
			active_item_set.weaponSet = prev_active_ws
			restore_group_weapon_sets(saved_group_ws)
		end
		worker_delta.wipe_calculator_cache()
		for i = #saved_nodes, 1, -1 do
			local saved = saved_nodes[i]
			saved.node.allocMode = saved.prev_alloc_mode
			restore_node_ws_conditions(saved.node, saved.prev_ws_conds)
		end

		if clamp_err then rpc_error("APPLIED_STATE_MISMATCH", clamp_err) end
		if not ok_calc then error(calc_out, 0) end
		check_pob_errors()

		local resp = serialize_output_table(calc_out, params, filter_keys)
		resp.rep_item_coverage, resp.extra_mods_coverage, resp.swap_gem_coverage = rep_item_coverage, extra_mods_coverage, swap_coverage
		resp.requirement_warnings = req_warnings
		return resp
	end

	local ok_batch, batch_err = xpcall(function()
		worker_delta.wipe_calculator_cache()
		for idx, entry in ipairs(params.overrides) do results[idx] = run_override(idx, entry) end
	end, function(e)
		return is_rpc_error(e) and e or debug.traceback(e)
	end)
	restore_batch_swap()
	restore_batch_boss()
	worker_delta.wipe_calculator_cache()
	if not ok_batch then error(batch_err, 0) end

	return { state_id = current_state_id, results = results }
end

local function snapshot_current_tree_expectation()
	local req, spec = empty_expectation(), build.spec
	for node_id, node in pairs(spec.allocNodes) do
		if not (node.isGrantedPassive and node.isFreeAllocate) then
			req.nodes[node_id] = true
			if node.allocMode and node.allocMode ~= 0 then req.weapon_sets[node_id] = node.allocMode end
		end
		local override = spec.hashOverrides[node_id]
		if override and override.isAttribute and override.dn then
			req.attr_overrides[node_id] = override.dn
		elseif override and override.isMultipleChoiceVariant and override.variantEffectId then
			req.variant_overrides[node_id] = override.variantEffectId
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

	local kind, spec, config_tab = op.kind, build.spec, build.configTab
	local expected = snapshot_current_tree_expectation()
	local fail = failer("INVALID_MUTATION", "")

	if kind == "move_node_weapon_set" then
		local node_id, ws = op.node_id, op.weapon_set
		if type(node_id) ~= "number" or (ws ~= 0 and ws ~= 1 and ws ~= 2 and ws ~= 3) then
			fail("move_node_weapon_set requires numeric node_id and weapon_set in 0..3")
		end
		local node = spec.allocNodes[node_id]
		if not node then fail("passive node %d is not allocated", node_id) end
		local name = node.dn or node.type
		if node.type == "ClassStart" or node.type == "AscendClassStart" then
			fail("start node %d (%s) cannot change weapon set", node_id, name)
		end
		if node.isFreeAllocate or node.isGrantedPassive then
			fail("free/granted node %d (%s) cannot change weapon set", node_id, name)
		end
		if ws > 0 and (node.ascendancyName or node.type == "Keystone" or node.type == "Socket" or node.containJewelSocket or node.isJewelSocket) then
			fail("global node %d (%s) cannot be moved to weapon set %d", node_id, name, ws)
		end
		local weapon_set_count = worker_slots.effective_weapon_set_count(build.calcsTab.mainEnv.modDB)
		if ws > weapon_set_count then fail("weapon set %d exceeds available weapon sets (%d)", ws, weapon_set_count) end
		node.allocMode = ws
		expected.weapon_sets[node_id] = (ws ~= 0) and ws or nil
		spec:BuildAllDependsAndPaths()
	elseif kind == "set_attribute_choice" then
		local node_id, attr = op.node_id, op.attribute
		if type(node_id) ~= "number" or type(attr) ~= "string" then
			fail("set_attribute_choice requires numeric node_id and string attribute")
		end
		if not spec.allocNodes[node_id] then fail("passive node %d is not allocated", node_id) end
		spec:SwitchAttributeNode(node_id, (resolve_attribute_option(node_id, attr, {}, fail)))
		expected.attr_overrides[node_id] = attr
		spec:BuildAllDependsAndPaths()
	elseif kind == "swap_gem" then
		local group = validate_swap_gem_target(op, nil, fail)
		if op.gem_id == nil then
			table.remove(group.gemList, op.gem_index)
		else
			local gem_data = resolve_gem_data(tostring(op.gem_id), op.variant_id)
			if not gem_data then
				fail("unknown gem_id '%s'%s", op.gem_id, op.variant_id and s_format(" (variant_id='%s')", op.variant_id) or "")
			end
			group.gemList[op.gem_index] = make_gem_instance(gem_data, nil, op, false)
			expected.mutated_gem = {
				group_index = op.group_index, gem_index = op.gem_index,
				gem_id = gem_data.gameId or gem_data.id, level = op.level,
			}
		end
		build.skillsTab:ProcessSocketGroup(group)
	elseif kind == "set_config" then
		local name, value = op.name, op.value
		if type(name) ~= "string" or name == "" then fail("set_config requires non-empty string 'name'") end
		local control = config_tab.varControls[name]
		if not control then fail("unknown config key: %s", name) end
		if value == nil then
			value = config_tab.defaultState[name]
		else
			if type(value) == "table" then fail("set_config value must be boolean, number, string, or null") end
			if not config_dropdown_value_valid(control, value) then fail("invalid value '%s' for dropdown config key '%s'", value, name) end
		end
		active_config_set().input[name] = value
		config_tab:UpdateControls()
		config_tab:BuildModList()
	else
		fail("unknown mutate op kind: %s", kind)
	end
	rebuild_and_refresh()

	start_new_state()
	local applied_state = collect_applied_state(expected)
	applied_state.coverage = collect_coverage_after_mutation(op)
	return { state_id = current_state_id, applied_state = applied_state }
end

handlers.save_xml = function(params)
	require_loaded_state(params)
	local calcs_tab, temp_calcs_output = build.calcsTab, false
	if not calcs_tab.calcsOutput then
		if params.include_calcs_buffs then
			calcs_tab.calcsEnv = calcs_tab.calcs.buildOutput(build, "CALCS")
			calcs_tab.calcsOutput = calcs_tab.calcsEnv.player.output
		else
			calcs_tab.calcsOutput = calcs_tab.mainOutput
			temp_calcs_output = true
		end
	end
	local ok_save, xml = pcall(build.SaveDB, build, "poe2lab")
	if temp_calcs_output then calcs_tab.calcsOutput = nil end
	if not ok_save then error(xml, 0) end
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
	elseif kind == "inflate" then
		return _G.Inflate("test")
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
	tree_version = latestTreeVersion,
	luajit_version = jit.version,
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
