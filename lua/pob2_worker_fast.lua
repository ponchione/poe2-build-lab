local worker_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(worker_dir .. "pob2_common.lua")
local worker_fulldps = dofile(worker_dir .. "pob2_worker_fulldps.lua")
local worker_slots = dofile(worker_dir .. "pob2_worker_slots.lua")

local M = {}

local SPEC_TREE_CFG = { source = "Tree" }
local TRANSIENT_ITEM_WARNINGS = { "augmentLimitWarning", "socketLimitWarning" }

local COST_WARNING_POOLS = {
	{ "Life", "LifeCostWarningList" }, { "Mana", "ManaCostWarningList" }, { "Runic Ward", "WardCostWarningList" },
	{ "Rage", "RageCostWarningList" }, { "Energy Shield", "ESCostWarningList" },
}

local PCT_COST_WARNING_POOLS = {
	{ "Unreserved life", "LifePercentCostPercentCostWarningList" },
	{ "Unreserved Mana", "ManaPercentCostPercentCostWarningList" },
}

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

function M.insert_if_new(lines, seen, v)
	if type(v) == "string" and not seen[v] then
		seen[v] = true
		lines[#lines + 1] = v
	end
end

local function sort_skill_dps(a, b)
	return ((a.dps or 0) * (a.count or 1)) > ((b.dps or 0) * (b.count or 1))
end

function M.ensure_warn_stats(build_obj)
	if not build_obj._worker_warn_stats or build_obj._worker_warn_stats_src ~= build_obj.displayStats then
		build_obj._worker_warn_stats_src = build_obj.displayStats
		build_obj._worker_warn_stats = filter_warn_stats(build_obj.displayStats)
		build_obj._worker_minion_warn_stats = filter_warn_stats(build_obj.minionDisplayStats)
	end
	return build_obj._worker_warn_stats, build_obj._worker_minion_warn_stats
end

function M.collect_actor_stat_warnings(warnings_lines, seen, warn_stats, actor, sort_dps)
	if not actor or not actor.output then return end
	local skill_flags = actor.mainSkill and actor.mainSkill.activeEffect and actor.mainSkill.activeEffect.statSet
		and actor.mainSkill.activeEffect.statSet.skillFlags or {}
	local out = actor.output
	if sort_dps and type(out.SkillDPS) == "table" and #out.SkillDPS > 1 then
		table.sort(out.SkillDPS, sort_skill_dps)
	end
	for i = 1, #warn_stats do
		local sd = warn_stats[i]
		if not sd.flag or skill_flags[sd.flag] then
			local sv = out[sd.stat]
			if sv and sd.childStat then sv = sv[sd.childStat] end
			if sv and (not sd.condFunc or sd.condFunc(sv, out)) then
				local v = sd.warnFunc(sv, out)
				if v then M.insert_if_new(warnings_lines, seen, v) end
			end
		end
	end
	for i = 1, #COST_WARNING_POOLS do
		local pair = COST_WARNING_POOLS[i]
		local list = out[pair[2]]
		if list and #list > 0 then
			local pool_name = (out.EnergyShieldProtectsMana and pair[1] == "Mana") and "Energy Shield and Mana" or pair[1]
			M.insert_if_new(warnings_lines, seen, "You do not have enough " .. pool_name .. " to use: " .. table.concat(list, ", "))
		end
	end
	for i = 1, #PCT_COST_WARNING_POOLS do
		local pair = PCT_COST_WARNING_POOLS[i]
		local list = out[pair[2]]
		if list and #list > 0 then
			M.insert_if_new(warnings_lines, seen, "You do not have enough " .. pair[1] .. "% to use: " .. table.concat(list, ", "))
		end
	end
	if out.EternalLifeWarning then
		M.insert_if_new(warnings_lines, seen, "You cannot pay Life costs of skills while You have Energy Shield and have Eternal Life allocated")
	end
end

function M.install_headless_refresh_stat_list(build_obj)
	if not build_obj or build_obj._worker_refresh_patched then return end
	build_obj.RefreshStatList = function(self)
		local lines, seen = {}, {}
		if self.controls and self.controls.warnings then self.controls.warnings.lines = lines end
		local player_ws, minion_ws = M.ensure_warn_stats(self)
		local main_env = self.calcsTab and self.calcsTab.mainEnv
		if main_env then
			if main_env.minion then M.collect_actor_stat_warnings(lines, seen, minion_ws, main_env.minion, true) end
			if main_env.player then M.collect_actor_stat_warnings(lines, seen, player_ws, main_env.player, true) end
		end
		if self.InsertItemWarnings then self:InsertItemWarnings() end
		if self.EstimatePlayerProgress then self:EstimatePlayerProgress() end
	end
	build_obj._worker_refresh_patched = true
end

local function define_stub_class(name, methods, ctor)
	if not (common and common.classes) or common.classes[name] then return end
	local cls = newClass(name)
	cls[name] = ctor or function(self) return self end
	local noop = function() end
	for _, m in ipairs(methods or {}) do cls[m] = noop end
end

function M.install_boot_hooks()
	local orig_load_module = _G.LoadModule
	if type(orig_load_module) ~= "function" then return end

	local noop = function() end
	local buy_similar_stub = { openPopup = noop, Init = noop, BuildQuery = noop }
	local empty_sections, empty_table, cached_display_stats = {}, {}, nil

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
			cached_display_stats = cached_display_stats or orig_load_module(name, ...)
			return cached_display_stats
		elseif name == "Classes/CalcBreakdownControl" then
			define_stub_class("CalcBreakdownControl", { "SetBreakdownData" })
			return
		elseif name == "Classes/PassiveTreeView" then
			define_stub_class("PassiveTreeView", { "Load", "Save", "Draw", "Zoom", "Focus", "AddNodeName", "AddNodeTooltip" }, function(self)
				self.zoomLevel, self.zoom, self.zoomX, self.zoomY = 3, 1, 0, 0
				self.searchStr, self.searchStrCached, self.searchStrResults, self.showStatDifferences = "", "", {}, true
				return self
			end)
			return
		elseif name == "Classes/PoEAPI" then
			define_stub_class("PoEAPI", { "ValidateAuth", "ResetDetails", "UpdateMain" })
			return
		end

		local r1, r2, r3, r4 = orig_load_module(name, ...)

		if name == "Classes/PassiveTree" and common and common.classes and common.classes["PassiveTree"] then
			local pt = common.classes["PassiveTree"]
			if not pt._worker_headless_patched then
				pob2_common.patch_passive_tree_images(pt, true)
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
					if spec_has_class_start_distance_jewel(self) then return orig_paths(self, roots) end
				end
				ps._worker_headless_patched = true
			end
		end

		return r1, r2, r3, r4
	end
end

function M.perform(calcs, env, skip_ehp)
	local main_skill = env.player.mainSkill
	if main_skill.minion and not isValueInArray(env.player.activeSkillList, main_skill) then
		main_skill.skillModList = new("ModList"):ModList(main_skill.baseSkillModList)
		main_skill.minion.modDB = new("ModDB"):ModDB()
		main_skill.minion.modDB.actor = main_skill.minion
		calcs.createMinionSkills(env, main_skill)
	end
	calcs.perform(env, skip_ehp)
end

function M.apply_main_extra_outputs(env, output)
	local mod_db = env.modDB
	output.ExtraPoints = mod_db:Sum("BASE", nil, "ExtraPoints")
	output.WeaponSetPassivePoints = mod_db:Sum("BASE", nil, "WeaponSetPassivePoints")
	output.PassivePointsToWeaponSetPoints = mod_db:Sum("BASE", nil, "PassivePointsToWeaponSetPoints")
	output.CharmLimit = worker_slots.effective_charm_limit(mod_db)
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

function M.build_headless_main_env(build, calcs)
	local env, c_player, c_enemy, c_minion = calcs.initEnv(build, "MAIN")
	calcs.perform(env)
	local output = env.player.output
	worker_fulldps.apply_full_dps(build, calcs, {}, env, c_player, c_enemy, c_minion, true)
	worker_slots.populate_env_cost_warnings(build, calcs, env)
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
	local lengths = {}
	for _, field in ipairs(TRANSIENT_ITEM_WARNINGS) do
		lengths[field] = main_env.itemWarnings[field] and #main_env.itemWarnings[field]
	end
	return { item_warnings = main_env.itemWarnings, lengths = lengths }
end

function M.restore_item_warnings(snap, copy_into_env)
	for _, field in ipairs(TRANSIENT_ITEM_WARNINGS) do
		local list, prev_len = snap.item_warnings[field], snap.lengths[field] or 0
		if list then
			if copy_into_env and #list > prev_len then
				local dst = copy_into_env.itemWarnings[field] or {}
				copy_into_env.itemWarnings[field] = dst
				for i = prev_len + 1, #list do dst[#dst + 1] = list[i] end
			end
			for i = #list, prev_len + 1, -1 do list[i] = nil end
			if not snap.lengths[field] then snap.item_warnings[field] = nil end
		end
	end
end

return M
