local worker_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local worker_delta = dofile(worker_dir .. "pob2_worker_delta.lua")

local M = {}

local SPEC_TREE_CFG = { source = "Tree" }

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

local function filter_warn_stats(stat_list)
	local out = {}
	if type(stat_list) ~= "table" then return out end
	for i = 1, #stat_list do
		local sd = stat_list[i]
		if sd and sd.stat and sd.warnFunc then
			out[#out + 1] = sd
		end
	end
	return out
end

local function insert_if_new(lines, seen, v)
	if v and not seen[v] then
		seen[v] = true
		lines[#lines + 1] = v
	end
end

local function sort_skill_dps(a, b)
	return ((a.dps or 0) * (a.count or 1)) > ((b.dps or 0) * (b.count or 1))
end

local function collect_actor_stat_warnings(warnings_lines, seen, warn_stats, actor)
	if not actor or not actor.output then return end
	local skill_flags = actor.mainSkill and actor.mainSkill.activeEffect and actor.mainSkill.activeEffect.statSet
		and actor.mainSkill.activeEffect.statSet.skillFlags or {}
	local out = actor.output
	if type(out.SkillDPS) == "table" and #out.SkillDPS > 1 then
		table.sort(out.SkillDPS, sort_skill_dps)
	end
	for i = 1, #warn_stats do
		local sd = warn_stats[i]
		if not sd.flag or skill_flags[sd.flag] then
			local sv = out[sd.stat]
			if sv and sd.childStat then sv = sv[sd.childStat] end
			if sv and (not sd.condFunc or sd.condFunc(sv, out)) then
				local v = sd.warnFunc(sv, out)
				if v then insert_if_new(warnings_lines, seen, v) end
			end
		end
	end
	for i = 1, #COST_WARNING_POOLS do
		local pair = COST_WARNING_POOLS[i]
		local list = out[pair[2]]
		if list and #list > 0 then
			local pool_name = (out.EnergyShieldProtectsMana and pair[1] == "Mana") and "Energy Shield and Mana" or pair[1]
			insert_if_new(warnings_lines, seen, "You do not have enough " .. pool_name .. " to use: " .. table.concat(list, ", "))
		end
	end
	for i = 1, #PCT_COST_WARNING_POOLS do
		local pair = PCT_COST_WARNING_POOLS[i]
		local list = out[pair[2]]
		if list and #list > 0 then
			insert_if_new(warnings_lines, seen, "You do not have enough " .. pair[1] .. "% to use: " .. table.concat(list, ", "))
		end
	end
	if out.EternalLifeWarning then
		insert_if_new(warnings_lines, seen, "You cannot pay Life costs of skills while You have Energy Shield and have Eternal Life allocated")
	end
end

function M.install_headless_refresh_stat_list(build_obj)
	if not build_obj or build_obj._worker_refresh_patched then return end
	build_obj.RefreshStatList = function(self)
		local lines, seen = {}, {}
		if self.controls and self.controls.warnings then
			self.controls.warnings.lines = lines
		end
		if not self._worker_warn_stats or self._worker_warn_stats_src ~= self.displayStats then
			self._worker_warn_stats_src = self.displayStats
			self._worker_warn_stats = filter_warn_stats(self.displayStats)
			self._worker_minion_warn_stats = filter_warn_stats(self.minionDisplayStats)
		end
		local main_env = self.calcsTab and self.calcsTab.mainEnv
		if main_env then
			if main_env.minion then
				collect_actor_stat_warnings(lines, seen, self._worker_minion_warn_stats, main_env.minion)
			end
			if main_env.player then
				collect_actor_stat_warnings(lines, seen, self._worker_warn_stats, main_env.player)
			end
		end
		if self.InsertItemWarnings then self:InsertItemWarnings() end
		if self.EstimatePlayerProgress then self:EstimatePlayerProgress() end
	end
	build_obj._worker_refresh_patched = true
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
	local empty_table = {}
	local cached_display_stats = nil
	local passive_tree_view_stub_installed = false
	local poe_api_stub_installed = false
	local breakdown_stub_installed = false

	_G.LoadModule = function(name, ...)
		if name == "Classes/CompareBuySimilar" then
			return buy_similar_stub
		elseif name == "Modules/CalcSections" then
			return empty_sections
		elseif name == "Data/Rares" or name == "Modules/BuildList" then
			return empty_table
		elseif name == "Modules/BuildSiteTools" then
			_G.buildSites = { websiteList = {} }
			return _G.buildSites
		elseif name == "Modules/BuildDisplayStats" then
			if not cached_display_stats then
				cached_display_stats = orig_load_module(name, ...)
			end
			return cached_display_stats
		elseif name == "Classes/CalcBreakdownControl" then
			if not breakdown_stub_installed and common and common.classes and not common.classes["CalcBreakdownControl"] then
				local cls = newClass("CalcBreakdownControl")
				function cls:CalcBreakdownControl() return self end
				function cls:SetBreakdownData() end
				breakdown_stub_installed = true
			end
			return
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
				if type(pt.PassiveTree) == "function" then
					local orig_ctor = pt.PassiveTree
					pt.PassiveTree = function(self, ...)
						local ml = _G.modLib
						local orig_fmt = ml and ml.formatMod
						if orig_fmt then ml.formatMod = function() return "" end end
						local ok, res = pcall(orig_ctor, self, ...)
						if orig_fmt then ml.formatMod = orig_fmt end
						if not ok then error(res, 0) end
						return res
					end
				end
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

function M.new_state_cache(state_id, base_boss)
	return worker_delta.new_state_cache(state_id, base_boss)
end

function M.ensure_tier(state_cache, boss_key, build, calcs)
	return worker_delta.ensure_tier(state_cache, boss_key, build, calcs, M.preserve_accelerated_item_mods)
end

function M.init_delta_env(calcs, build, override, entry, state_cache, boss_key)
	return worker_delta.init_delta_env(calcs, build, override, entry, state_cache, boss_key, M.preserve_accelerated_item_mods)
end

M.node_affects_items_or_skills = worker_delta.node_affects_items_or_skills
M.get_or_parse_item = worker_delta.get_or_parse_item
M.ITEM_FAST_ACCELERATE = worker_delta.ITEM_FAST_ACCELERATE
return M
