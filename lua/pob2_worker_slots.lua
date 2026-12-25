local worker_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(worker_dir .. "pob2_common.lua")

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
	local cache = GlobalCache.cachedData[mode]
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

function M.effective_weapon_set_count(mod_db)
	return mod_db:Flag(nil, "AdditionalWeaponSet") and 3 or 2
end

function M.effective_charm_limit(mod_db)
	local limit = mod_db:Override(nil, "CharmLimit") or mod_db:Sum("BASE", nil, "CharmLimit") or 0
	return math.floor(math.max(0, math.min(6, limit)))
end

function M.weapon_flag_state_for_ws(ws, main_env)
	local env = ws ~= main_env.weaponSet and main_env.weaponSetEnvs and main_env.weaponSetEnvs[ws] or main_env
	return {
		giantsBlood = not not env.modDB:Flag(nil, "GiantsBlood"),
		instrumentsOfPower = not not env.modDB:Flag(nil, "InstrumentsOfPower"),
		lordOfTheWilds = not not env.modDB:Flag(nil, "LordOfTheWilds"),
		arcaneArchery = not not env.modDB:Flag(nil, "ArcaneArchery"),
	}
end

function M.parent_slot_socket_error(slot, items_tab, mod_db)
	if not slot.parentSlot then return nil end
	local parent_slot_name = slot.parentSlot.slotName
	if parent_slot_name == "Ring 3" and not mod_db:Flag(nil, "AdditionalRingSlot") then
		return "parent slot 'Ring 3' requires AdditionalRingSlot"
	end
	local parent_slot = items_tab.slots[parent_slot_name]
	local parent_item = parent_slot and items_tab.items[parent_slot.selItemId]
	local socket_count = (parent_item and parent_item.jewelSocketCount) or 0
	local slot_num = slot.slotNum or tonumber(slot.slotName:match("(%d+)$")) or 1
	if not parent_item or socket_count < slot_num then
		return string.format("parent slot '%s' has %d jewel socket(s), cannot hold socket #%d", parent_slot_name, socket_count, slot_num)
	end
end

function M.locked_slot_reason(slot, mod_db)
	local slot_name = slot.slotName
	local weapon_set_count = M.effective_weapon_set_count(mod_db)
	if slot.weaponSet and slot.weaponSet > weapon_set_count then
		return string.format("slot requires weapon set %d, but build only has %d weapon sets", slot.weaponSet, weapon_set_count)
	elseif slot_name == "Ring 3" and not mod_db:Flag(nil, "AdditionalRingSlot") then
		return "Ring 3 requires AdditionalRingSlot"
	elseif slot_name:match("^Prospero's Coin") and not mod_db:Flag(nil, "EnableProsperosCoins") then
		return slot_name .. " requires EnableProsperosCoins"
	elseif slot_name:match("^Charm ") and slot.slotNum > 3 then
		local charm_limit = M.effective_charm_limit(mod_db)
		if slot.slotNum > charm_limit then
			return string.format("%s requires %d charm slots, but build only has %d", slot_name, slot.slotNum, charm_limit)
		end
	end
end

local function describe_item(item)
	return {
		base_name = tostring(item.baseName or ""),
		item_type = tostring(item.type or ""),
		sub_type = item.base.subType and tostring(item.base.subType) or nil,
		is_two_handed = not not (item.base.tags and item.base.tags.twohand),
		rarity = tostring(item.rarity or ""),
	}
end

function M.collect_valid_slots_info(build, item)
	local items_tab, main_env = build.itemsTab, build.calcsTab.mainEnv
	local mod_db = main_env.modDB
	items_tab:UpdateSockets()
	local active_charm_count = 0
	for ci = 1, 6 do
		local cslot = items_tab.slots["Charm " .. ci]
		if cslot and cslot.selItemId and cslot.selItemId > 0 and cslot.active then
			active_charm_count = active_charm_count + 1
		end
	end

	local valid_slots = pob2_common.json_array()
	for _, slot in ipairs(items_tab.orderedSlots) do
		if not slot.inactive and not M.locked_slot_reason(slot, mod_db)
			and (not slot.nodeId or build.spec.allocNodes[slot.nodeId])
			and not M.parent_slot_socket_error(slot, items_tab, mod_db)
		then
			local ws_flags = slot.weaponSet and M.weapon_flag_state_for_ws(slot.weaponSet, main_env) or nil
			if items_tab:IsItemValidForSlot(item, slot.slotName, nil, ws_flags) then
				valid_slots[#valid_slots + 1] = slot.slotName
			end
		end
	end

	local equipped_weapon2 = pob2_common.json_object()
	local w2_names = { "Weapon 2", "Weapon 2 Swap", "Weapon 2 Set 3" }
	for ws = 1, M.effective_weapon_set_count(mod_db) do
		local w2_slot = items_tab.slots[w2_names[ws]]
		local w2_item = w2_slot and w2_slot.selItemId > 0 and items_tab.items[w2_slot.selItemId]
		if w2_item and w2_item.base then equipped_weapon2[tostring(ws)] = describe_item(w2_item) end
	end

	local info = describe_item(item)
	local main_flags = M.weapon_flag_state_for_ws(main_env.weaponSet, main_env)
	info.item_name = tostring(item.name or item.title or "")
	info.level_req = math.floor(tonumber(item.requirements and item.requirements.level) or 0)
	info.valid_slots = valid_slots
	info.has_radius = item.jewelRadiusIndex ~= nil
	info.charm_limit = M.effective_charm_limit(mod_db)
	info.active_charm_count = active_charm_count
	info.flag_state = {
		giants_blood = main_flags.giantsBlood,
		instruments_of_power = main_flags.instrumentsOfPower,
		lord_of_the_wilds = main_flags.lordOfTheWilds,
		arcane_archery = main_flags.arcaneArchery,
	}
	info.equipped_weapon2 = equipped_weapon2
	return info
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
