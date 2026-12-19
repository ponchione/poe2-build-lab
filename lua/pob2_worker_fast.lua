local M = {}

local ITEM_FAST_ACCELERATE = {
	requirementsItems = true,
}

local SPEC_TREE_CFG = { source = "Tree" }

local ITEM_SENSITIVE_MODS = {
	GiantsBlood = true,
	InstrumentsOfPower = true,
	LordOfTheWilds = true,
	ArcaneArchery = true,
	AdditionalRingSlot = true,
	EnableProsperosCoins = true,
	AdditionalWeaponSet = true,
	CanUseBonded = true,
	GemlingQuality = true,
	CannotGainSpiritFromEquipment = true,
	SocketRunesOnCharacter = true,
	ExtraJewelFunc = true,
	GrantedPassive = true,
	GrantedAscendancyNode = true,
	CanNotUseHelm = true,
	DisablesItem = true,
	CharmLimit = true,
	EffectOfBonusesFromQuiver = true,
	EffectOfBonusesFromAmulet = true,
	EffectOfBonusesFromWand = true,
	EffectOfBonusesFromFocus = true,
	NonUniqueTimeLostJewelRadius = true,
	AttributeRequirements = true,
	IgnoreAttributeRequirements = true,
}

local function make_dummy_image_handle()
	return {
		Load = function() return false end,
		Unload = function() end,
		IsValid = function() return false end,
		IsLoading = function() return false end,
		SetLoadingPriority = function() end,
		ImageSize = function() return 1, 1 end,
	}
end

local function spec_has_class_start_distance_jewel(spec)
	if not spec or not spec.jewels or not spec.build or not spec.build.itemsTab then
		return false
	end
	local items = spec.build.itemsTab.items
	if not items then return false end
	for node_id, item_id in pairs(spec.jewels) do
		if item_id and item_id > 0 and spec.allocNodes and spec.allocNodes[node_id] then
			local item = items[item_id]
			if item and item.jewelData and item.jewelData.jewelIncEffectFromClassStart then
				return true
			end
		end
	end
	return false
end

function M.install_boot_hooks()
	local orig_load_module = _G.LoadModule
	if type(orig_load_module) ~= "function" then return end

	local buy_similar_stub = {
		openPopup = function() end,
		Init = function() end,
		BuildQuery = function() end,
	}
	local empty_sections = {}
	local passive_tree_view_stub_installed = false
	local poe_api_stub_installed = false

	_G.LoadModule = function(name, ...)
		if name == "Classes/CompareBuySimilar" then
			return buy_similar_stub
		elseif name == "Modules/CalcSections" then
			return empty_sections
		elseif name == "Classes/PassiveTreeView" then
			if not passive_tree_view_stub_installed and common and common.classes and not common.classes["PassiveTreeView"] then
				local cls = newClass("PassiveTreeView")
				function cls:PassiveTreeView()
					self.zoomLevel = 3
					self.zoom = 1
					self.zoomX = 0
					self.zoomY = 0
					self.searchStr = ""
					self.searchStrCached = ""
					self.searchStrResults = {}
					self.showStatDifferences = true
					return self
				end
				function cls:Load() end
				function cls:Save() end
				function cls:Draw() end
				function cls:Zoom() end
				function cls:Focus() end
				function cls:AddNodeName() end
				function cls:AddNodeTooltip() end
				passive_tree_view_stub_installed = true
			end
			return
		elseif name == "Classes/PoEAPI" then
			if not poe_api_stub_installed and common and common.classes and not common.classes["PoEAPI"] then
				local cls = newClass("PoEAPI")
				function cls:PoEAPI() return self end
				function cls:ValidateAuth() end
				function cls:ResetDetails() end
				function cls:UpdateMain() end
				poe_api_stub_installed = true
			end
			return
		end

		local r1, r2, r3, r4 = orig_load_module(name, ...)

		if name == "Classes/PassiveTree" and common and common.classes and common.classes["PassiveTree"] then
			local pt = common.classes["PassiveTree"]
			if not pt._worker_headless_patched then
				local dummy = make_dummy_image_handle()
				pt.LoadImage = function(self, imgName, data_tbl)
					if type(data_tbl) == "table" then
						data_tbl.handle = dummy
						data_tbl.width = 1
						data_tbl.height = 1
					end
				end
				pt.BuildConnector = function() return {} end
				pt._worker_headless_patched = true
			end
		elseif name == "Classes/PassiveSpec" and common and common.classes and common.classes["PassiveSpec"] then
			local ps = common.classes["PassiveSpec"]
			if not ps._worker_headless_patched and type(ps.BuildNodePathsToRootNodes) == "function" then
				local orig_paths = ps.BuildNodePathsToRootNodes
				ps.BuildNodePathsToRootNodes = function(self, roots)
					if spec_has_class_start_distance_jewel(self) then
						return orig_paths(self, roots)
					end
				end
				ps._worker_headless_patched = true
			end
		end

		return r1, r2, r3, r4
	end
end

function M.effective_weapon_set_count(mod_db)
	return (mod_db and mod_db:Flag(nil, "AdditionalWeaponSet")) and 3 or 2
end

function M.effective_charm_limit(mod_db)
	if not mod_db then return 0 end
	local lim = mod_db:Override(nil, "CharmLimit") or mod_db:Sum("BASE", nil, "CharmLimit") or 0
	if lim < 0 then return 0 end
	if lim > 3 then return 3 end
	return math.floor(lim)
end

function M.weapon_flag_state_for_ws(build, ws, main_env)
	local env = main_env
	if ws and main_env and ws ~= main_env.weaponSet and main_env.weaponSetEnvs and main_env.weaponSetEnvs[ws] then
		env = main_env.weaponSetEnvs[ws]
	end
	local mod_db = env and env.modDB
	return {
		giantsBlood = not not (mod_db and mod_db:Flag(nil, "GiantsBlood")),
		instrumentsOfPower = not not (mod_db and mod_db:Flag(nil, "InstrumentsOfPower")),
		lordOfTheWilds = not not (mod_db and mod_db:Flag(nil, "LordOfTheWilds")),
		arcaneArchery = not not (mod_db and mod_db:Flag(nil, "ArcaneArchery")),
	}
end

function M.preserve_accelerated_item_mods(env)
	if not env or not env.modDB or not env.itemModDB or env._worker_accel_items_synced then
		return
	end
	local item_db, mod_db = env.itemModDB, env.modDB
	for _, mod_name in ipairs({ "Spirit", "CharmLimit" }) do
		local list = mod_db.mods and mod_db.mods[mod_name]
		if list then
			local existing = {}
			local item_list = item_db.mods and item_db.mods[mod_name]
			if item_list then
				for i = 1, #item_list do existing[item_list[i]] = true end
			end
			for i = 1, #list do
				local m = list[i]
				if m and not existing[m] and type(m.source) == "string" and m.source:sub(1, 5) == "Item:" then
					item_db:AddMod(m)
				end
			end
		end
	end
	if mod_db.multipliers then
		for _, mult_name in ipairs({ "CorruptedMagicJewelEffect", "CorruptedRareJewelEffect" }) do
			local mv = mod_db.multipliers[mult_name]
			if mv and mv ~= 0 then
				item_db.multipliers[mult_name] = mv
			end
		end
	end
	env._worker_accel_items_synced = true
end

function M.apply_main_extra_outputs(env, output)
	if not env or not env.modDB or not output then return end
	local mod_db = env.modDB
	output.ExtraPoints = mod_db:Sum("BASE", nil, "ExtraPoints")
	output.WeaponSetPassivePoints = mod_db:Sum("BASE", nil, "WeaponSetPassivePoints")
	output.PassivePointsToWeaponSetPoints = mod_db:Sum("BASE", nil, "PassivePointsToWeaponSetPoints")
	output.CharmLimit = M.effective_charm_limit(mod_db)
	output["Spec:LifeInc"] = mod_db:Sum("INC", nil, "Life")
	output["Spec:ManaInc"] = mod_db:Sum("INC", SPEC_TREE_CFG, "Mana")
	output["Spec:ArmourInc"] = mod_db:Sum("INC", SPEC_TREE_CFG, "Armour", "ArmourAndEvasion")
	output["Spec:EvasionInc"] = mod_db:Sum("INC", SPEC_TREE_CFG, "Evasion", "ArmourAndEvasion")
	output["Spec:EnergyShieldInc"] = mod_db:Sum("INC", SPEC_TREE_CFG, "EnergyShield")
	if not output.EternalLifeWarning and mod_db:Flag(nil, "EternalLife") and (output.EnergyShieldRecoveryCap or 0) > 0 then
		if (output.LifeCost or 0) > 0 or (output.LifePerSecondCost or 0) > 0 then
			output.EternalLifeWarning = true
		end
	end
end

function M.build_headless_main_env(build, calcs, fulldps_mod, populate_cost_warnings)
	local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "MAIN")
	calcs.perform(env)
	local output = env.player.output
	local full_dps = fulldps_mod.calc_full_dps_fast(
		build, calcs, {}, env, c_player, c_enemy, c_minion, M.preserve_accelerated_item_mods, true
	)
	output.SkillDPS = full_dps.skills
	output.FullDPS = full_dps.combinedDPS
	output.FullDotDPS = full_dps.TotalDotDPS
	if populate_cost_warnings then
		populate_cost_warnings(env)
	end
	M.apply_main_extra_outputs(env, output)
	for _, k in ipairs({
		"skillsUsed", "conditionsUsed", "enemyConditionsUsed", "minionConditionsUsed",
		"multipliersUsed", "enemyMultipliersUsed", "perStatsUsed", "enemyPerStatsUsed",
		"tagTypesUsed", "modsUsed",
	}) do
		env[k] = {}
	end
	return env
end

function M.node_affects_items_or_skills(node)
	if not node then return true end
	if node.id == 39935 or node.dn == "Necromantic Talisman" then return true end
	if node.type == "Socket" or node.isJewelSocket or node.containJewelSocket or node.isBlighted then
		return true
	end
	if node.grantedSkills and #node.grantedSkills > 0 then return true end
	local ml = node.modList
	if ml then
		for i = 1, #ml do
			local mn = ml[i] and ml[i].name
			if type(mn) == "string" then
				if ITEM_SENSITIVE_MODS[mn]
					or mn:sub(1, 15) == "EffectOfBonuses"
					or mn:find("Jewel", 1, true)
					or mn:find("Socket", 1, true)
					or mn:find("Rune", 1, true)
					or mn:find("Radius", 1, true)
				then
					return true
				end
			end
		end
	end
	return false
end

function M.can_use_item_accelerated_delta(override, entry, state_cache)
	if not state_cache or not state_cache.item_accel_safe then return false end
	if entry.rep_slot_name ~= nil or entry.toggle_flask ~= nil or entry.toggle_charm ~= nil
		or entry.swap_gem ~= nil or entry.weapon_set ~= nil or entry.main_socket_group ~= nil
		or entry.enemy_is_boss ~= nil or entry.extra_mods ~= nil
	then
		return false
	end
	if override.addNodes then
		for node in pairs(override.addNodes) do
			if type(node) == "table" and M.node_affects_items_or_skills(node) then return false end
		end
	end
	if override.removeNodes then
		for node in pairs(override.removeNodes) do
			if type(node) == "table" and M.node_affects_items_or_skills(node) then return false end
		end
	end
	return true
end

function M.new_state_cache(state_id)
	return {
		state_id = state_id,
		base_player_db = nil,
		base_enemy_db = nil,
		base_minion_db = nil,
		fast_env = nil,
		fast_ws_envs = nil,
		item_accel_safe = nil,
		parsed_items = {},
		parsed_items_count = 0,
	}
end

local function env_disables_item_accel(env)
	return (env.radiusJewelList and #env.radiusJewelList > 0)
		or (env.modDB and (env.modDB:HasMod("LIST", nil, "ExtraJewelFunc") or env.modDB:HasMod("LIST", nil, "GrantedAscendancyNode")))
		or env.talismanModList ~= nil
end

function M.ensure_state_dbs(cache, build, calcs)
	if cache.base_player_db then return cache end
	local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "CALCULATOR", {})
	M.preserve_accelerated_item_mods(env)
	local unsafe = env_disables_item_accel(env)
	local ws_envs = {}
	if env.weaponSetEnvs then
		for ws, wenv in pairs(env.weaponSetEnvs) do
			M.preserve_accelerated_item_mods(wenv)
			ws_envs[ws] = wenv
			if env_disables_item_accel(wenv) then unsafe = true end
		end
	end
	cache.base_player_db = c_player
	cache.base_enemy_db = c_enemy
	cache.base_minion_db = c_minion
	cache.fast_env = env
	cache.fast_ws_envs = ws_envs
	cache.item_accel_safe = not unsafe
	if GlobalCache and GlobalCache.cachedData and GlobalCache.cachedData.CALCULATOR then
		wipeTable(GlobalCache.cachedData.CALCULATOR)
	end
	return cache
end

local function reset_reusable_env(env, override)
	if not env then return end
	if env.player then env.player.weaponData2 = nil end
	env.itemWarnings = {}
	env.explodeSources = {}
	env.override = override
end

function M.init_delta_env(calcs, build, override, entry, state_cache)
	if not (state_cache and entry.enemy_is_boss == nil and entry.extra_mods == nil) then
		return calcs.initEnv(build, "CALCULATOR", override)
	end
	M.ensure_state_dbs(state_cache, build, calcs)
	local c_player, c_enemy, c_minion = state_cache.base_player_db, state_cache.base_enemy_db, state_cache.base_minion_db
	local use_item_accel = M.can_use_item_accelerated_delta(override, entry, state_cache)
	local function make_spec_env(reusable_env, ov)
		if reusable_env then
			reset_reusable_env(reusable_env, ov)
			return { cachedPlayerDB = c_player, cachedEnemyDB = c_enemy, cachedMinionDB = c_minion, env = reusable_env, accelerate = ITEM_FAST_ACCELERATE }
		end
		return { cachedPlayerDB = c_player, cachedEnemyDB = c_enemy, cachedMinionDB = c_minion }
	end
	local orig_init_env = calcs.initEnv
	calcs.initEnv = function(b, m, ov, se)
		if se == nil and ov and ov.skipWeaponSetContexts then
			local ws_env = use_item_accel and state_cache.fast_ws_envs and state_cache.fast_ws_envs[ov.weaponSet] or nil
			local res_env, rp, re, rm = orig_init_env(b, m, ov, make_spec_env(ws_env, ov))
			if ws_env then state_cache.fast_ws_envs[ov.weaponSet] = res_env end
			return res_env, rp, re, rm
		end
		return orig_init_env(b, m, ov, se)
	end
	local spec_env = make_spec_env(use_item_accel and state_cache.fast_env or nil, override)
	local ok, env = pcall(orig_init_env, build, "CALCULATOR", override, spec_env)
	calcs.initEnv = orig_init_env
	if not ok then error(env, 0) end
	if use_item_accel then state_cache.fast_env = env end
	return env, c_player, c_enemy, c_minion
end

function M.get_or_parse_item(cache, raw_text)
	if cache and cache.parsed_items[raw_text] ~= nil then
		return cache.parsed_items[raw_text]
	end
	local item = new("Item"):Item(raw_text)
	if not item or not item.base then return nil end
	local is_radius_jewel = item.jewelRadiusIndex ~= nil
		or (type(item.baseName) == "string"
			and (item.baseName:find("Time%-Lost") ~= nil or item.baseName:find("Timeless Jewel") ~= nil))
	if cache and not is_radius_jewel then
		if cache.parsed_items_count >= 64 then
			cache.parsed_items = {}
			cache.parsed_items_count = 0
		end
		cache.parsed_items[raw_text] = item
		cache.parsed_items_count = cache.parsed_items_count + 1
	end
	return item
end

function M.snapshot_item_warnings(main_env)
	local iw = main_env and main_env.itemWarnings
	if not iw then return nil end
	local aug = iw.augmentLimitWarning
	local sock = iw.socketLimitWarning
	return {
		iw = iw,
		had_aug = aug ~= nil,
		aug_len = aug and #aug or 0,
		had_sock = sock ~= nil,
		sock_len = sock and #sock or 0,
	}
end

function M.restore_item_warnings(snap, copy_into_env)
	if not snap or not snap.iw then return end
	local iw = snap.iw
	local function handle_field(field, had, prev_len)
		local list = iw[field]
		if not list then return end
		if copy_into_env and #list > prev_len then
			copy_into_env.itemWarnings = copy_into_env.itemWarnings or {}
			local dst = copy_into_env.itemWarnings[field]
			if not dst then
				dst = {}
				copy_into_env.itemWarnings[field] = dst
			end
			for i = prev_len + 1, #list do dst[#dst + 1] = list[i] end
		end
		if not had then
			iw[field] = nil
		else
			for i = #list, prev_len + 1, -1 do list[i] = nil end
		end
	end
	handle_field("augmentLimitWarning", snap.had_aug, snap.aug_len)
	handle_field("socketLimitWarning", snap.had_sock, snap.sock_len)
end

M.ITEM_FAST_ACCELERATE = ITEM_FAST_ACCELERATE
return M
