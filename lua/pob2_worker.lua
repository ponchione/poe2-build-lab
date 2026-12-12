-- lua/pob2_worker.lua
-- Persistent JSON-lines headless PathOfBuilding-PoE2 worker (§6.2).
-- Runs against an unmodified vendor/PathOfBuilding-PoE2 checkout with CWD = src/.

local stdout = io.stdout
local stderr = io.stderr
local stdin = io.stdin

-- Route all PoB2 startup/runtime prints to stderr so stdout carries only protocol frames.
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

-- Surface any startup failure recorded in promptMsg instead of proceeding silently.
if __mainObject__ and __mainObject__.promptMsg then
	stderr:write("[pob2_worker] PoB2 startup promptMsg: ", tostring(__mainObject__.promptMsg), "\n")
	stderr:flush()
	os.exit(2)
end

-- Prevent PoB2 devMode from attempting to auto-save ~~temp~~.xml during buildMode:Shutdown()
-- on subsequent loadBuildFromXML() calls (Modules/Build.lua:1123).
if main then
	main.disableDevAutoSave = true
end

-- Replace stubbed Inflate/Deflate with loud errors (§6.2) so any future engine
-- path that requires compression fails explicitly rather than returning "".
_G.Inflate = function()
	error("Inflate is disabled in headless pob2_worker", 2)
end
_G.Deflate = function()
	error("Deflate is disabled in headless pob2_worker", 2)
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
	for k in pairs(tbl) do
		keys[#keys + 1] = k
	end
	table.sort(keys)
	return keys
end

local function send_frame(tbl)
	local encoded, err = dkjson.encode(tbl)
	if not encoded then
		error("dkjson.encode failed: " .. tostring(err), 2)
	end
	stdout:write(encoded, "\n")
	stdout:flush()
end

local function pob2_version_string()
	local num = (launch and launch.versionNumber) or "?"
	local branch = launch and launch.versionBranch
	if branch and branch ~= "" then
		return tostring(num) .. " " .. tostring(branch)
	end
	return tostring(num)
end

-- Sentinel table for structured protocol errors (as opposed to unexpected Lua runtime errors).
local RPC_ERROR_MT = {}
local function rpc_error(code, message)
	error(setmetatable({ code = code, message = message }, RPC_ERROR_MT), 0)
end

local function is_rpc_error(v)
	return type(v) == "table" and getmetatable(v) == RPC_ERROR_MT
end

local function check_pob_errors()
	if launch and launch.promptMsg then
		local msg = tostring(launch.promptMsg)
		launch.promptMsg = nil
		rpc_error("POB_PROMPT_ERROR", msg)
	end
	if main and main.popups and main.popups[1] then
		local popup = main.popups[1]
		local title = tostring(popup.title or "PoB2 popup")
		wipeTable(main.popups)
		rpc_error("POB_PROMPT_ERROR", "PoB2 opened popup: " .. title)
	end
end

-- Monotonic state identifier incremented on every successful load or mutate.
local current_state_id = 0

local function require_loaded_state(params)
	if current_state_id == 0 or not build or not build.spec or not build.calcsTab then
		rpc_error("STATE_ID_MISMATCH", "no build is currently loaded")
	end
	local req_id = params.state_id
	if type(req_id) ~= "number" or req_id ~= current_state_id then
		rpc_error(
			"STATE_ID_MISMATCH",
			string.format("expected state_id %d, got %s", current_state_id, tostring(req_id))
		)
	end
end

local function wipe_all_caches()
	if GlobalCache and GlobalCache.cachedData then
		wipeGlobalCache()
	end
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
		build.configTab.calcFunc, build.configTab.calcBase = build.calcsTab:GetMiscCalculator()
	end
	check_pob_errors()
end

-- ---------------------------------------------------------------------------
-- Coverage inspection (§2.5, §6.2, §8 Q8)
-- ---------------------------------------------------------------------------

local ITEM_MOD_LINE_LISTS = {
	"buffModLines",
	"enchantModLines",
	"runeModLines",
	"classRequirementModLines",
	"implicitModLines",
	"explicitModLines",
}

local function inspect_item_coverage(item, slot_name)
	if not item then
		return nil
	end
	local unparsed = json_array()
	local partial = json_array()

	for _, list_name in ipairs(ITEM_MOD_LINE_LISTS) do
		local mod_lines = item[list_name]
		if type(mod_lines) == "table" then
			for _, mod_line in ipairs(mod_lines) do
				if not mod_line.disabled and (not item.CheckModLineVariant or item:CheckModLineVariant(mod_line)) then
					if mod_line.extra then
						local line_text = tostring(mod_line.line or "")
						local extra_text = tostring(mod_line.extra)
						if not mod_line.modList or #mod_line.modList == 0 then
							unparsed[#unparsed + 1] = line_text
						else
							partial[#partial + 1] = {
								line = line_text,
								extra = extra_text,
							}
						end
					end
				end
			end
		end
	end

	if #unparsed == 0 and #partial == 0 then
		return nil
	end
	return {
		slot = slot_name or "",
		item_id = item.id,
		name = tostring(item.name or item.title or ""),
		unparsed_lines = unparsed,
		partial_lines = partial,
	}
end

local function collect_passive_coverage()
	local issues = json_array()
	local total = 0
	if not build or not build.spec or not build.spec.allocNodes then
		return total, issues
	end
	for _, node_id in ipairs(sorted_numeric_keys(build.spec.allocNodes)) do
		local node = build.spec.allocNodes[node_id]
		if node then
			total = total + 1
			local unparsed = json_array()
			local partial = json_array()
			local inspected_mods = false
			if node.sd and node.mods then
				inspected_mods = true
				local i = 1
				local n = #node.sd
				while i <= n do
					local mod_entry = node.mods[i]
					if mod_entry and not mod_entry.combined then
						local line_parts = { tostring(node.sd[i]) }
						local j = i + 1
						while j <= n and node.mods[j] and node.mods[j].combined do
							line_parts[#line_parts + 1] = tostring(node.sd[j])
							j = j + 1
						end
						local full_line = table.concat(line_parts, " ")
						if not mod_entry.list or #mod_entry.list == 0 then
							unparsed[#unparsed + 1] = full_line
						elseif mod_entry.extra then
							partial[#partial + 1] = {
								line = full_line,
								extra = tostring(mod_entry.extra),
							}
						end
					end
					i = i + 1
				end
			end
			-- Derive unknown/extra from actual parsed mods when present so stale flags
			-- copied from base nodes (via PassiveSpec:ReplaceNode or metatable __index)
			-- never leak onto clean class/ascendancy/variant overrides (H8).
			local has_unknown = #unparsed > 0 or (not inspected_mods and not not rawget(node, "unknown"))
			local has_extra = #partial > 0 or (not inspected_mods and not not rawget(node, "extra"))
			if has_unknown or has_extra then
				issues[#issues + 1] = {
					node_id = node_id,
					name = tostring(node.dn or node.name or ""),
					unknown = has_unknown,
					extra = has_extra,
					unparsed_lines = unparsed,
					partial_lines = partial,
				}
			end
		end
	end
	return total, issues
end

local function collect_equipped_items_coverage()
	local issues = json_array()
	local total = 0
	if not build or not build.itemsTab or not build.itemsTab.orderedSlots then
		return total, issues
	end
	for _, slot in ipairs(build.itemsTab.orderedSlots) do
		local slot_name = slot.slotName
		local item = nil
		if slot.nodeId then
			if build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId] then
				local jewel_id = build.spec.jewels and build.spec.jewels[slot.nodeId]
				if jewel_id and jewel_id > 0 then
					item = build.itemsTab.items[jewel_id]
				end
			end
		elseif slot.selItemId and slot.selItemId > 0 then
			item = build.itemsTab.items[slot.selItemId]
		end
		if item then
			total = total + 1
			local cov = inspect_item_coverage(item, slot_name)
			if cov then
				issues[#issues + 1] = cov
			end
		end
	end
	return total, issues
end

-- Q8 runtime signal: mirrors Classes/GemTooltip.lua:17,365-380 & Modules/CalcActiveSkill.lua:88.
-- Uses calcLib.buildSkillInstanceStats + build.data.describeStats to inspect every
-- described stat line across ALL granted effects on each enabled gem/support (including
-- additionalGrantedEffectIds via gemData.grantedEffectList, C6), checking read-only
-- against rawget(statSet.statMap, stat) and build.data.skillStatMap[stat].
local function collect_gem_coverage()
	local issues = json_array()
	local total = 0
	if not build or not build.skillsTab or not build.skillsTab.socketGroupList then
		return total, issues
	end
	local describe_stats = build.data and build.data.describeStats
	local skill_stat_map = (build.data and build.data.skillStatMap) or {}
	local include_alt_quality = build.calcsTab
		and build.calcsTab.mainEnv
		and build.calcsTab.mainEnv.modDB
		and build.calcsTab.mainEnv.modDB:Flag(nil, "GemlingQuality")
		or false

	for group_index, socket_group in ipairs(build.skillsTab.socketGroupList) do
		if socket_group.enabled ~= false then
			for gem_index, gem_instance in ipairs(socket_group.gemList or {}) do
				if gem_instance.enabled ~= false then
					local primary_granted = gem_instance.grantedEffect
						or (gem_instance.gemData and gem_instance.gemData.grantedEffect)
					local effects = {}
					local seen_effects = {}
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
						for _, eff in ipairs(gem_instance.gemData.grantedEffectList) do
							add_effect(eff)
						end
					end
					add_effect(primary_granted)

					if #effects > 0 then
						local header_effect = primary_granted or effects[1]
						total = total + 1
						local unsupported = json_array()
						if describe_stats then
							local display_instance = gem_instance.displayEffect or gem_instance
							for _, effect in ipairs(effects) do
								for _, stat_set in ipairs(effect.statSets) do
									if stat_set.statDescriptionScope then
										local ok_stats, stats = pcall(
											calcLib.buildSkillInstanceStats,
											display_instance,
											effect,
											stat_set,
											include_alt_quality
										)
										if ok_stats and type(stats) == "table" then
											local ok_desc, descriptions, line_map = pcall(
												describe_stats,
												stats,
												stat_set.statDescriptionScope
											)
											if ok_desc and type(descriptions) == "table" then
												line_map = line_map or {}
												local local_map = stat_set.statMap
												local label = (stat_set.label and stat_set.label ~= "" and stat_set.label)
													or effect.name
													or effect.id
													or ""
												for _, line in ipairs(descriptions) do
													local stat_name = line_map[line]
													local mapped = false
													if stat_name then
														if local_map and rawget(local_map, stat_name) ~= nil then
															mapped = true
														elseif skill_stat_map[stat_name] ~= nil then
															mapped = true
														end
													end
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
							issues[#issues + 1] = {
								group_index = group_index,
								gem_index = gem_index,
								gem_id = (gem_instance.gemData and gem_instance.gemData.gameId) or gem_instance.gemId,
								skill_id = header_effect.id,
								name = tostring(
									(gem_instance.gemData and gem_instance.gemData.name)
										or header_effect.name
										or gem_instance.nameSpec
										or ""
								),
								is_support = not not header_effect.support,
								unsupported_lines = unsupported,
							}
						end
					end
				end
			end
		end
	end

	return total, issues
end

local function collect_coverage()
	local total_passives, passive_issues = collect_passive_coverage()
	local total_items, item_issues = collect_equipped_items_coverage()
	local total_gems, gem_issues = collect_gem_coverage()
	return {
		total_passives = total_passives,
		passives = passive_issues,
		total_items = total_items,
		items = item_issues,
		total_gems = total_gems,
		gems = gem_issues,
	}
end

-- ---------------------------------------------------------------------------
-- XML pre-parse for requested vs applied state verification (§6.2)
-- ---------------------------------------------------------------------------

local function non_empty_attr(v)
	if type(v) == "string" and v ~= "" and v ~= "nil" then
		return v
	end
	return nil
end

local function extract_requested_from_xml(xml_text)
	local db_xml, err_msg = common.xml.ParseXML(xml_text)
	if err_msg then
		rpc_error("LOAD_ERROR", "XML parse error: " .. tostring(err_msg))
	end
	if not db_xml or not db_xml[1] or db_xml[1].elem ~= "PathOfBuilding2" then
		rpc_error("LOAD_ERROR", "XML root element must be PathOfBuilding2")
	end

	local root = db_xml[1]
	local req = {
		level = nil,
		char_level_auto = false,
		class_id = nil,
		class_internal_id = nil,
		ascend_id = nil,
		ascendancy_internal_id = nil,
		active_weapon_set = nil,
		nodes = {},
		weapon_sets = {},
		attr_overrides = {},
		variant_overrides = {},
		sockets = {},
		item_ids = {},
		slots = {},
		rune_slots = {},
		skill_gems = {},
		skill_groups = {},
		config_inputs = {},
	}

	-- 1. <Build>
	for _, child in ipairs(root) do
		if type(child) == "table" and child.elem == "Build" then
			local a = child.attrib or {}
			if a.level then
				req.level = tonumber(a.level)
			end
			req.char_level_auto = (a.characterLevelAutoMode == "true")
			break
		end
	end

	-- 2. <Tree> / <Spec>
	local active_spec_elem = nil
	for _, child in ipairs(root) do
		if type(child) == "table" and child.elem == "Tree" then
			local active_idx = tonumber((child.attrib or {}).activeSpec) or 1
			local specs = {}
			for _, sub in ipairs(child) do
				if type(sub) == "table" and sub.elem == "Spec" then
					specs[#specs + 1] = sub
				end
			end
			active_spec_elem = specs[active_idx] or specs[1]
			break
		elseif type(child) == "table" and child.elem == "Spec" then
			active_spec_elem = child
			break
		end
	end

	if active_spec_elem then
		local sa = active_spec_elem.attrib or {}
		if sa.classId then
			req.class_id = tonumber(sa.classId)
		end
		if sa.classInternalId then
			req.class_internal_id = tonumber(sa.classInternalId)
		end
		if sa.ascendClassId then
			req.ascend_id = tonumber(sa.ascendClassId)
		end
		if sa.ascendancyInternalId ~= nil then
			req.ascendancy_internal_id = tostring(sa.ascendancyInternalId)
		end
		if sa.nodes then
			for id_str in sa.nodes:gmatch("%d+") do
				local nid = tonumber(id_str)
				if nid then
					req.nodes[nid] = true
				end
			end
		end
		for _, sub in ipairs(active_spec_elem) do
			if type(sub) == "table" then
				if sub.elem and sub.elem:match("^WeaponSet(%d+)$") then
					local ws = tonumber(sub.elem:match("^WeaponSet(%d+)$"))
					local nodes_str = (sub.attrib or {}).nodes or ""
					for id_str in nodes_str:gmatch("%d+") do
						local nid = tonumber(id_str)
						if nid then
							req.nodes[nid] = true
							req.weapon_sets[nid] = ws
						end
					end
				elseif sub.elem == "Sockets" then
					for _, sock in ipairs(sub) do
						if type(sock) == "table" and sock.elem == "Socket" then
							local nid = tonumber((sock.attrib or {}).nodeId)
							local iid = tonumber((sock.attrib or {}).itemId)
							if nid and iid and iid > 0 then
								req.sockets[nid] = iid
							end
						end
					end
				elseif sub.elem == "Overrides" then
					for _, ov in ipairs(sub) do
						if type(ov) == "table" and ov.elem == "AttributeOverride" then
							local oa = ov.attrib or {}
							for id_str in (oa.strNodes or ""):gmatch("%d+") do
								req.attr_overrides[tonumber(id_str)] = "Strength"
							end
							for id_str in (oa.dexNodes or ""):gmatch("%d+") do
								req.attr_overrides[tonumber(id_str)] = "Dexterity"
							end
							for id_str in (oa.intNodes or ""):gmatch("%d+") do
								req.attr_overrides[tonumber(id_str)] = "Intelligence"
							end
							for _, other in ipairs(ov) do
								if type(other) == "table" and other.elem == "other" then
									local oid = tonumber((other.attrib or {}).id)
									local dn = (other.attrib or {}).dn
									if oid and dn then
										req.attr_overrides[oid] = tostring(dn)
									end
								end
							end
						elseif type(ov) == "table" and ov.elem == "VariantOverride" then
							local nid = tonumber((ov.attrib or {}).nodeId)
							local eid = tonumber((ov.attrib or {}).effectId)
							if nid and eid then
								req.variant_overrides[nid] = eid
							end
						end
					end
				end
			end
		end
	end

	-- 3. <Items>
	for _, child in ipairs(root) do
		if type(child) == "table" and child.elem == "Items" then
			local items_attrib = child.attrib or {}
			local active_set_id = tonumber(items_attrib.activeItemSet) or 1
			local active_item_set_elem = nil
			local first_item_set_elem = nil
			local legacy_slots = {}
			for _, sub in ipairs(child) do
				if type(sub) == "table" then
					if sub.elem == "Item" then
						local iid = tonumber((sub.attrib or {}).id)
						if iid then
							req.item_ids[#req.item_ids + 1] = iid
						end
					elseif sub.elem == "Slot" then
						local name = (sub.attrib or {}).name
						local iid = tonumber((sub.attrib or {}).itemId)
						if name and iid and iid > 0 then
							legacy_slots[#legacy_slots + 1] = { slot = name, item_id = iid }
						end
					elseif sub.elem == "ItemSet" then
						if not first_item_set_elem then
							first_item_set_elem = sub
						end
						if tonumber((sub.attrib or {}).id) == active_set_id then
							active_item_set_elem = sub
						end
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
						local name = (sub.attrib or {}).name
						local iid = tonumber((sub.attrib or {}).itemId)
						if name and iid and iid > 0 then
							req.slots[#req.slots + 1] = { slot = name, item_id = iid }
						end
					elseif type(sub) == "table" and sub.elem == "RuneSlot" then
						local ra = sub.attrib or {}
						req.rune_slots[#req.rune_slots + 1] = {
							slot_name = tostring(ra.slotName or ""),
							rune_name = tostring(ra.runeName or "None"),
						}
					end
				end
			else
				req.active_weapon_set = tonumber(items_attrib.weaponSet)
					or (items_attrib.useSecondWeaponSet == "true" and 2 or nil)
				req.slots = legacy_slots
			end
			break
		end
	end

	-- 4. <Skills>
	for _, child in ipairs(root) do
		if type(child) == "table" and child.elem == "Skills" then
			local active_skill_set_id = tonumber((child.attrib or {}).activeSkillSet) or 1
			local skill_elems = {}
			local chosen_set = nil
			local first_set = nil
			for _, sub in ipairs(child) do
				if type(sub) == "table" then
					if sub.elem == "SkillSet" then
						if not first_set then
							first_set = sub
						end
						if tonumber((sub.attrib or {}).id) == active_skill_set_id then
							chosen_set = sub
						end
					elseif sub.elem == "Skill" then
						skill_elems[#skill_elems + 1] = sub
					end
				end
			end
			if chosen_set or first_set then
				skill_elems = {}
				for _, sub in ipairs(chosen_set or first_set) do
					if type(sub) == "table" and sub.elem == "Skill" then
						skill_elems[#skill_elems + 1] = sub
					end
				end
			end
			local g_idx = 0
			for _, skill_node in ipairs(skill_elems) do
				local sa = skill_node.attrib or {}
				if sa.removed ~= "true" then
					g_idx = g_idx + 1
					local gems = {}
					req.skill_gems[g_idx] = gems
					local gem_idx = 0
					for _, gem_node in ipairs(skill_node) do
						if type(gem_node) == "table" and gem_node.elem == "Gem" then
							gem_idx = gem_idx + 1
							local ga = gem_node.attrib or {}
							gems[gem_idx] = {
								gem_id = non_empty_attr(ga.gemId),
								skill_id = non_empty_attr(ga.skillId),
								variant_id = non_empty_attr(ga.variantId),
								name_spec = non_empty_attr(ga.nameSpec),
								level = tonumber(ga.level),
							}
						end
					end
					req.skill_groups[g_idx] = {
						enabled = (sa.active == "true" or sa.enabled == "true"),
						include_in_full_dps = (sa.includeInFullDPS == "true"),
						source = non_empty_attr(sa.source),
						slot = non_empty_attr(sa.slot),
						label = non_empty_attr(sa.label),
						set1 = (sa.set1 ~= nil and sa.set1 ~= "nil") and (sa.set1 == "true") or nil,
						set2 = (sa.set2 ~= nil and sa.set2 ~= "nil") and (sa.set2 == "true") or nil,
						set3 = (sa.set3 ~= nil and sa.set3 ~= "nil") and (sa.set3 == "true") or nil,
						gems = gems,
					}
				end
			end
			break
		end
	end

	-- 5. <Config>
	for _, child in ipairs(root) do
		if type(child) == "table" and child.elem == "Config" then
			local active_cfg_id = tonumber((child.attrib or {}).activeConfigSet) or 1
			local chosen_set = nil
			local first_set = nil
			local direct_elems = {}
			for _, sub in ipairs(child) do
				if type(sub) == "table" then
					if sub.elem == "ConfigSet" then
						if not first_set then
							first_set = sub
						end
						if tonumber((sub.attrib or {}).id) == active_cfg_id then
							chosen_set = sub
						end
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
					req.config_inputs[#req.config_inputs + 1] = {
						name = tostring(ia.name),
						is_placeholder = (cfg_node.elem == "Placeholder"),
					}
				end
			end
			break
		end
	end

	return req
end

-- ---------------------------------------------------------------------------
-- Applied-state report (§6.2)
-- ---------------------------------------------------------------------------

local function collect_warnings()
	local warnings = json_array()
	if build and build.controls and build.controls.warnings and build.controls.warnings.lines then
		for _, line in ipairs(build.controls.warnings.lines) do
			warnings[#warnings + 1] = tostring(line)
		end
	end
	return warnings
end

-- Mirrors Modules/Build.lua:2476-2585 (`AddDisplayStatList`, `InsertItemWarnings`,
-- and passive-budget warnings from `EstimatePlayerProgress`) so overridden `eval`
-- calls return warnings derived from the overridden env rather than stale mainEnv (H2).
local COST_WARNING_POOLS = {
	{ "Life", "LifeCostWarningList" },
	{ "Mana", "ManaCostWarningList" },
	{ "Runic Ward", "WardCostWarningList" },
	{ "Rage", "RageCostWarningList" },
	{ "Energy Shield", "ESCostWarningList" },
}
local PCT_COST_WARNING_POOLS = {
	{ "Unreserved life", "LifePercentCostPercentCostWarningList" },
	{ "Unreserved Mana", "ManaPercentCostPercentCostWarningList" },
}

local function collect_warnings_for_env(env)
	local warnings = json_array()
	local seen = {}
	local function add_warning(msg)
		if msg and type(msg) == "string" and not seen[msg] then
			seen[msg] = true
			warnings[#warnings + 1] = msg
		end
	end

	local function collect_actor_warnings(stat_list, actor)
		if not actor or not actor.output then
			return
		end
		local skill_flags = actor.mainSkill
			and actor.mainSkill.activeEffect
			and actor.mainSkill.activeEffect.statSet
			and actor.mainSkill.activeEffect.statSet.skillFlags
			or {}
		for _, stat_data in ipairs(stat_list or {}) do
			if not stat_data.flag or skill_flags[stat_data.flag] then
				if stat_data.stat and stat_data.warnFunc then
					local stat_val = actor.output[stat_data.stat]
					if stat_val and stat_data.childStat then
						stat_val = stat_val[stat_data.childStat]
					end
					if stat_val and ((stat_data.condFunc and stat_data.condFunc(stat_val, actor.output)) or not stat_data.condFunc) then
						local v = stat_data.warnFunc(stat_val, actor.output)
						if v then
							add_warning(v)
						end
					end
				end
			end
		end
		for _, pair in ipairs(COST_WARNING_POOLS) do
			local pool, warning_flag = pair[1], pair[2]
			local list = actor.output[warning_flag]
			if list and #list > 0 then
				local pool_label = (actor.output.EnergyShieldProtectsMana and pool == "Mana")
					and "Energy Shield and Mana"
					or pool
				add_warning("You do not have enough " .. pool_label .. " to use: " .. table.concat(list, ", "))
			end
		end
		for _, pair in ipairs(PCT_COST_WARNING_POOLS) do
			local pool, warning_flag = pair[1], pair[2]
			local list = actor.output[warning_flag]
			if list and #list > 0 then
				add_warning("You do not have enough " .. pool .. "% to use: " .. table.concat(list, ", "))
			end
		end
		if actor.output.EternalLifeWarning then
			add_warning("You cannot pay Life costs of skills while You have Energy Shield and have Eternal Life allocated")
		end
	end

	if env.minion then
		collect_actor_warnings(build.minionDisplayStats, env.minion)
	end
	collect_actor_warnings(build.displayStats, env.player)

	local item_warnings = env.itemWarnings or {}
	if item_warnings.jewelLimitWarning then
		for _, warning in ipairs(item_warnings.jewelLimitWarning) do
			add_warning("You are exceeding jewel limit with the jewel " .. tostring(warning))
		end
	end
	if item_warnings.augmentLimitWarning then
		for _, warning in ipairs(item_warnings.augmentLimitWarning) do
			add_warning("You are exceeding augment limit with: " .. tostring(warning))
		end
	end
	if item_warnings.socketLimitWarning then
		for _, warning in ipairs(item_warnings.socketLimitWarning) do
			add_warning("You have too many gems in your " .. tostring(warning) .. " socket group")
		end
	end
	if item_warnings.lineageSupportGemLimitWarning then
		for _, warning in ipairs(item_warnings.lineageSupportGemLimitWarning) do
			add_warning(
				"You have too many "
					.. tostring(warning[1])
					.. " lineage support gems allocated. Max allowed is "
					.. tostring(warning[2])
					.. "."
					.. (warning[3] and (" Locations: " .. table.concat(warning[3], ", ")) or "")
			)
		end
	end
	if item_warnings.gemGroupCountWarning then
		for _, warning in ipairs(item_warnings.gemGroupCountWarning) do
			add_warning(
				"You have too many gem groups allocated. Max allowed is "
					.. tostring(warning[1])
					.. ". You have "
					.. tostring(warning[2])
					.. " non-item/non-granted gem groups allocated."
			)
		end
	end

	-- Preserve passive-tree / ascendancy / weapon-set budget warnings from EstimatePlayerProgress(),
	-- which depend on the spec tree & level (invariant across eval weapon_set/main_socket_group).
	if build and build.controls and build.controls.warnings and build.controls.warnings.lines then
		for _, line in ipairs(build.controls.warnings.lines) do
			local s = tostring(line)
			if s:match("^You have too many passive points")
				or s:match("^You have too many ascendancy points")
				or s:match("^You have too many secondary ascendancy points")
				or s:match("^You have allocated %d+ too many weapon set")
				or s:match("^You have %d+ Weapon set %d+ passives available")
			then
				add_warning(s)
			end
		end
	end

	return warnings
end

local function collect_non_default_config()
	local non_default = json_object()
	local custom_mods = json_array()
	if not build or not build.configTab then
		return non_default, custom_mods
	end
	local config_tab = build.configTab
	local config_set = config_tab.configSets and config_tab.configSets[config_tab.activeConfigSetId]
	if not config_set then
		return non_default, custom_mods
	end
	local input = config_set.input or {}
	local defaults = config_tab.defaultState or {}

	for _, k in ipairs(sorted_keys(input)) do
		local v = input[k]
		local vt = type(v)
		if vt == "number" or vt == "boolean" or vt == "string" then
			local default_val = defaults[k]
			if default_val == nil then
				if vt == "number" then
					default_val = 0
				elseif vt == "boolean" then
					default_val = false
				elseif vt == "string" then
					default_val = ""
				end
			end
			if v ~= default_val then
				non_default[tostring(k)] = v
			end
		end
	end

	if config_set.customModsList then
		for _, block in ipairs(config_set.customModsList) do
			if block.enabled ~= false and type(block.text) == "string" and block.text:match("%S") then
				custom_mods[#custom_mods + 1] = block.text
			end
		end
	end

	return non_default, custom_mods
end

local function parent_slot_socket_error(slot, items_tab, main_mod_db)
	if not slot or not slot.parentSlot then
		return nil
	end
	local parent_slot_name = slot.parentSlot.slotName
	local parent_slot = items_tab.slots[parent_slot_name]
	local parent_item = parent_slot and items_tab.items[parent_slot.selItemId]
	local parent_hidden = (parent_slot_name == "Ring 3")
		and not (main_mod_db and main_mod_db:Flag(nil, "AdditionalRingSlot"))
	local socket_count = (parent_item and parent_item.jewelSocketCount) or 0
	local slot_num = slot.slotNum or tonumber((slot.slotName or ""):match("(%d+)$")) or 1
	if parent_hidden then
		return "parent slot 'Ring 3' requires AdditionalRingSlot"
	elseif not parent_item or socket_count < slot_num then
		return string.format(
			"parent slot '%s' has %d jewel socket(s), cannot hold socket #%d",
			parent_slot_name,
			socket_count,
			slot_num
		)
	end
	return nil
end

local function config_dropdown_value_valid(control, val)
	if not control or control._className ~= "DropDownControl" or val == nil then
		return true
	end
	if type(control.list) ~= "table" then
		return true
	end
	for _, opt in ipairs(control.list) do
		if type(opt) == "table" then
			if opt.val == val then
				return true
			end
		elseif opt == val then
			return true
		end
	end
	return false
end

local function is_option_unlocked(option, alloc_nodes, extra_add_ids)
	if not option or not option.unlockedBy then
		return true
	end
	for _, unlock_id in ipairs(option.unlockedBy) do
		if (alloc_nodes and alloc_nodes[unlock_id]) or (extra_add_ids and extra_add_ids[unlock_id]) then
			return true
		end
	end
	return false
end

local function collect_applied_state(requested)
	local spec = build.spec
	local tree = spec.tree
	local cur_class = tree.classes[spec.curClassId]
	local class_internal_id = cur_class and cur_class.integerId or nil
	local cur_asc = cur_class and cur_class.classes and cur_class.classes[spec.curAscendClassId]
	local ascend_internal_id = (cur_asc and cur_asc.internalId) or ""
	local items_tab = build.itemsTab
	local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
	local weapon_set_count = items_tab:GetWeaponSetCount(main_mod_db)

	-- 1. Identity mismatches
	local identity_mismatches = json_array()
	if requested then
		if requested.level and not requested.char_level_auto and not build.characterLevelAutoMode then
			if build.characterLevel ~= requested.level then
				identity_mismatches[#identity_mismatches + 1] = string.format(
					"level mismatch: requested %d, applied %d",
					requested.level,
					build.characterLevel
				)
			end
		end
		if requested.class_internal_id ~= nil and class_internal_id ~= requested.class_internal_id then
			identity_mismatches[#identity_mismatches + 1] = string.format(
				"class_internal_id mismatch: requested %s, applied %s",
				tostring(requested.class_internal_id),
				tostring(class_internal_id)
			)
		elseif requested.class_internal_id == nil and requested.class_id ~= nil and spec.curClassId ~= requested.class_id then
			identity_mismatches[#identity_mismatches + 1] = string.format(
				"class_id mismatch: requested %s, applied %s",
				tostring(requested.class_id),
				tostring(spec.curClassId)
			)
		end
		if requested.ascendancy_internal_id ~= nil then
			if requested.ascendancy_internal_id == "" then
				if spec.curAscendClassId ~= 0 then
					identity_mismatches[#identity_mismatches + 1] = string.format(
						"ascendancy mismatch: requested none, applied %s (%d)",
						tostring(ascend_internal_id),
						spec.curAscendClassId
					)
				end
			elseif ascend_internal_id ~= requested.ascendancy_internal_id then
				identity_mismatches[#identity_mismatches + 1] = string.format(
					"ascendancy_internal_id mismatch: requested %s, applied %s",
					tostring(requested.ascendancy_internal_id),
					tostring(ascend_internal_id)
				)
			end
		elseif requested.ascend_id ~= nil and spec.curAscendClassId ~= requested.ascend_id then
			identity_mismatches[#identity_mismatches + 1] = string.format(
				"ascend_id mismatch: requested %s, applied %s",
				tostring(requested.ascend_id),
				tostring(spec.curAscendClassId)
			)
		end
		if requested.active_weapon_set ~= nil and requested.active_weapon_set > weapon_set_count then
			identity_mismatches[#identity_mismatches + 1] = string.format(
				"active weapon_set %d exceeds available weapon sets (%d)",
				requested.active_weapon_set,
				weapon_set_count
			)
		end
	end

	-- 2. Kept passives, dropped passives, weapon-set mismatches, illegal WS nodes (H3.1)
	local kept_passives = json_array()
	local illegal_weapon_set_nodes = json_array()
	for _, node_id in ipairs(sorted_numeric_keys(spec.allocNodes)) do
		local node = spec.allocNodes[node_id]
		local mode = node.allocMode or 0
		kept_passives[#kept_passives + 1] = {
			node_id = node_id,
			alloc_mode = mode,
			name = tostring(node.dn or node.name or ""),
			granted = not not (node.isGrantedPassive and node.isFreeAllocate),
		}
		if mode > weapon_set_count then
			illegal_weapon_set_nodes[#illegal_weapon_set_nodes + 1] = node_id
		end
	end

	local dropped_passives = json_array()
	local weapon_set_mismatches = json_array()
	if requested and requested.nodes then
		for _, node_id in ipairs(sorted_numeric_keys(requested.nodes)) do
			local applied_node = spec.allocNodes[node_id]
			if not applied_node then
				dropped_passives[#dropped_passives + 1] = node_id
			else
				local req_mode = (requested.weapon_sets and requested.weapon_sets[node_id]) or 0
				local app_mode = applied_node.allocMode or 0
				if req_mode ~= app_mode then
					weapon_set_mismatches[#weapon_set_mismatches + 1] = {
						node_id = node_id,
						requested_mode = req_mode,
						applied_mode = app_mode,
					}
				end
			end
		end
	end

	-- 3. Attribute choices, unassigned generic attribute nodes, attribute override mismatches
	local attribute_choices = json_object()
	local unassigned_attribute_nodes = json_array()
	local attribute_override_mismatches = json_array()

	for _, node_id in ipairs(sorted_numeric_keys(spec.allocNodes)) do
		local tree_node = tree.nodes[node_id]
		if tree_node and tree_node.isAttribute then
			local ov = spec.hashOverrides and spec.hashOverrides[node_id]
			if ov and ov.dn then
				attribute_choices[tostring(node_id)] = tostring(ov.dn)
			else
				unassigned_attribute_nodes[#unassigned_attribute_nodes + 1] = node_id
			end
		end
	end

	if requested and requested.attr_overrides then
		for _, node_id in ipairs(sorted_numeric_keys(requested.attr_overrides)) do
			local req_attr = requested.attr_overrides[node_id]
			local ov = spec.hashOverrides and spec.hashOverrides[node_id]
			local app_attr = ov and ov.dn or nil
			if app_attr ~= req_attr then
				attribute_override_mismatches[#attribute_override_mismatches + 1] = string.format(
					"node %d attribute override mismatch: requested %s, applied %s",
					node_id,
					tostring(req_attr),
					tostring(app_attr)
				)
			end
		end
	end

	-- 4. Variant choices & mismatches
	local variant_choices = json_object()
	local variant_override_mismatches = json_array()

	for _, node_id in ipairs(sorted_numeric_keys(spec.allocNodes)) do
		local tree_node = tree.nodes[node_id]
		if tree_node and tree_node.isMultipleChoiceVariant then
			local ov = spec.hashOverrides and spec.hashOverrides[node_id]
			if ov and ov.variantEffectId then
				variant_choices[tostring(node_id)] = ov.variantEffectId
			else
				variant_override_mismatches[#variant_override_mismatches + 1] = string.format(
					"allocated variant node %d has no variant effect selected",
					node_id
				)
			end
		end
	end

	if requested and requested.variant_overrides then
		for _, node_id in ipairs(sorted_numeric_keys(requested.variant_overrides)) do
			local req_eff = requested.variant_overrides[node_id]
			local ov = spec.hashOverrides and spec.hashOverrides[node_id]
			local app_eff = ov and ov.variantEffectId or nil
			if app_eff ~= req_eff then
				variant_override_mismatches[#variant_override_mismatches + 1] = string.format(
					"node %d variant override mismatch: requested %s, applied %s",
					node_id,
					tostring(req_eff),
					tostring(app_eff)
				)
			end
		end
	end

	-- 5. Unresolved gems & requested <Skill> group survival / integrity (C2, H3.4, H3.5, H3.7)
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
				-- Legacy-adopted granted skill written without `source` in XML.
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
				skill_mismatches[#skill_mismatches + 1] = string.format(
					"requested skill group #%d (source=%s, slot=%s, gems=%d) did not survive CalcSetup",
					req_g_idx,
					tostring(req_group.source or ""),
					tostring(req_group.slot or ""),
					#req_group.gems
				)
			else
				matched_group_indices[app_idx] = true

				local app_enabled = (app_group.enabled ~= false)
				if app_enabled ~= req_group.enabled then
					skill_mismatches[#skill_mismatches + 1] = string.format(
						"skill group #%d enabled mismatch: requested %s, applied %s",
						req_g_idx,
						tostring(req_group.enabled),
						tostring(app_enabled)
					)
				end

				local app_full_dps = (app_group.includeInFullDPS == true)
				if app_full_dps ~= req_group.include_in_full_dps then
					skill_mismatches[#skill_mismatches + 1] = string.format(
						"skill group #%d includeInFullDPS mismatch: requested %s, applied %s",
						req_g_idx,
						tostring(req_group.include_in_full_dps),
						tostring(app_full_dps)
					)
				end

				-- Detect ReconcileSocketGroupWeaponSets silently flipping set1/set2/set3 (H3.4).
				for ws = 1, 3 do
					local key = "set" .. ws
					if req_group[key] ~= nil then
						local app_ws = (app_group[key] ~= false)
						if app_ws ~= req_group[key] then
							skill_mismatches[#skill_mismatches + 1] = string.format(
								"skill group #%d %s mismatch: requested %s, applied %s",
								req_g_idx,
								key,
								tostring(req_group[key]),
								tostring(app_ws)
							)
						end
					end
				end

				local app_gems = app_group.gemList or {}
				if #app_gems ~= #req_group.gems then
					skill_mismatches[#skill_mismatches + 1] = string.format(
						"skill group #%d gem count mismatch: requested %d, applied %d",
						req_g_idx,
						#req_group.gems,
						#app_gems
					)
				end

				for gem_idx, req_gem in ipairs(req_group.gems) do
					local app_gem = app_gems[gem_idx]
					if not app_gem then
						skill_mismatches[#skill_mismatches + 1] = string.format(
							"skill group #%d gem #%d (%s) was dropped during CalcSetup",
							req_g_idx,
							gem_idx,
							tostring(req_gem.gem_id or req_gem.skill_id or req_gem.name_spec or "unknown")
						)
					else
						local is_unresolved = (app_gem.gemData == nil and app_gem.grantedEffect == nil)
							or (app_gem.errMsg ~= nil)
						if is_unresolved then
							add_unresolved(
								app_idx,
								gem_idx,
								(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
								app_gem.gemId or req_gem.gem_id,
								app_gem.skillId or req_gem.skill_id,
								app_gem.errMsg
							)
						elseif req_gem.gem_id then
							-- Verify requested gemId actually matched resolved gemData rather than
							-- silently falling back to nameSpec via FindSkillGem (H3.5) or
							-- losing gemId on a granted skill (C2).
							local resolved_game_id = app_gem.gemData and app_gem.gemData.gameId
							local resolved_id = app_gem.gemData and app_gem.gemData.id
							if not app_gem.gemData
								or (resolved_game_id ~= req_gem.gem_id and resolved_id ~= req_gem.gem_id)
							then
								add_unresolved(
									app_idx,
									gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									req_gem.gem_id,
									app_gem.skillId or req_gem.skill_id,
									string.format(
										"requested gemId '%s' did not match resolved gem (%s)",
										tostring(req_gem.gem_id),
										tostring(resolved_game_id or resolved_id or app_gem.skillId or "nil")
									)
								)
							elseif req_gem.variant_id
								and app_gem.gemData.variantId ~= req_gem.variant_id
							then
								add_unresolved(
									app_idx,
									gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									req_gem.gem_id,
									app_gem.skillId or req_gem.skill_id,
									string.format(
										"requested variantId '%s' did not match resolved variantId '%s'",
										tostring(req_gem.variant_id),
										tostring(app_gem.gemData.variantId)
									)
								)
							end
						elseif req_gem.skill_id then
							-- skillId-only granted skill (C2).
							if app_gem.skillId ~= req_gem.skill_id then
								add_unresolved(
									app_idx,
									gem_idx,
									(app_gem.nameSpec ~= "" and app_gem.nameSpec) or req_gem.name_spec or "",
									nil,
									req_gem.skill_id,
									string.format(
										"requested skillId '%s' did not match applied skillId '%s'",
										tostring(req_gem.skill_id),
										tostring(app_gem.skillId)
									)
								)
							end
						end

						-- Detect silently clamped gem level (e.g. support gem level > max, H3.7).
						-- Item/tree-granted active skills have their level derived by PoB2 from item/char level.
						if req_gem.level ~= nil and not app_gem.fromItem and not app_gem.fromTree then
							if app_gem.level ~= req_gem.level then
								skill_mismatches[#skill_mismatches + 1] = string.format(
									"skill group #%d gem #%d ('%s') level clamped: requested %d, applied %s",
									req_g_idx,
									gem_idx,
									tostring(app_gem.nameSpec or req_gem.gem_id or req_gem.skill_id or ""),
									req_gem.level,
									tostring(app_gem.level)
								)
							end
						end
					end
				end
			end
		end
	end

	-- Verify mutated gem in Tier B swap_gem (e.g. level clamping or silent overwrite).
	if requested and requested.mutated_gem then
		local mg = requested.mutated_gem
		local grp = applied_groups[mg.group_index]
		local inst = grp and grp.gemList and grp.gemList[mg.gem_index]
		if not inst then
			skill_mismatches[#skill_mismatches + 1] = string.format(
				"mutated gem at group #%d index #%d missing after rebuild",
				mg.group_index,
				mg.gem_index
			)
		else
			if mg.gem_id then
				local resolved_game_id = inst.gemData and inst.gemData.gameId
				local resolved_id = inst.gemData and inst.gemData.id
				if not inst.gemData or (resolved_game_id ~= mg.gem_id and resolved_id ~= mg.gem_id) then
					add_unresolved(
						mg.group_index,
						mg.gem_index,
						inst.nameSpec or "",
						mg.gem_id,
						inst.skillId,
						string.format(
							"mutated gemId '%s' did not survive rebuild (applied=%s)",
							tostring(mg.gem_id),
							tostring(resolved_game_id or resolved_id or inst.skillId or "nil")
						)
					)
				end
			end
			if mg.level ~= nil and not inst.fromItem and not inst.fromTree and inst.level ~= mg.level then
				skill_mismatches[#skill_mismatches + 1] = string.format(
					"mutated gem #%d.%d ('%s') level clamped: requested %d, applied %s",
					mg.group_index,
					mg.gem_index,
					tostring(inst.nameSpec or mg.gem_id or ""),
					mg.level,
					tostring(inst.level)
				)
			end
		end
	end

	-- Scan all surviving socket groups for any unresolved gem regardless of request source.
	for group_index, socket_group in ipairs(applied_groups) do
		local req_group = requested and requested.skill_gems and requested.skill_gems[group_index]
		for gem_index, gem_instance in ipairs(socket_group.gemList or {}) do
			local is_unresolved = (gem_instance.gemData == nil and gem_instance.grantedEffect == nil)
				or (gem_instance.errMsg ~= nil)
			if is_unresolved then
				local req_gem = req_group and req_group[gem_index]
				add_unresolved(
					group_index,
					gem_index,
					(gem_instance.nameSpec ~= "" and gem_instance.nameSpec)
						or (req_gem and req_gem.name_spec)
						or "",
					gem_instance.gemId or (req_gem and req_gem.gem_id) or nil,
					gem_instance.skillId or (req_gem and req_gem.skill_id) or nil,
					gem_instance.errMsg
				)
			end
		end
	end

	-- 6. Unequipped / unparsed items, parent-slot jewel sockets (H3.2), limited jewels (H3.3),
	--    illegal <RuneSlot> (H3.6), and unknown/invalid <Config> keys (H3.6)
	local unequipped_items = json_array()
	local rune_mismatches = json_array()
	local config_mismatches = json_array()

	if requested then
		if requested.item_ids then
			for _, iid in ipairs(requested.item_ids) do
				if not items_tab.items[iid] then
					unequipped_items[#unequipped_items + 1] = {
						slot = "",
						item_id = iid,
						reason = "item failed to parse (unknown base or invalid raw text)",
					}
				end
			end
		end
		if requested.slots then
			for _, entry in ipairs(requested.slots) do
				local slot_name = entry.slot
				local iid = entry.item_id
				local slot = items_tab.slots[slot_name]
				local item = items_tab.items[iid]
				local parent_err = slot and parent_slot_socket_error(slot, items_tab, main_mod_db) or nil
				if not slot then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "unknown item slot name",
					}
				elseif not item then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "referenced item missing or failed to parse",
					}
				elseif slot.selItemId ~= iid then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = string.format("slot selItemId mismatch (applied=%s)", tostring(slot.selItemId)),
					}
				elseif not items_tab:IsItemValidForSlot(item, slot_name) then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "item is not valid for slot",
					}
				elseif parent_err then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = parent_err,
					}
				elseif slot_name == "Ring 3" and not (main_mod_db and main_mod_db:Flag(nil, "AdditionalRingSlot")) then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "Ring 3 requires AdditionalRingSlot",
					}
				elseif slot.weaponSet and slot.weaponSet > weapon_set_count then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = string.format(
							"slot requires weapon set %d, but build only has %d weapon sets",
							slot.weaponSet,
							weapon_set_count
						),
					}
				end
			end
		end
		if requested.sockets then
			for _, node_id in ipairs(sorted_numeric_keys(requested.sockets)) do
				local iid = requested.sockets[node_id]
				local slot_name = "Jewel " .. tostring(node_id)
				local item = items_tab.items[iid]
				if not item then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "jewel item missing or failed to parse",
					}
				elseif spec.jewels[node_id] ~= iid then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "jewel not bound to socket in spec.jewels",
					}
				elseif not spec.allocNodes[node_id] then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "jewel socket passive node is not allocated",
					}
				elseif not items_tab:IsItemValidForSlot(item, slot_name) then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = "jewel is not valid for socket",
					}
				elseif item.jewelData and item.jewelData.limitDisabled then
					unequipped_items[#unequipped_items + 1] = {
						slot = slot_name,
						item_id = iid,
						reason = string.format(
							"jewel '%s' disabled due to jewel limit (Limited to: %s)",
							tostring(item.title or item.name or ""),
							tostring(item.limit or 1)
						),
					}
				end
			end
		end
		if requested.rune_slots then
			for _, entry in ipairs(requested.rune_slots) do
				local slot_name = entry.slot_name
				local rune_name = entry.rune_name
				local rune_slot = items_tab.runeSlots and items_tab.runeSlots[slot_name]
				if not rune_slot then
					rune_mismatches[#rune_mismatches + 1] = string.format(
						"unknown rune slot '%s' (requested rune '%s')",
						tostring(slot_name),
						tostring(rune_name)
					)
				else
					local sel = rune_slot:GetSelValue()
					local applied_name = (sel and sel.name) or "None"
					if applied_name ~= rune_name then
						rune_mismatches[#rune_mismatches + 1] = string.format(
							"rune slot '%s' mismatch: requested '%s', applied '%s'",
							tostring(slot_name),
							tostring(rune_name),
							tostring(applied_name)
						)
					end
				end
			end
		end
		if requested.config_inputs and build.configTab then
			local config_set = build.configTab.configSets
				and build.configTab.configSets[build.configTab.activeConfigSetId]
			local var_controls = build.configTab.varControls or {}
			for _, entry in ipairs(requested.config_inputs) do
				local name = entry.name
				if name and name ~= "" and name ~= "customMods" then
					local control = var_controls[name]
					if not control then
						config_mismatches[#config_mismatches + 1] = string.format(
							"unknown config key '%s'",
							tostring(name)
						)
					elseif not entry.is_placeholder and config_set and config_set.input then
						local applied_val = config_set.input[name]
						if not config_dropdown_value_valid(control, applied_val) then
							config_mismatches[#config_mismatches + 1] = string.format(
								"invalid value '%s' for dropdown config key '%s'",
								tostring(applied_val),
								tostring(name)
							)
						end
					end
				end
			end
		end
	end

	-- 7. Non-default config, warnings, coverage
	local non_default_config, custom_mods = collect_non_default_config()
	local warnings = collect_warnings()
	local coverage = collect_coverage()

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

-- ---------------------------------------------------------------------------
-- Calculation output serialization
-- ---------------------------------------------------------------------------

local function serialize_scalar_map(tbl)
	local scalars = json_object()
	local non_finite = json_object()
	if type(tbl) ~= "table" then
		return scalars, non_finite
	end
	for _, k in ipairs(sorted_keys(tbl)) do
		if type(k) == "string" then
			local v = tbl[k]
			local vt = type(v)
			if vt == "number" then
				if v ~= v then
					non_finite[k] = "nan"
				elseif v >= math.huge then
					non_finite[k] = "inf"
				elseif v <= -math.huge then
					non_finite[k] = "-inf"
				else
					scalars[k] = v
				end
			elseif vt == "boolean" or vt == "string" then
				scalars[k] = v
			end
		end
	end
	return scalars, non_finite
end

local function serialize_skill_dps(tbl)
	local out = json_array()
	if type(tbl) ~= "table" then
		return out
	end
	for _, entry in ipairs(tbl) do
		if type(entry) == "table" then
			local dps = entry.dps
			if type(dps) ~= "number" or dps ~= dps or dps >= math.huge or dps <= -math.huge then
				dps = 0
			end
			out[#out + 1] = {
				name = tostring(entry.name or ""),
				dps = dps,
				count = tonumber(entry.count) or 1,
				trigger = entry.trigger and tostring(entry.trigger) or nil,
				skill_part = entry.skillPart and tostring(entry.skillPart) or nil,
				source = entry.source and tostring(entry.source) or nil,
			}
		end
	end
	return out
end

local function serialize_output_table(output_tbl)
	local scalars, non_finite = serialize_scalar_map(output_tbl)
	local skill_dps = serialize_skill_dps(output_tbl and output_tbl.SkillDPS)
	local minion_outputs = nil
	if output_tbl and type(output_tbl.Minion) == "table" then
		local m_scalars = serialize_scalar_map(output_tbl.Minion)
		minion_outputs = m_scalars
	end
	return scalars, non_finite, skill_dps, minion_outputs
end

-- ---------------------------------------------------------------------------
-- Helper for restoring WeaponSet condition tags on node.modList after delta
-- ---------------------------------------------------------------------------

local function snapshot_node_ws_conditions(node)
	local snap = {}
	if node and node.modList then
		for i, mod in ipairs(node.modList) do
			if type(mod) == "table" then
				local ws_vars = {}
				for j = 1, #mod do
					local tag = mod[j]
					if type(tag) == "table" and tag.type == "Condition" and tag.var and tag.var:match("^WeaponSet") then
						ws_vars[#ws_vars + 1] = tag.var
					end
				end
				snap[i] = ws_vars
			end
		end
	end
	return snap
end

local function restore_node_ws_conditions(node, snap)
	if not node or not node.modList or not snap then
		return
	end
	for i, mod in ipairs(node.modList) do
		if type(mod) == "table" and snap[i] then
			for j = #mod, 1, -1 do
				local tag = mod[j]
				if type(tag) == "table" and tag.type == "Condition" and tag.var and tag.var:match("^WeaponSet") then
					table.remove(mod, j)
				end
			end
			for _, var in ipairs(snap[i]) do
				table.insert(mod, { type = "Condition", var = var })
			end
		end
	end
end

-- ---------------------------------------------------------------------------
-- RPC handlers
-- ---------------------------------------------------------------------------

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

	local requested = extract_requested_from_xml(params.xml)

	if launch then
		launch.promptMsg = nil
	end
	if main and main.popups then
		wipeTable(main.popups)
	end
	wipe_all_caches()

	loadBuildFromXML(params.xml, "poe2lab")
	check_pob_errors()

	if not main or main.mode ~= "BUILD" or not build or not build.targetVersion then
		rpc_error("LOAD_ERROR", "loadBuildFromXML did not enter active BUILD mode")
	end

	rebuild_and_refresh()

	current_state_id = current_state_id + 1
	local applied_state = collect_applied_state(requested)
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

-- Populate per-skill cost warnings on an overridden CALCULATOR env, mirroring
-- Modules/Calcs.lua:524-564 so eval(weapon_set=...) derives exact warnings (H2).
local function populate_env_cost_warnings(env)
	local calcs = build.calcsTab.calcs
	local mode = env.mode
	local output = env.player.output
	local cache = GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData[mode]
	if not cache then
		return
	end
	for _, skill in ipairs(env.player.activeSkillList or {}) do
		local uuid = cacheSkillUUID(skill, env)
		local group = skill.socketGroup
		local deferred = group
			and group.source == "Default Attack"
			and #group.gemList == 1
			and not group.includeInFullDPS
			and group.usingSkillSet ~= env.weaponSet
		if not deferred and not cache[uuid] then
			calcs.buildActiveSkill(env, mode, skill, uuid)
		end
		if cache[uuid] and (not skill.triggeredBy or skill.triggeredBy.grantedEffect.id ~= "SupportBlasphemyPlayer") then
			output.EnergyShieldProtectsMana = env.modDB:Flag(nil, "EnergyShieldProtectsMana")
			for _, pair in ipairs({
				{ "LifeUnreserved", "LifeCost" },
				{ "ManaUnreserved", "ManaCost" },
				{ "Rage", "RageCost" },
				{ "Ward", "WardCost" },
				{ "EnergyShield", "ESCost" },
			}) do
				local pool, cost_resource = pair[1], pair[2]
				local cached_cost = cache[uuid].Env.player.output[cost_resource]
				if cached_cost then
					local total_pool = (output.EnergyShieldProtectsMana and cost_resource == "ManaCost" and output["EnergyShield"] or 0)
						+ (output[pool] or 0)
					if total_pool < cached_cost then
						local raw_pool = pool:gsub("Unreserved$", "")
						local reservation = cache[uuid].Env.player.mainSkill
							and cache[uuid].Env.player.mainSkill.skillData[raw_pool .. "ReservedPercent"]
						if not reservation
							or (total_pool + math.ceil((output[raw_pool] or 0) * reservation / 100)) < cached_cost
						then
							if env.player.mainSkill
								and env.player.mainSkill.activeEffect.grantedEffect.name == skill.activeEffect.grantedEffect.name
							then
								output[cost_resource .. "Warning"] = true
							end
							output[cost_resource .. "WarningList"] = output[cost_resource .. "WarningList"] or {}
							table.insert(output[cost_resource .. "WarningList"], skill.activeEffect.grantedEffect.name)
						end
					end
					output.EternalLifeWarning = output.EternalLifeWarning
						or (env.modDB:Flag(nil, "EternalLife")
							and cost_resource == "LifeCost"
							and cached_cost > 0
							and (output.EnergyShieldRecoveryCap or 0) > 0)
				end
			end
			for _, pair in ipairs({
				{ "LifeUnreservedPercent", "LifePercentCost" },
				{ "ManaUnreservedPercent", "ManaPercentCost" },
			}) do
				local pool, cost_resource = pair[1], pair[2]
				local cached_cost = cache[uuid].Env.player.output[cost_resource]
				if cached_cost and (output[pool] or 0) < cached_cost then
					output[cost_resource .. "PercentCostWarningList"] =
						output[cost_resource .. "PercentCostWarningList"] or {}
					table.insert(
						output[cost_resource .. "PercentCostWarningList"],
						skill.activeEffect.grantedEffect.name
					)
				end
			end
		end
	end
end

handlers.eval = function(params)
	require_loaded_state(params)

	local weapon_set = params.weapon_set
	if weapon_set ~= nil then
		if type(weapon_set) ~= "number" or (weapon_set ~= 1 and weapon_set ~= 2 and weapon_set ~= 3) then
			rpc_error("INVALID_REQUEST", "weapon_set must be 1, 2, or 3")
		end
	end

	local main_socket_group = params.main_socket_group
	if main_socket_group ~= nil then
		local group_count = #(build.skillsTab.socketGroupList or {})
		if type(main_socket_group) ~= "number"
			or main_socket_group < 1
			or (group_count > 0 and main_socket_group > group_count)
		then
			rpc_error(
				"INVALID_REQUEST",
				string.format("main_socket_group %s out of range (1..%d)", tostring(main_socket_group), group_count)
			)
		end
	end

	local main_env = build.calcsTab.mainEnv
	local active_item_set = build.itemsTab and build.itemsTab.activeItemSet
	local base_active_ws = active_item_set and active_item_set.weaponSet or 1
	local resolved_ws = weapon_set or (main_env and main_env.weaponSet) or 1
	local resolved_group = main_socket_group or (main_env and main_env.mainSocketGroup) or build.mainSocketGroup or 1

	local output_tbl
	local warnings
	local can_reuse_main = (weapon_set == nil and main_socket_group == nil)
		or (
			main_env
			and resolved_ws == main_env.weaponSet
			and resolved_group == main_env.mainSocketGroup
			and (weapon_set == nil or base_active_ws == weapon_set)
		)

	if can_reuse_main then
		output_tbl = build.calcsTab.mainOutput
		warnings = collect_warnings()
	else
		local override = {}
		if weapon_set ~= nil then
			override.weaponSet = weapon_set
		end
		if main_socket_group ~= nil then
			override.mainSocketGroup = main_socket_group
		end

		local saved_group_ws = snapshot_group_weapon_sets()
		local prev_active_ws = active_item_set and active_item_set.weaponSet
		if weapon_set ~= nil and active_item_set then
			-- Fix C1: GetSocketGroupWeaponSet reads activeItemSet.weaponSet; set it temporarily
			-- inside xpcall so FullDPS & aux skills evaluate on the requested weapon set.
			active_item_set.weaponSet = weapon_set
		end

		local calcs = build.calcsTab.calcs
		local ok_eval, eval_res = xpcall(function()
			wipe_calculator_cache()
			local env, cached_player_db, cached_enemy_db, cached_minion_db =
				calcs.initEnv(build, "CALCULATOR", override)
			env.triggerSourceCache = {}
			calcs.perform(env, false)
			local full_dps = calcs.calcFullDPS(build, "CALCULATOR", override, {
				cachedPlayerDB = cached_player_db,
				cachedEnemyDB = cached_enemy_db,
				cachedMinionDB = cached_minion_db,
				env = nil,
				triggerSourceCache = env.triggerSourceCache,
			})
			if #full_dps.skills > 0 then
				env.player.output.SkillDPS = full_dps.skills
				env.player.output.FullDPS = full_dps.combinedDPS
				env.player.output.FullDotDPS = full_dps.TotalDotDPS
			end
			populate_env_cost_warnings(env)
			local derived_warnings = collect_warnings_for_env(env)
			return {
				output = env.player.output,
				weapon_set = env.weaponSet,
				main_socket_group = env.mainSocketGroup,
				warnings = derived_warnings,
			}
		end, debug.traceback)

		-- Unconditionally restore activeItemSet.weaponSet, group.usingSkillSet, and CALCULATOR cache.
		if active_item_set then
			active_item_set.weaponSet = prev_active_ws
		end
		restore_group_weapon_sets(saved_group_ws)
		wipe_calculator_cache()

		if not ok_eval then
			error(eval_res, 0)
		end
		check_pob_errors()

		output_tbl = eval_res.output
		resolved_ws = eval_res.weapon_set or resolved_ws
		resolved_group = eval_res.main_socket_group or resolved_group
		warnings = eval_res.warnings
	end

	local outputs, non_finite, skill_dps, minion_outputs = serialize_output_table(output_tbl)
	return {
		state_id = current_state_id,
		weapon_set = resolved_ws,
		main_socket_group = resolved_group,
		outputs = outputs,
		non_finite_outputs = non_finite,
		skill_dps = skill_dps,
		minion_outputs = minion_outputs,
		warnings = warnings,
		coverage = collect_coverage(),
	}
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
		if eligible and slot.weaponSet and slot.weaponSet > weapon_set_count then
			eligible = false
		end
		if eligible and slot_name == "Ring 3" and not has_ring3 then
			eligible = false
		end
		if eligible and slot.nodeId and not (build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId]) then
			eligible = false
		end
		if eligible and slot.parentSlot and parent_slot_socket_error(slot, items_tab, main_mod_db) ~= nil then
			eligible = false
		end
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

	local calc_func = build.calcsTab:GetMiscCalculator()
	local results = json_array()
	local items_tab = build.itemsTab
	local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
	local active_item_set = items_tab and items_tab.activeItemSet

	for idx, entry in ipairs(params.overrides) do
		if type(entry) ~= "table" then
			rpc_error("INVALID_OVERRIDE", string.format("override #%d must be an object", idx))
		end

		-- Phase 1: Pure read-only validation of ALL override fields before mutating any live state (C4).
		local override = {}
		local pending_add_nodes = {}
		local rep_item_coverage = nil
		local extra_parsed_mods = nil
		local extra_mods_coverage = nil

		-- Pre-collect removed node IDs so add_nodes knows if an allocated node is being replaced.
		local remove_id_set = {}
		if entry.remove_nodes then
			if type(entry.remove_nodes) ~= "table" then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: remove_nodes must be an array", idx))
			end
			override.removeNodes = {}
			for _, nid in ipairs(entry.remove_nodes) do
				local node = build.spec.nodes[nid]
				if not node then
					rpc_error("INVALID_OVERRIDE", string.format("override #%d: unknown remove node_id %s", idx, tostring(nid)))
				end
				override.removeNodes[node] = true
				override.removeNodes[node.id] = true
				remove_id_set[nid] = true
			end
		end

		local add_id_set = {}
		if entry.add_nodes then
			if type(entry.add_nodes) ~= "table" then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: add_nodes must be an array", idx))
			end
			for _, add_spec in ipairs(entry.add_nodes) do
				local nid = (type(add_spec) == "number") and add_spec or (type(add_spec) == "table" and add_spec.node_id)
				if nid ~= nil then
					add_id_set[nid] = true
				end
			end
			override.addNodes = {}
			for _, add_spec in ipairs(entry.add_nodes) do
				local nid, alloc_mode, attr_choice
				if type(add_spec) == "number" then
					nid = add_spec
					alloc_mode = 0
				elseif type(add_spec) == "table" then
					nid = add_spec.node_id
					alloc_mode = add_spec.alloc_mode or 0
					attr_choice = add_spec.attribute
				else
					rpc_error("INVALID_OVERRIDE", string.format("override #%d: invalid add_nodes element", idx))
				end
				if alloc_mode ~= 0 and alloc_mode ~= 1 and alloc_mode ~= 2 and alloc_mode ~= 3 then
					rpc_error("INVALID_OVERRIDE", string.format("override #%d: invalid alloc_mode %s", idx, tostring(alloc_mode)))
				end
				local node = build.spec.nodes[nid]
				if not node then
					rpc_error("INVALID_OVERRIDE", string.format("override #%d: unknown add node_id %s", idx, tostring(nid)))
				end

				local target_node = node
				if attr_choice ~= nil then
					if type(attr_choice) ~= "string" or attr_choice == "" then
						rpc_error("INVALID_OVERRIDE", string.format("override #%d: attribute must be a non-empty string", idx))
					end
					local tree_node = build.spec.tree.nodes[nid]
					if not tree_node or not tree_node.isAttribute then
						rpc_error("INVALID_OVERRIDE", string.format("override #%d: node %d is not a generic attribute node", idx, nid))
					end
					local attr_index = build.spec:GetAttributeIndexForNodeId(nid, attr_choice)
					if attr_index == 0 or not tree_node.options or not tree_node.options[attr_index] then
						rpc_error("INVALID_OVERRIDE", string.format("override #%d: attribute '%s' is not valid for node %d", idx, attr_choice, nid))
					end
					local option = tree_node.options[attr_index]
					if not is_option_unlocked(option, build.spec.allocNodes, add_id_set) then
						rpc_error("INVALID_OVERRIDE", string.format("override #%d: attribute '%s' is locked for node %d", idx, attr_choice, nid))
					end
					target_node = option
				end

				-- Avoid double-counting allocatedNotableCount if node is already allocated and not removed.
				if not build.spec.allocNodes[nid] or remove_id_set[nid] then
					pending_add_nodes[#pending_add_nodes + 1] = {
						node = target_node,
						alloc_mode = alloc_mode,
					}
				end
			end
		end

		if entry.rep_slot_name ~= nil then
			local slot_name = tostring(entry.rep_slot_name)
			local slot = items_tab.slots[slot_name]
			if not slot then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: unknown rep_slot_name '%s'", idx, slot_name))
			end
			override.repSlotName = slot_name
			if entry.rep_item_raw ~= nil then
				if type(entry.rep_item_raw) ~= "string" or entry.rep_item_raw == "" then
					rpc_error("INVALID_ITEM", string.format("override #%d: rep_item_raw must be a non-empty string", idx))
				end
				local new_item = new("Item"):Item(entry.rep_item_raw)
				if not new_item or not new_item.base then
					rpc_error("INVALID_ITEM", string.format("override #%d: failed to parse rep_item_raw", idx))
				end
				-- Fix H4: validate slot compatibility before CalcSetup (returns non-poisoning INVALID_ITEM).
				if not items_tab:IsItemValidForSlot(new_item, slot_name) then
					rpc_error(
						"INVALID_ITEM",
						string.format(
							"override #%d: item '%s' (%s) is not valid for slot '%s'",
							idx,
							tostring(new_item.name or new_item.baseName or ""),
							tostring(new_item.type or ""),
							slot_name
						)
					)
				end
				local parent_err = parent_slot_socket_error(slot, items_tab, main_mod_db)
				if parent_err then
					rpc_error("INVALID_ITEM", string.format("override #%d: %s", idx, parent_err))
				end
				override.repItem = new_item
				rep_item_coverage = inspect_item_coverage(new_item, slot_name)
			else
				override.repItem = nil
			end
		end

		if entry.toggle_flask ~= nil then
			local slot_name = tostring(entry.toggle_flask)
			local slot = items_tab.slots[slot_name]
			if not slot then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: unknown flask slot '%s'", idx, slot_name))
			end
			-- Fix H4: when toggling the same slot being replaced, toggle override.repItem.
			local item = (override.repSlotName == slot_name)
				and override.repItem
				or items_tab.items[slot.selItemId]
			if not item then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: no flask equipped in '%s'", idx, slot_name))
			end
			override.toggleFlask = item
		end

		if entry.toggle_charm ~= nil then
			local slot_name = tostring(entry.toggle_charm)
			local slot = items_tab.slots[slot_name]
			if not slot then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: unknown charm slot '%s'", idx, slot_name))
			end
			-- Fix H4: when toggling the same slot being replaced, toggle override.repItem.
			local item = (override.repSlotName == slot_name)
				and override.repItem
				or items_tab.items[slot.selItemId]
			if not item then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: no charm equipped in '%s'", idx, slot_name))
			end
			override.toggleCharm = item
		end

		if entry.weapon_set ~= nil then
			local ws = entry.weapon_set
			if ws ~= 1 and ws ~= 2 and ws ~= 3 then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: invalid weapon_set %s", idx, tostring(ws)))
			end
			override.weaponSet = ws
		end

		if entry.main_socket_group ~= nil then
			local msg = entry.main_socket_group
			local group_count = #(build.skillsTab.socketGroupList or {})
			if type(msg) ~= "number" or msg < 1 or (group_count > 0 and msg > group_count) then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: main_socket_group %s out of range", idx, tostring(msg)))
			end
			override.mainSocketGroup = msg
		end

		if entry.conditions ~= nil then
			if type(entry.conditions) ~= "table" then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: conditions must be an array", idx))
			end
			override.conditions = entry.conditions
		end

		-- H21 global mod probe hook: parse mod lines via modLib.parseMod (mirrors ConfigTab.lua:1264-1275).
		if entry.extra_mods ~= nil then
			if type(entry.extra_mods) ~= "table" then
				rpc_error("INVALID_OVERRIDE", string.format("override #%d: extra_mods must be an array of strings", idx))
			end
			extra_parsed_mods = {}
			local unparsed_extra = json_array()
			local partial_extra = json_array()
			for m_idx, raw_line in ipairs(entry.extra_mods) do
				if type(raw_line) ~= "string" then
					rpc_error("INVALID_OVERRIDE", string.format("override #%d: extra_mods[%d] must be a string", idx, m_idx))
				end
				local stripped = StripEscapes(raw_line):match("^%s*(.-)%s*$")
				if stripped ~= "" then
					local mods, extra = modLib.parseMod(stripped)
					if mods and #mods > 0 and not extra then
						for _, m in ipairs(mods) do
							if m then
								extra_parsed_mods[#extra_parsed_mods + 1] = modLib.setSource(m, "Custom:DeltaProbe")
							end
						end
					elseif mods and #mods > 0 and extra then
						partial_extra[#partial_extra + 1] = {
							line = stripped,
							extra = tostring(extra),
						}
					else
						unparsed_extra[#unparsed_extra + 1] = stripped
					end
				end
			end
			if #unparsed_extra > 0 or #partial_extra > 0 then
				extra_mods_coverage = {
					slot = "extra_mods",
					item_id = nil,
					name = "extra_mods",
					unparsed_lines = unparsed_extra,
					partial_lines = partial_extra,
				}
			end
		end

		local use_full_dps = entry.use_full_dps
		if use_full_dps == nil then
			use_full_dps = true
		end
		local skip_ehp = not not entry.skip_ehp

		-- Phase 2: Apply temporary mutations immediately before xpcall and unconditionally restore after.
		local saved_nodes = {}
		for _, pending in ipairs(pending_add_nodes) do
			local target_node = pending.node
			saved_nodes[#saved_nodes + 1] = {
				node = target_node,
				prev_alloc_mode = rawget(target_node, "allocMode"),
				prev_ws_conds = snapshot_node_ws_conditions(target_node),
			}
			target_node.allocMode = pending.alloc_mode
			override.addNodes[target_node] = true
		end

		local saved_group_ws = nil
		local prev_active_ws = active_item_set and active_item_set.weaponSet
		if override.weaponSet ~= nil and active_item_set then
			saved_group_ws = snapshot_group_weapon_sets()
			active_item_set.weaponSet = override.weaponSet
		end

		local prev_config_mod_list = nil
		if extra_parsed_mods and #extra_parsed_mods > 0 and build.configTab then
			prev_config_mod_list = build.configTab.modList
			local probe_list = new("ModList"):ModList()
			probe_list:AddList(prev_config_mod_list)
			for _, m in ipairs(extra_parsed_mods) do
				probe_list:AddMod(m)
			end
			build.configTab.modList = probe_list
		end

		local ok_calc, calc_out = xpcall(function()
			-- Fix C3: clear CALCULATOR cache (including stale radiusJewelData) per override.
			wipe_calculator_cache()
			return calc_func(override, use_full_dps, nil, skip_ehp)
		end, debug.traceback)

		-- Always restore configTab.modList, activeItemSet.weaponSet, group.usingSkillSet,
		-- CALCULATOR cache, and node.allocMode / modList WeaponSet tags even on error.
		if prev_config_mod_list ~= nil and build.configTab then
			build.configTab.modList = prev_config_mod_list
		end
		if saved_group_ws ~= nil then
			if active_item_set then
				active_item_set.weaponSet = prev_active_ws
			end
			restore_group_weapon_sets(saved_group_ws)
		end
		wipe_calculator_cache()
		for i = #saved_nodes, 1, -1 do
			local saved = saved_nodes[i]
			saved.node.allocMode = saved.prev_alloc_mode
			restore_node_ws_conditions(saved.node, saved.prev_ws_conds)
		end

		if not ok_calc then
			error(calc_out, 0)
		end
		check_pob_errors()

		local outputs, non_finite, skill_dps, minion_outputs = serialize_output_table(calc_out)
		results[#results + 1] = {
			outputs = outputs,
			non_finite_outputs = non_finite,
			skill_dps = skill_dps,
			minion_outputs = minion_outputs,
			rep_item_coverage = rep_item_coverage,
			extra_mods_coverage = extra_mods_coverage,
		}
	end

	return {
		state_id = current_state_id,
		results = results,
	}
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

local function resolve_gem_data(gem_id, variant_id)
	if not gem_id or gem_id == "" then
		return nil
	end
	local direct = build.data.gems[gem_id]
	if direct then
		if variant_id and direct.variantId ~= variant_id then
			return nil
		end
		return direct
	end
	local by_game = build.data.gemsByGameId[gem_id]
	if by_game then
		if variant_id then
			return by_game[variant_id]
		end
		-- Deterministic variant order (H7).
		local keys = sorted_keys(by_game)
		if #keys > 0 then
			return by_game[keys[1]]
		end
	end
	return nil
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
			rpc_error("INVALID_MUTATION", string.format("passive node %d is not allocated", node_id))
		end
		-- Guard against start, free/granted, and global nodes (M1).
		if node.type == "ClassStart" or node.type == "AscendClassStart" then
			rpc_error("INVALID_MUTATION", string.format("start node %d (%s) cannot change weapon set", node_id, tostring(node.dn or node.type)))
		end
		if node.isFreeAllocate or node.isGrantedPassive then
			rpc_error("INVALID_MUTATION", string.format("free/granted node %d (%s) cannot change weapon set", node_id, tostring(node.dn or node.type)))
		end
		if ws > 0 and (node.ascendancyName or node.type == "Keystone" or node.type == "Socket" or node.containJewelSocket or node.isJewelSocket) then
			rpc_error("INVALID_MUTATION", string.format("global node %d (%s) cannot be moved to weapon set %d", node_id, tostring(node.dn or node.type), ws))
		end
		local main_mod_db = build.calcsTab and build.calcsTab.mainEnv and build.calcsTab.mainEnv.modDB
		local weapon_set_count = build.itemsTab:GetWeaponSetCount(main_mod_db)
		if ws > weapon_set_count then
			rpc_error("INVALID_MUTATION", string.format("weapon set %d exceeds available weapon sets (%d)", ws, weapon_set_count))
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
		-- Guard against unallocated nodes so orphan strNodes/dexNodes/intNodes are never written (M1).
		if not build.spec.allocNodes[node_id] then
			rpc_error("INVALID_MUTATION", string.format("passive node %d is not allocated", node_id))
		end
		local tree_node = build.spec.tree.nodes[node_id]
		if not tree_node or not tree_node.isAttribute then
			rpc_error("INVALID_MUTATION", string.format("node %d is not a generic attribute node", node_id))
		end
		local attr_index = build.spec:GetAttributeIndexForNodeId(node_id, attr)
		if attr_index == 0 or not tree_node.options or not tree_node.options[attr_index] then
			rpc_error("INVALID_MUTATION", string.format("attribute '%s' is not valid for node %d", attr, node_id))
		end
		if not is_option_unlocked(tree_node.options[attr_index], build.spec.allocNodes, nil) then
			rpc_error("INVALID_MUTATION", string.format("attribute '%s' is locked for node %d", attr, node_id))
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
			rpc_error("INVALID_MUTATION", string.format("socket group %d does not exist", group_index))
		end
		-- Fix H7: reject modifying/removing gem_index == 1 on sourced/granted groups
		-- (CalcSetup unconditionally overwrites gemList[1] on sourced groups).
		if group.source ~= nil and gem_index == 1 then
			rpc_error(
				"INVALID_MUTATION",
				string.format("cannot modify or remove granted skill at gem_index 1 of sourced group %d (source=%s)", group_index, tostring(group.source))
			)
		end
		if group.noSupports and gem_index > 1 then
			rpc_error(
				"INVALID_MUTATION",
				string.format("socket group %d (source=%s) does not accept support gems", group_index, tostring(group.source))
			)
		end
		if op.gem_id == nil then
			if gem_index < 1 or gem_index > #group.gemList then
				rpc_error("INVALID_MUTATION", string.format("gem_index %d out of range for removal (1..%d)", gem_index, #group.gemList))
			end
			table.remove(group.gemList, gem_index)
		else
			if gem_index < 1 or gem_index > #group.gemList + 1 then
				rpc_error("INVALID_MUTATION", string.format("gem_index %d out of range (1..%d)", gem_index, #group.gemList + 1))
			end
			local gem_id = tostring(op.gem_id)
			local gem_data = resolve_gem_data(gem_id, op.variant_id)
			-- Fix H7: reject unknown gem_id / variant_id strictly instead of falling back to nameSpec.
			if not gem_data then
				rpc_error(
					"INVALID_MUTATION",
					string.format(
						"unknown gem_id '%s'%s",
						gem_id,
						op.variant_id and (" (variant_id='" .. tostring(op.variant_id) .. "')") or ""
					)
				)
			end
			-- Construct a fresh gem_inst with naturalMaxLevel default so no stale fields leak (H7).
			local gem_inst = {
				gemId = gem_data.id,
				skillId = gem_data.grantedEffectId,
				nameSpec = gem_data.nameSpec or gem_data.name,
				gemData = gem_data,
				grantedEffect = nil,
				errMsg = nil,
				level = op.level or gem_data.naturalMaxLevel or 20,
				quality = op.quality or 0,
				enabled = (op.enabled == nil) and true or (not not op.enabled),
				enableGlobal1 = true,
				enableGlobal2 = false,
				count = 1,
				corrupted = false,
				corruptLevel = 0,
				statSet = {},
				statSetCalcs = {},
				skillMinionSkillStatSetIndexLookup = {},
				skillMinionSkillStatSetIndexLookupCalcs = {},
			}
			group.gemList[gem_index] = gem_inst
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
					string.format("invalid value '%s' for dropdown config key '%s'", tostring(op.value), name)
				)
			end
			config_set.input[name] = op.value
		end
		-- Fix H1: sync ConfigTab controls (e.g. enemyIsBoss dropdown selIndex) before BuildModList.
		build.configTab:UpdateControls()
		build.configTab:BuildModList()
		rebuild_and_refresh()
	else
		rpc_error("INVALID_MUTATION", "unknown mutate op kind: " .. kind)
	end

	current_state_id = current_state_id + 1
	return {
		state_id = current_state_id,
		applied_state = collect_applied_state(expected),
	}
end

handlers.save_xml = function(params)
	require_loaded_state(params)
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

-- Fault-injection hook used strictly by supervisor recovery/timeout integration tests.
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
			-- deliberate busy loop for timeout testing
		end
		return { waited_ms = ms }
	else
		rpc_error("INVALID_REQUEST", "unknown _debug_fault kind: " .. tostring(kind))
	end
end

-- Emit single startup hello frame.
send_frame({
	event = "hello",
	tree_version = tostring(latestTreeVersion or (build and build.spec and build.spec.treeVersion) or ""),
	luajit_version = tostring((jit and jit.version) or _VERSION),
	pob2_version = pob2_version_string(),
})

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

	local ok, result = xpcall(function()
		return fn(req.params or {})
	end, function(err)
		if is_rpc_error(err) then
			return err
		end
		return debug.traceback(tostring(err), 2)
	end)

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
