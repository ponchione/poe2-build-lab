if _G.__pob2_common then return _G.__pob2_common end
local M = {}

local s_find, s_gsub, s_byte, s_format, t_concat =
	string.find, string.gsub, string.byte, string.format, table.concat

M.OBJECT_MT = { __jsontype = "object" }
M.ARRAY_MT = { __jsontype = "array" }

local JSON_ESCAPE_MAP = {
	['"'] = '\\"',
	['\\'] = '\\\\',
	['\b'] = '\\b',
	['\f'] = '\\f',
	['\n'] = '\\n',
	['\r'] = '\\r',
	['\t'] = '\\t',
}

M.ITEM_MOD_LINE_LISTS = {
	"buffModLines",
	"enchantModLines",
	"runeModLines",
	"classRequirementModLines",
	"implicitModLines",
	"explicitModLines",
}

function M.json_object(t)
	return setmetatable(t or {}, M.OBJECT_MT)
end

function M.json_array(t)
	return setmetatable(t or {}, M.ARRAY_MT)
end

local function escape_json_char(c)
	return JSON_ESCAPE_MAP[c] or s_format("\\u%04x", s_byte(c))
end

function M.encode_json_string(s)
	if not s_find(s, '[%z\1-\31"\\\127]') then return '"' .. s .. '"' end
	return '"' .. s_gsub(s, '[%z\1-\31"\\\127]', escape_json_char) .. '"'
end

local function compare_keys(a, b)
	return type(a) == type(b) and (a < b) or (tostring(a) < tostring(b))
end

function M.sorted_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then return keys end
	for k in pairs(tbl) do keys[#keys + 1] = k end
	table.sort(keys, compare_keys)
	return keys
end

function M.sorted_numeric_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then return keys end
	for k in pairs(tbl) do
		if type(k) == "number" then keys[#keys + 1] = k end
	end
	table.sort(keys)
	return keys
end

function M.pob2_version_string()
	local num = (launch and launch.versionNumber) or "?"
	local branch = launch and launch.versionBranch
	return (branch and branch ~= "") and (tostring(num) .. " " .. tostring(branch)) or tostring(num)
end

function M.install_stderr_print(stderr, flush_each)
	stderr:setvbuf("line")
	_G.print = function(...)
		local n = select("#", ...)
		if n == 0 then
			stderr:write("\n")
		elseif n == 1 then
			stderr:write(tostring((...)), "\n")
		else
			local parts = {}
			for i = 1, n do parts[i] = tostring((select(i, ...))) end
			stderr:write(t_concat(parts, "\t"), "\n")
		end
		if flush_each then stderr:flush() end
	end
end

function M.bootstrap_pob2_env()
	if not package.path:find("^%./%?%.lua") then
		package.path = "./?.lua;" .. package.path
	end
	dofile("_SimpleGraphic.def.lua")
	function _G.GetVirtualScreenSize() return 1920, 1080 end
	_G.__callbackTable__ = {}
	function _G.runCallback(name, ...)
		if __callbackTable__[name] then
			return __callbackTable__[name](...)
		elseif __mainObject__ and __mainObject__[name] then
			return __mainObject__[name](__mainObject__, ...)
		end
	end
	local orig_require = require
	function _G.require(name)
		if name == "lcurl.safe" then return nil end
		return orig_require(name)
	end
end

function M.check_startup_prompt(stderr, tag)
	if __mainObject__ and __mainObject__.promptMsg then
		stderr:write("[", tag, "] PoB2 startup promptMsg: ", tostring(__mainObject__.promptMsg), "\n")
		stderr:flush()
		os.exit(2)
	end
end

function M.disable_zlib(tag)
	_G.Inflate = function() error("Inflate is disabled in " .. tag, 2) end
	_G.Deflate = function() error("Deflate is disabled in " .. tag, 2) end
end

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

function M.patch_passive_tree_images(pt, empty_connector_table)
	local dummy = make_dummy_image_handle()
	pt.LoadImage = function(_, _, data_tbl)
		if type(data_tbl) == "table" then
			data_tbl.handle, data_tbl.width, data_tbl.height = dummy, 1, 1
		end
		return dummy
	end
	pt.BuildConnector = empty_connector_table and function() return {} end or function() return nil end
end

function M.collect_unique_effects(effect_list, primary, require_stat_sets)
	local effects, seen = {}, {}
	local function add(eff)
		if type(eff) == "table" and (not require_stat_sets or eff.statSets) then
			local key = eff.id or eff
			if not seen[key] then
				seen[key] = true
				effects[#effects + 1] = eff
			end
		end
	end
	if type(effect_list) == "table" then
		for _, eff in ipairs(effect_list) do add(eff) end
	end
	add(primary)
	return effects
end

function M.iter_node_mod_lines(node, cb)
	if not (node and node.sd and node.mods) then return false end
	local n = #node.sd
	for i = 1, n do
		local m = node.mods[i]
		if m and m.isVariantName then break end
		if m and not m.combined then
			local parts = { tostring(node.sd[i]) }
			local j = i + 1
			while j <= n and node.mods[j] and node.mods[j].combined do
				parts[#parts + 1] = tostring(node.sd[j])
				j = j + 1
			end
			cb(t_concat(parts, " "), m)
		end
	end
	return true
end

_G.__pob2_common = M
return M
