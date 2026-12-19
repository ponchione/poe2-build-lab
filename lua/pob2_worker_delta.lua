local M = {}

local ITEM_FAST_ACCELERATE = { requirementsItems = true }
local SWAP_GEM_FAST_ACCELERATE = { requirementsItems = true, nodeAlloc = true }

local ITEM_SENSITIVE_MODS = {
	GiantsBlood = true, InstrumentsOfPower = true, LordOfTheWilds = true, ArcaneArchery = true,
	AdditionalRingSlot = true, EnableProsperosCoins = true, AdditionalWeaponSet = true,
	CanUseBonded = true, GemlingQuality = true, CannotGainSpiritFromEquipment = true,
	SocketRunesOnCharacter = true, ExtraJewelFunc = true, GrantedPassive = true,
	GrantedAscendancyNode = true, CanNotUseHelm = true, DisablesItem = true, CharmLimit = true,
	EffectOfBonusesFromQuiver = true, EffectOfBonusesFromAmulet = true,
	EffectOfBonusesFromWand = true, EffectOfBonusesFromFocus = true,
	NonUniqueTimeLostJewelRadius = true, AttributeRequirements = true,
	IgnoreAttributeRequirements = true, ExtraSkill = true,
}

local function compute_node_affects_items_or_skills(node)
	if not node then return true end
	if node.id == 39935 or node.dn == "Necromantic Talisman" then return true end
	if node.type == "Socket" or node.isJewelSocket or node.containJewelSocket or node.isBlighted then return true end
	if node.grantedSkills and #node.grantedSkills > 0 then return true end
	local ml = node.modList
	if ml then
		for i = 1, #ml do
			local mn = ml[i] and ml[i].name
			if type(mn) == "string" and (ITEM_SENSITIVE_MODS[mn]
				or mn:sub(1, 15) == "EffectOfBonuses"
				or mn:find("Jewel", 1, true) or mn:find("Socket", 1, true)
				or mn:find("Rune", 1, true) or mn:find("Radius", 1, true))
			then
				return true
			end
		end
	end
	return false
end

function M.node_affects_items_or_skills(node, state_cache)
	if not node then return true end
	if state_cache then
		local cached = state_cache.node_sensitive_cache[node]
		if cached ~= nil then return cached end
		local res = compute_node_affects_items_or_skills(node)
		state_cache.node_sensitive_cache[node] = res
		return res
	end
	return compute_node_affects_items_or_skills(node)
end

local function env_disables_item_accel(env)
	if (env.radiusJewelList and #env.radiusJewelList > 0)
		or (env.extraRadiusNodeList and next(env.extraRadiusNodeList) ~= nil)
		or env.talismanModList ~= nil or env.theIronMass ~= nil or env.weaponModList1 ~= nil
		or (env.modDB and (env.modDB:HasMod("LIST", nil, "ExtraJewelFunc")
			or env.modDB:HasMod("LIST", nil, "GrantedAscendancyNode")))
	then
		return true
	end
	if env.grantedPassives and env.allocNodes then
		for nid in pairs(env.grantedPassives) do
			local n = env.allocNodes[nid]
			if n and n.type == "Socket" then return true end
		end
	end
	return false
end

local function env_has_energy_blade(env)
	return env and env.modDB and env.modDB.conditions and env.modDB.conditions["AffectedByEnergyBlade"] and true or false
end

local function node_has_ws_jewel_effect(node)
	local ml = node and node.modList
	if not ml then return false end
	for i = 1, #ml do
		local mn = ml[i] and ml[i].name
		if mn == "JewelSmallPassiveSkillEffect" or mn == "JewelNotablePassiveSkillEffect" then return true end
	end
	return false
end

local function build_node_cache(env, calcs)
	if not env or not env.allocNodes then return nil end
	if (env.radiusJewelList and #env.radiusJewelList > 0)
		or (env.extraRadiusNodeList and next(env.extraRadiusNodeList) ~= nil)
	then
		return nil
	end
	local base_small_inc = 0
	for _, node in pairs(env.allocNodes) do
		if node_has_ws_jewel_effect(node) then return nil end
		base_small_inc = base_small_inc + node.modList:Sum("INC", nil, "SmallPassiveSkillEffect")
	end

	local base_flags_ml = new("ModList"):ModList()
	if env.useAltGemQualityStats then base_flags_ml:NewMod("GemlingQuality", "FLAG", true, "TreeCache") end
	if env.modDB and env.modDB:Flag(nil, "CanUseBonded") then base_flags_ml:NewMod("CanUseBonded", "FLAG", true, "TreeCache") end

	local base_mod_list, entries, base_alloc_ids, explode_nodes = new("ModList"):ModList(), {}, {}, {}
	local saved_explode, tmp_explode = env.explodeSources, {}
	env.explodeSources = tmp_explode
	for nid, node in pairs(env.allocNodes) do
		local before_ex = #tmp_explode
		local nml = calcs.buildModListForNode(env, node, nil, base_small_inc, false)
		local n_len, mods = #nml, nil
		if n_len > 0 then
			mods = {}
			for i = 1, n_len do
				local m = nml[i]
				mods[i] = m
				base_mod_list[#base_mod_list + 1] = m
			end
		end
		if #tmp_explode > before_ex then explode_nodes[#explode_nodes + 1] = { id = nid, node = node } end
		base_alloc_ids[nid] = true
		entries[#entries + 1] = { id = nid, mods = mods, n = n_len }
	end
	env.explodeSources = saved_explode

	return {
		base_small_inc = base_small_inc,
		base_flags_ml = base_flags_ml,
		base_mod_list = base_mod_list,
		entries = entries,
		base_alloc_ids = base_alloc_ids,
		explode_nodes = explode_nodes,
		scratch_out = new("ModList"):ModList(),
		scratch_node = new("ModList"):ModList(),
	}
end

local function node_changes_small_inc(nodes_tbl)
	if not nodes_tbl then return false end
	for node in pairs(nodes_tbl) do
		if type(node) == "table" and node.modList
			and node.modList:Sum("INC", nil, "SmallPassiveSkillEffect") ~= 0
		then
			return true
		end
	end
	return false
end

function M.new_state_cache(state_id, base_boss)
	return {
		state_id = state_id,
		base_boss = base_boss or "None",
		tiers = {},
		node_sensitive_cache = {},
		parsed_items = {},
		parsed_items_count = 0,
		swap_gem_cov = {},
		req_warn_stats = nil,
	}
end

function M.ensure_tier(state_cache, boss_key, build, calcs, preserve_item_mods)
	local key = boss_key or state_cache.base_boss or "None"
	local tier = state_cache.tiers[key]
	if tier then return tier end
	local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "CALCULATOR", {})
	preserve_item_mods(env)
	local unsafe = env_disables_item_accel(env)
	local has_eb = env_has_energy_blade(env)
	local fast_envs_by_ws, has_other_ws_envs = { [env.weaponSet] = env }, false
	if env.weaponSetEnvs then
		for ws, wenv in pairs(env.weaponSetEnvs) do
			preserve_item_mods(wenv)
			fast_envs_by_ws[ws] = wenv
			has_other_ws_envs = true
			if env_disables_item_accel(wenv) then unsafe = true end
			if env_has_energy_blade(wenv) then has_eb = true end
		end
	end
	tier = {
		base_player_db = c_player,
		base_enemy_db = c_enemy,
		base_minion_db = c_minion,
		fast_envs_by_ws = fast_envs_by_ws,
		ws_alloc_dirty = {},
		item_accel_safe = not unsafe,
		has_energy_blade = has_eb,
		has_other_ws_envs = has_other_ws_envs,
		node_cache = (not unsafe) and build_node_cache(env, calcs) or nil,
	}
	state_cache.tiers[key] = tier
	if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCULATOR then
		wipeTable(GlobalCache.cachedData.CALCULATOR)
	end
	return tier
end

local function ensure_ws_fast_env(tier, target_ws, build, calcs, preserve_item_mods)
	local existing = tier.fast_envs_by_ws[target_ws]
	if existing ~= nil then return existing or nil end
	if not tier.item_accel_safe then return nil end
	local ws_env = calcs.initEnv(
		build, "CALCULATOR",
		{ weaponSet = target_ws, skipWeaponSetContexts = true },
		{ cachedPlayerDB = tier.base_player_db, cachedEnemyDB = tier.base_enemy_db, cachedMinionDB = tier.base_minion_db }
	)
	preserve_item_mods(ws_env)
	if env_disables_item_accel(ws_env) then
		tier.fast_envs_by_ws[target_ws] = false
		return nil
	end
	if env_has_energy_blade(ws_env) then tier.has_energy_blade = true end
	tier.fast_envs_by_ws[target_ws] = ws_env
	if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCULATOR then
		wipeTable(GlobalCache.cachedData.CALCULATOR)
	end
	return ws_env
end

local function resolve_target_weapon_set(build, override)
	if override.weaponSet ~= nil then return override.weaponSet end
	local groups = build.skillsTab and build.skillsTab.socketGroupList
	if groups then
		local grp = groups[override.mainSocketGroup or build.mainSocketGroup or 1]
		if grp then return build.skillsTab:GetSocketGroupWeaponSet(grp) end
	end
	local main_env = build.calcsTab and build.calcsTab.mainEnv
	return (main_env and main_env.weaponSet) or 1
end

local function can_use_item_accelerated_delta(override, entry, tier, state_cache)
	if not tier or not tier.item_accel_safe then return false end
	if entry.rep_slot_name ~= nil or entry.toggle_flask ~= nil
		or entry.toggle_charm ~= nil or entry.extra_mods ~= nil
	then
		return false
	end
	if entry.swap_gem ~= nil then
		if tier.has_energy_blade then return false end
		local sg = entry.swap_gem
		if sg and type(sg.gem_id) == "string" and sg.gem_id:find("EnergyBlade", 1, true) then return false end
	end
	if override.addNodes then
		for node in pairs(override.addNodes) do
			if type(node) == "table" and M.node_affects_items_or_skills(node, state_cache) then return false end
		end
	end
	if override.removeNodes then
		for node in pairs(override.removeNodes) do
			if type(node) == "table" and M.node_affects_items_or_skills(node, state_cache) then return false end
		end
	end
	return true
end

local function reset_reusable_env(env, override)
	if not env then return end
	if env.player then env.player.weaponData2 = nil end
	env.itemWarnings = {}
	env.explodeSources = {}
	env.override = override
end

local active_ctx = {
	calcs = nil, orig_init_env = nil, orig_build_node_list = nil,
	tier = nil, override = nil, use_item_accel = false, accel_tbl = nil, node_cache = nil,
}

local function wrapped_init_env(b, m, ov, se)
	if se == nil and ov and ov.skipWeaponSetContexts then
		local tier, ws = active_ctx.tier, ov.weaponSet
		local ws_env = active_ctx.use_item_accel and tier.fast_envs_by_ws and tier.fast_envs_by_ws[ws] or nil
		local spec_env = { cachedPlayerDB = tier.base_player_db, cachedEnemyDB = tier.base_enemy_db, cachedMinionDB = tier.base_minion_db }
		if ws_env then
			reset_reusable_env(ws_env, ov)
			spec_env.env = ws_env
			spec_env.accelerate = active_ctx.accel_tbl
		end
		local res_env, rp, re, rm = active_ctx.orig_init_env(b, m, ov, spec_env)
		if ws_env then
			tier.fast_envs_by_ws[ws] = res_env
			if active_ctx.accel_tbl == ITEM_FAST_ACCELERATE then
				tier.ws_alloc_dirty[ws] = (ov.addNodes ~= nil or ov.removeNodes ~= nil)
			end
		end
		return res_env, rp, re, rm
	end
	return active_ctx.orig_init_env(b, m, ov, se)
end

local function wrapped_build_node_list(env, node_list, finish_jewels, include_keystone_mods)
	local nc = active_ctx.node_cache
	if not nc or env.mode ~= "CALCULATOR" then
		return active_ctx.orig_build_node_list(env, node_list, finish_jewels, include_keystone_mods)
	end
	if include_keystone_mods then return nc.base_flags_ml end
	local ov = env.override or active_ctx.override
	local add_nodes, remove_nodes = ov and ov.addNodes or nil, ov and ov.removeNodes or nil

	local ex_dst, ex_src = env.explodeSources, nc.explode_nodes
	for i = 1, #ex_src do
		local entry = ex_src[i]
		if not remove_nodes or not remove_nodes[entry.id] then ex_dst[#ex_dst + 1] = entry.node end
	end
	if not add_nodes and not remove_nodes then return nc.base_mod_list end

	local out = nc.scratch_out
	for i = #out, 1, -1 do out[i] = nil end
	local out_idx = 0
	if not remove_nodes then
		local src = nc.base_mod_list
		for i = 1, #src do out_idx = out_idx + 1; out[out_idx] = src[i] end
	else
		local entries = nc.entries
		for i = 1, #entries do
			local e = entries[i]
			if not remove_nodes[e.id] and e.n > 0 then
				local mods = e.mods
				for j = 1, e.n do out_idx = out_idx + 1; out[out_idx] = mods[j] end
			end
		end
	end
	if add_nodes then
		local base_ids, scratch, inc = nc.base_alloc_ids, nc.scratch_node, nc.base_small_inc
		local build_for_node = active_ctx.calcs.buildModListForNode
		for node in pairs(add_nodes) do
			if type(node) == "table" and (not base_ids[node.id] or (remove_nodes and remove_nodes[node.id])) then
				local nml = build_for_node(env, node, scratch, inc, false)
				for i = 1, #nml do out_idx = out_idx + 1; out[out_idx] = nml[i] end
			end
		end
	end
	return out
end

function M.init_delta_env(calcs, build, override, entry, state_cache, boss_key, preserve_item_mods)
	if not (state_cache and entry.extra_mods == nil) then
		return calcs.initEnv(build, "CALCULATOR", override)
	end
	local tier = M.ensure_tier(state_cache, boss_key, build, calcs, preserve_item_mods)
	local c_player, c_enemy, c_minion = tier.base_player_db, tier.base_enemy_db, tier.base_minion_db
	local use_item_accel = can_use_item_accelerated_delta(override, entry, tier, state_cache)
	local target_ws = resolve_target_weapon_set(build, override)
	local reusable_env = nil
	if use_item_accel then
		reusable_env = ensure_ws_fast_env(tier, target_ws, build, calcs, preserve_item_mods)
		if not reusable_env then use_item_accel = false end
	end

	local has_node_delta = (override.addNodes ~= nil or override.removeNodes ~= nil)
	local accel_tbl = (use_item_accel and not has_node_delta and not tier.ws_alloc_dirty[target_ws])
		and SWAP_GEM_FAST_ACCELERATE or ITEM_FAST_ACCELERATE
	local use_node_cache = use_item_accel and tier.node_cache ~= nil
		and not node_changes_small_inc(override.addNodes) and not node_changes_small_inc(override.removeNodes)

	local spec_env = { cachedPlayerDB = c_player, cachedEnemyDB = c_enemy, cachedMinionDB = c_minion }
	if reusable_env then
		reset_reusable_env(reusable_env, override)
		spec_env.env = reusable_env
		spec_env.accelerate = accel_tbl
	end

	local orig_init_env, orig_build_node_list = calcs.initEnv, calcs.buildModListForNodeList
	local hook_init = tier.has_other_ws_envs
	if hook_init or use_node_cache then
		active_ctx.calcs, active_ctx.orig_init_env, active_ctx.orig_build_node_list = calcs, orig_init_env, orig_build_node_list
		active_ctx.tier, active_ctx.override, active_ctx.use_item_accel = tier, override, use_item_accel
		active_ctx.accel_tbl, active_ctx.node_cache = accel_tbl, (use_node_cache and tier.node_cache or nil)
		if hook_init then calcs.initEnv = wrapped_init_env end
		if use_node_cache then calcs.buildModListForNodeList = wrapped_build_node_list end
	end

	local ok, env = pcall(orig_init_env, build, "CALCULATOR", override, spec_env)
	if hook_init then calcs.initEnv = orig_init_env end
	if use_node_cache then calcs.buildModListForNodeList = orig_build_node_list end
	if not ok then error(env, 0) end

	if reusable_env then
		tier.fast_envs_by_ws[target_ws] = env
		if accel_tbl == ITEM_FAST_ACCELERATE then tier.ws_alloc_dirty[target_ws] = has_node_delta end
	end
	return env, c_player, c_enemy, c_minion
end

function M.get_or_parse_item(cache, raw_text)
	if cache and cache.parsed_items[raw_text] ~= nil then return cache.parsed_items[raw_text] end
	local item = new("Item"):Item(raw_text)
	if not item or not item.base then return nil end
	local is_radius_jewel = item.jewelRadiusIndex ~= nil
		or (type(item.baseName) == "string"
			and (item.baseName:find("Time%-Lost") ~= nil or item.baseName:find("Timeless Jewel") ~= nil))
	if cache and not is_radius_jewel then
		if cache.parsed_items_count >= 64 then
			cache.parsed_items, cache.parsed_items_count = {}, 0
		end
		cache.parsed_items[raw_text] = item
		cache.parsed_items_count = cache.parsed_items_count + 1
	end
	return item
end

M.ITEM_FAST_ACCELERATE = ITEM_FAST_ACCELERATE
M.SWAP_GEM_FAST_ACCELERATE = SWAP_GEM_FAST_ACCELERATE
return M
