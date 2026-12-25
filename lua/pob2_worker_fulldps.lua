local M = {}

local t_insert, m_min = table.insert, math.min

local FULL_DPS_ACCELERATE = {
	nodeAlloc = true,
	requirementsItems = true,
	requirementsGems = true,
	skills = true,
	everything = true,
}

local HARVEST_FIELDS = {
	"TotalDPS",
	"BleedDPS",
	"CorruptingBloodDPS",
	"IgniteDPS",
	"BurningGroundDPS",
	"PoisonDPS",
	"CausticGroundDPS",
	"ImpaleDPS",
	"DecayDPS",
	"TotalDot",
	"CullMultiplier",
}

local MERGE_STATS_SPEC = {
	{ key = "BleedDPS", target = "bleedDPS", mode = "max" },
	{ key = "CorruptingBloodDPS", target = "corruptingBloodDPS", mode = "max" },
	{ key = "IgniteDPS", target = "igniteDPS", mode = "max" },
	{ key = "BurningGroundDPS", target = "burningGroundDPS", mode = "max" },
	{ key = "PoisonDPS", target = "poisonDPS", mode = "max" },
	{ key = "CausticGroundDPS", target = "causticGroundDPS", mode = "max" },
	{ key = "ImpaleDPS", target = "impaleDPS", mode = "add", scaled = true },
	{ key = "DecayDPS", target = "decayDPS", mode = "add" },
	{ key = "CullMultiplier", target = "cullingMulti", mode = "cull" },
}

function M.preserve_accelerated_item_mods(env)
	if env._worker_accel_items_synced then return end
	local item_db, mod_db = env.itemModDB, env.modDB
	for _, mod_name in ipairs({ "Spirit", "CharmLimit" }) do
		local existing = {}
		for _, m in ipairs(item_db.mods[mod_name] or {}) do existing[m] = true end
		for _, m in ipairs(mod_db.mods[mod_name] or {}) do
			if not existing[m] and type(m.source) == "string" and m.source:sub(1, 5) == "Item:" then
				item_db:AddMod(m)
			end
		end
	end
	for _, mult_name in ipairs({ "CorruptedMagicJewelEffect", "CorruptedRareJewelEffect" }) do
		local mv = mod_db.multipliers[mult_name]
		if mv and mv ~= 0 then item_db.multipliers[mult_name] = mv end
	end
	env._worker_accel_items_synced = true
end

local function init_env_with_node_count_deltas(calcs, build, mode, override, spec_env)
	local spec = build.spec
	if not (override.addNodes or override.removeNodes) then
		return calcs.initEnv(build, mode, override, spec_env)
	end
	local prev_notable = spec.allocatedNotableCount or 0
	local prev_smith = spec.allocatedSmithBodyArmourNodeCount or 0
	local prev_mastery = spec.allocatedMasteryCount or 0
	local prev_mastery_type = spec.allocatedMasteryTypeCount or 0
	local prev_types = spec.allocatedMasteryTypes or {}
	local next_notable, next_smith = prev_notable, prev_smith
	local next_mastery, next_mastery_type = prev_mastery, prev_mastery_type
	local next_types = nil

	local function apply_node_delta(node, sign)
		if node.type == "Notable" then
			next_notable = next_notable + sign
			if node.applyToArmour then next_smith = next_smith + sign end
		elseif node.type == "Mastery" then
			if not next_types then
				next_types = {}
				for k, v in pairs(prev_types) do next_types[k] = v end
			end
			next_mastery = next_mastery + sign
			local prev = next_types[node.name] or 0
			next_types[node.name] = prev + sign
			if sign > 0 and prev == 0 then
				next_mastery_type = next_mastery_type + 1
			elseif sign < 0 and prev == 1 then
				next_mastery_type = next_mastery_type - 1
			end
		end
	end

	if override.addNodes then
		for node in pairs(override.addNodes) do
			if type(node) == "table" and (not spec.allocNodes[node.id] or (override.removeNodes and (override.removeNodes[node.id] or override.removeNodes[spec.allocNodes[node.id]]))) then
				apply_node_delta(node, 1)
			end
		end
	end
	if override.removeNodes then
		for node in pairs(override.removeNodes) do
			if type(node) == "table" and spec.allocNodes[node.id] then apply_node_delta(node, -1) end
		end
	end

	spec.allocatedNotableCount = next_notable
	spec.allocatedSmithBodyArmourNodeCount = next_smith
	spec.allocatedMasteryCount = next_mastery
	spec.allocatedMasteryTypeCount = next_mastery_type
	if next_types then spec.allocatedMasteryTypes = next_types end

	local ok, e, cp, ce, cm = pcall(calcs.initEnv, build, mode, override, spec_env)

	spec.allocatedNotableCount = prev_notable
	spec.allocatedSmithBodyArmourNodeCount = prev_smith
	spec.allocatedMasteryCount = prev_mastery
	spec.allocatedMasteryTypeCount = prev_mastery_type
	if next_types then spec.allocatedMasteryTypes = prev_types end

	if not ok then error(e, 0) end
	return e, cp, ce, cm
end

local function capture_fields(output)
	local captured = {}
	for i = 1, #HARVEST_FIELDS do
		local f = HARVEST_FIELDS[i]
		captured[f] = output[f]
	end
	return captured
end

local function merge_full_dps_pass(full_dps, sources, actors)
	for _, actor in ipairs(actors) do
		local out, count, dot_scale = actor.out, actor.count, actor.dotScale
		local total_dps = out.TotalDPS or 0
		if total_dps > 0 then
			t_insert(full_dps.skills, {
				name = actor.name, dps = total_dps, count = count,
				trigger = actor.trigger, skillPart = actor.skillPart,
			})
			full_dps.combinedDPS = full_dps.combinedDPS + total_dps * count
		end
		local total_dot = out.TotalDot or 0
		if total_dot > 0 and dot_scale then
			full_dps.dotDPS = full_dps.dotDPS + total_dot * dot_scale
		end
		for _, spec in ipairs(MERGE_STATS_SPEC) do
			local val = out[spec.key] or 0
			if spec.mode == "max" then
				if val > full_dps[spec.target] then
					full_dps[spec.target] = val
					sources[spec.target] = actor.sourceName
				end
			elseif spec.mode == "add" then
				full_dps[spec.target] = full_dps[spec.target] + (spec.scaled and val * count or val)
			elseif spec.mode == "cull" and val > 1 and val > full_dps[spec.target] then
				full_dps[spec.target] = val
			end
		end
	end
end

local function find_active_skill_in_env(env, source_skill)
	for _, candidate in ipairs(env.player.activeSkillList or {}) do
		if candidate.socketGroup == source_skill.socketGroup
			and candidate.activeEffect.srcInstance == source_skill.activeEffect.srcInstance
			and candidate.activeEffect.grantedEffect.id == source_skill.activeEffect.grantedEffect.id
		then
			return candidate
		end
	end
end

local function harvest_skill_pass(calcs, skill_env, active_skill, active_skill_count)
	local skill_name = calcs.getActiveSkillDisplayName(active_skill)
	local dot_can_stack = active_skill.activeEffect.statSet.skillFlags.DotCanStack
	local actors, minion_out = {}, nil
	if active_skill.minion or skill_env.minion then
		minion_out = capture_fields(skill_env.minion.output)
		local prefix = (active_skill.minion or skill_env.minion).minionData.name .. ": "
		t_insert(actors, {
			out = minion_out, name = skill_name, count = active_skill_count,
			trigger = active_skill.infoTrigger, skillPart = prefix .. (active_skill.skillPartName or ""),
			sourceName = skill_name, dotScale = 1,
		})
		if active_skill.activeEffect.grantedEffect.name == "Absolution"
			and skill_env.modDB:Flag(false, "Condition:AbsolutionSkillDamageCountedOnce")
		then
			active_skill_count = 1
			active_skill.infoMessage2 = "Skill Damage"
		end
	end
	local player_out = capture_fields(skill_env.player.output)
	local minion_contributed = minion_out and minion_out.TotalDPS and minion_out.TotalDPS > 0
	t_insert(actors, {
		out = player_out, name = skill_name, count = active_skill_count,
		trigger = active_skill.infoTrigger,
		skillPart = minion_contributed and active_skill.infoMessage2 or active_skill.skillPartName,
		sourceName = skill_name, dotScale = dot_can_stack and active_skill_count or 1,
	})
	return actors
end

local function finalize_full_dps(full_dps, sources)
	full_dps.TotalDotDPS = 0
	local dot_entries = {
		{ "bleedDPS", "Best Bleed DPS", true }, { "corruptingBloodDPS", "Best Corr. Blood DPS", true },
		{ "igniteDPS", "Best Ignite DPS", true }, { "burningGroundDPS", "Best Burning Ground DPS", true },
		{ "poisonDPS", "Best Poison DPS", true }, { "causticGroundDPS", "Best Caustic Ground DPS", true },
		{ "decayDPS", "Full Decay DPS", false }, { "dotDPS", "Full DoT DPS", false },
	}
	for _, entry in ipairs(dot_entries) do
		local v = full_dps[entry[1]]
		if v > 0 then
			t_insert(full_dps.skills, { name = entry[2], dps = v, count = 1, source = entry[3] and (sources[entry[1]] or "") or nil })
			full_dps.TotalDotDPS = full_dps.TotalDotDPS + v
		end
	end
	if full_dps.impaleDPS > 0 then
		t_insert(full_dps.skills, { name = "Full Impale DPS", dps = full_dps.impaleDPS, count = 1 })
		full_dps.combinedDPS = full_dps.combinedDPS + full_dps.impaleDPS
	end
	full_dps.TotalDotDPS = m_min(full_dps.TotalDotDPS, data.misc.DotDpsCap)
	full_dps.combinedDPS = full_dps.combinedDPS + full_dps.TotalDotDPS
	if full_dps.cullingMulti > 0 then
		full_dps.cullingDPS = full_dps.combinedDPS * (full_dps.cullingMulti - 1)
		t_insert(full_dps.skills, { name = "Full Culling DPS", dps = full_dps.cullingDPS, count = 1 })
		full_dps.combinedDPS = full_dps.combinedDPS + full_dps.cullingDPS
	end
	return full_dps
end

local function calc_full_dps(build, calcs, override, base_env, cached_player_db, cached_enemy_db, cached_minion_db, preserve_base_env)
	local full_dps = {
		combinedDPS = 0, TotalDotDPS = 0, skills = {},
		poisonDPS = 0, causticGroundDPS = 0, impaleDPS = 0,
		igniteDPS = 0, burningGroundDPS = 0, bleedDPS = 0,
		corruptingBloodDPS = 0, decayDPS = 0, dotDPS = 0, cullingMulti = 0,
	}
	local sources = {}
	local active_list = base_env.player.activeSkillList or {}
	local groups_by_ws, ws_order = {}, {}
	local base_ws, total_skills = base_env.weaponSet, 0

	for i = 1, #active_list do
		local s = active_list[i]
		if s.socketGroup and s.socketGroup.includeInFullDPS then
			local ws = s.socketGroup.usingSkillSet or base_ws
			local bucket = groups_by_ws[ws]
			if not bucket then
				bucket = {}
				groups_by_ws[ws] = bucket
				ws_order[#ws_order + 1] = ws
			end
			bucket[#bucket + 1] = s
			total_skills = total_skills + 1
		end
	end
	if total_skills == 0 then return full_dps end

	if groups_by_ws[base_ws] and ws_order[1] ~= base_ws then
		for i = 2, #ws_order do
			if ws_order[i] == base_ws then
				table.remove(ws_order, i)
				t_insert(ws_order, 1, base_ws)
				break
			end
		end
	end

	local main_skill = base_env.player.mainSkill
	local base_main_reused = false

	for _, ws in ipairs(ws_order) do
		local bucket = groups_by_ws[ws]
		local set_env, set_dirty, set_override = nil, false, override
		if ws == base_ws then
			if main_skill and main_skill.socketGroup and main_skill.socketGroup.includeInFullDPS
				and (main_skill.socketGroup.usingSkillSet or base_ws) == base_ws
			then
				for bi = 1, #bucket do
					if bucket[bi] == main_skill then
						if bi > 1 then
							table.remove(bucket, bi)
							t_insert(bucket, 1, main_skill)
						end
						base_main_reused = true
						break
					end
				end
			end
			if not preserve_base_env then
				set_env = base_env
				set_dirty = true
			end
		elseif not preserve_base_env and base_env.weaponSetEnvs and base_env.weaponSetEnvs[ws] then
			set_env = base_env.weaponSetEnvs[ws]
			set_env.triggerSourceCache = base_env.triggerSourceCache
			set_override = copyTable(override, true)
			set_override.weaponSet = ws
			set_override.skipWeaponSetContexts = true
		end

		for bi = 1, #bucket do
			local source_skill = bucket[bi]
			if ws == base_ws and bi == 1 and base_main_reused then
				local count, enabled = calcs.getActiveSkillCount(main_skill)
				if enabled then
					merge_full_dps_pass(full_dps, sources, harvest_skill_pass(calcs, base_env, main_skill, count))
				end
			else
				if not set_env then
					local sk_override = copyTable(override, true)
					sk_override.weaponSet = ws
					sk_override.mainSocketGroup = isValueInArray(build.skillsTab.socketGroupList, source_skill.socketGroup)
					if not base_env.weaponSetEnvs then
						sk_override.skipWeaponSetContexts = true
					end
					set_env = calcs.initEnv(build, "CALCULATOR", sk_override, {
						cachedPlayerDB = cached_player_db,
						cachedEnemyDB = cached_enemy_db,
						cachedMinionDB = cached_minion_db,
					})
					set_env.triggerSourceCache = base_env.triggerSourceCache
					set_override = sk_override
					set_dirty = false
				elseif set_dirty then
					M.preserve_accelerated_item_mods(set_env)
					set_env = init_env_with_node_count_deltas(calcs, build, "CALCULATOR", set_override, {
						cachedPlayerDB = cached_player_db,
						cachedEnemyDB = cached_enemy_db,
						cachedMinionDB = cached_minion_db,
						env = set_env,
						accelerate = FULL_DPS_ACCELERATE,
					})
					set_env.triggerSourceCache = base_env.triggerSourceCache
					set_dirty = false
				end

				local active_skill = find_active_skill_in_env(set_env, source_skill) or source_skill
				local count, enabled = calcs.getActiveSkillCount(active_skill)
				if enabled then
					set_env.player.mainSkill = active_skill
					calcs.perform(set_env, true)
					set_dirty = true
					merge_full_dps_pass(full_dps, sources, harvest_skill_pass(calcs, set_env, active_skill, count))
				end
			end
		end
	end

	return finalize_full_dps(full_dps, sources)
end

function M.apply_full_dps(build, calcs, override, base_env, cached_player_db, cached_enemy_db, cached_minion_db, preserve_base_env)
	local output = base_env.player.output
	local full_dps = calc_full_dps(build, calcs, override, base_env, cached_player_db, cached_enemy_db, cached_minion_db, preserve_base_env)
	output.SkillDPS, output.FullDPS, output.FullDotDPS = full_dps.skills, full_dps.combinedDPS, full_dps.TotalDotDPS
end

return M
