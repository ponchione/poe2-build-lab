local M = {}

local COST_POOL_PAIRS = {
	{ "LifeUnreserved", "LifeCost" }, { "ManaUnreserved", "ManaCost" }, { "Rage", "RageCost" },
	{ "Ward", "WardCost" }, { "EnergyShield", "ESCost" },
}
local PCT_COST_POOL_PAIRS = {
	{ "LifeUnreservedPercent", "LifePercentCost" }, { "ManaUnreservedPercent", "ManaPercentCost" },
}

function M.populate_env_cost_warnings(build, calcs, env)
	local mode, output = env.mode, env.player.output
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

function M.locked_slot_reason(slot, mod_db, worker_fast)
	local slot_name = slot.slotName
	local weapon_set_count = worker_fast.effective_weapon_set_count(mod_db)
	if slot.weaponSet and slot.weaponSet > weapon_set_count then
		return string.format("slot requires weapon set %d, but build only has %d weapon sets", slot.weaponSet, weapon_set_count)
	elseif slot_name == "Ring 3" and not (mod_db and mod_db:Flag(nil, "AdditionalRingSlot")) then
		return "Ring 3 requires AdditionalRingSlot"
	elseif slot_name:match("^Prospero's Coin") and not (mod_db and mod_db:Flag(nil, "EnableProsperosCoins")) then
		return slot_name .. " requires EnableProsperosCoins"
	elseif slot_name:match("^Charm ") and slot.slotNum > 3 then
		local charm_limit = worker_fast.effective_charm_limit(mod_db)
		if slot.slotNum > charm_limit then
			return string.format("%s requires %d charm slots, but build only has %d", slot_name, slot.slotNum, charm_limit)
		end
	end
end

function M.collect_valid_slots_info(build, item, parent_slot_socket_error, worker_fast, json_array, json_object)
	local items_tab = build.itemsTab
	items_tab:UpdateSockets()
	local main_env = build.calcsTab and build.calcsTab.mainEnv
	local main_mod_db = main_env and main_env.modDB
	local weapon_set_count = worker_fast.effective_weapon_set_count(main_mod_db)
	local charm_limit = worker_fast.effective_charm_limit(main_mod_db)
	local active_charm_count = 0
	for ci = 1, 6 do
		local cslot = items_tab.slots["Charm " .. ci]
		if cslot and cslot.selItemId and cslot.selItemId > 0 and cslot.active then
			active_charm_count = active_charm_count + 1
		end
	end

	local valid_slots = json_array()
	for _, slot in ipairs(items_tab.orderedSlots or {}) do
		local slot_name = slot.slotName
		local eligible = not slot.inactive and not M.locked_slot_reason(slot, main_mod_db, worker_fast)
		if eligible and slot.nodeId and not (build.spec and build.spec.allocNodes and build.spec.allocNodes[slot.nodeId]) then eligible = false end
		if eligible and slot.parentSlot and parent_slot_socket_error(slot, items_tab, main_mod_db) ~= nil then eligible = false end
		if eligible then
			local ws_flags = slot.weaponSet and worker_fast.weapon_flag_state_for_ws(build, slot.weaponSet, main_env) or nil
			if items_tab:IsItemValidForSlot(item, slot_name, nil, ws_flags) then
				valid_slots[#valid_slots + 1] = slot_name
			end
		end
	end

	local main_flags = worker_fast.weapon_flag_state_for_ws(build, main_env and main_env.weaponSet, main_env)
	local equipped_weapon2 = json_object()
	local w2_names = { [1] = "Weapon 2", [2] = "Weapon 2 Swap", [3] = "Weapon 2 Set 3" }
	for ws = 1, weapon_set_count do
		local w2_slot = items_tab.slots[w2_names[ws]]
		local w2_item = w2_slot and w2_slot.selItemId and w2_slot.selItemId > 0 and items_tab.items[w2_slot.selItemId]
		if w2_item and w2_item.base then
			equipped_weapon2[tostring(ws)] = {
				base_name = tostring(w2_item.baseName or ""),
				item_type = tostring(w2_item.type or ""),
				sub_type = w2_item.base.subType and tostring(w2_item.base.subType) or nil,
				is_two_handed = not not (w2_item.base.tags and w2_item.base.tags.twohand),
				rarity = tostring(w2_item.rarity or ""),
			}
		end
	end

	return {
		item_name = tostring(item.name or item.title or ""),
		base_name = tostring(item.baseName or ""),
		item_type = tostring(item.type or ""),
		sub_type = item.base and item.base.subType and tostring(item.base.subType) or nil,
		rarity = tostring(item.rarity or ""),
		is_two_handed = not not (item.base and item.base.tags and item.base.tags.twohand),
		level_req = math.floor(tonumber(item.requirements and item.requirements.level) or 0),
		valid_slots = valid_slots,
		has_radius = item.jewelRadiusIndex ~= nil,
		charm_limit = charm_limit,
		active_charm_count = active_charm_count,
		flag_state = {
			giants_blood = main_flags.giantsBlood,
			instruments_of_power = main_flags.instrumentsOfPower,
			lord_of_the_wilds = main_flags.lordOfTheWilds,
			arcane_archery = main_flags.arcaneArchery,
		},
		equipped_weapon2 = equipped_weapon2,
	}
end

local function first_gem_matches(req_gem, app_gem)
	if not req_gem or not app_gem then return false end
	if req_gem.gem_id then
		local gd = app_gem.gemData
		return app_gem.gemId == req_gem.gem_id
			or (gd ~= nil and (gd.gameId == req_gem.gem_id or gd.id == req_gem.gem_id))
	end
	if req_gem.skill_id then return app_gem.skillId == req_gem.skill_id end
	return req_gem.name_spec ~= nil and app_gem.nameSpec == req_gem.name_spec
end

local function skill_group_sets_match(req_group, sg)
	for ws = 1, 3 do
		local k = "set" .. ws
		if req_group[k] ~= nil and (sg[k] ~= false) ~= req_group[k] then return false end
	end
	return true
end

function M.find_matching_applied_group(req_group, applied_groups, matched_group_indices)
	local req_first = req_group.gems[1]
	if req_group.source then
		local fallback_idx = nil
		for idx, sg in ipairs(applied_groups) do
			if not matched_group_indices[idx] and sg.source == req_group.source and sg.slot == req_group.slot then
				local app_first = sg.gemList and sg.gemList[1]
				if req_first and req_first.skill_id and app_first and app_first.skillId == req_first.skill_id then
					return idx, sg
				end
				fallback_idx = fallback_idx or idx
			end
		end
		return fallback_idx, fallback_idx and applied_groups[fallback_idx] or nil
	end
	local non_src_gem, any_src_set, any_src_gem, non_src_any = nil, nil, nil, nil
	for idx, sg in ipairs(applied_groups) do
		if not matched_group_indices[idx] then
			local no_src = not sg.source or sg.source == ""
			local gem_ok = first_gem_matches(req_first, sg.gemList and sg.gemList[1])
			local set_ok = gem_ok and skill_group_sets_match(req_group, sg)
			if no_src and set_ok then return idx, sg end
			if no_src and gem_ok then non_src_gem = non_src_gem or idx end
			if set_ok then any_src_set = any_src_set or idx end
			if gem_ok then any_src_gem = any_src_gem or idx end
			if no_src then non_src_any = non_src_any or idx end
		end
	end
	local best = non_src_gem or any_src_set or any_src_gem or non_src_any
	return best, best and applied_groups[best] or nil
end

return M
