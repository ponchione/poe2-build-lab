local script_dir = (arg and arg[0] and arg[0]:match("^(.*[/\\])")) or ""
local pob2_common = dofile(script_dir .. "pob2_common.lua")

local M = {}

local t_concat, s_format, m_floor = table.concat, string.format, math.floor
local encode_string = pob2_common.encode_json_string

M.sorted_keys = pob2_common.sorted_keys
M.sorted_numeric_keys = pob2_common.sorted_numeric_keys

function M.write_json(val, out_file, object_mt, array_mt)
	local buf, n = {}, 0
	local function flush()
		if n > 0 then
			out_file:write(t_concat(buf, "", 1, n))
			n = 0
		end
	end
	local function push(s)
		n = n + 1
		buf[n] = s
		if n >= 8192 then flush() end
	end

	local function encode(v)
		local tv = type(v)
		if tv == "string" then
			push(encode_string(v))
		elseif tv == "number" then
			if v ~= v or v == math.huge or v == -math.huge then
				push("null")
			elseif m_floor(v) == v and v >= -9007199254740992 and v <= 9007199254740992 then
				push(s_format("%.0f", v))
			else
				push(s_format("%.14g", v))
			end
		elseif tv == "boolean" then
			push(v and "true" or "false")
		elseif tv == "table" then
			local mt = getmetatable(v)
			local is_arr = mt == array_mt
			if mt ~= array_mt and mt ~= object_mt then
				local len = #v
				if len > 0 then
					local cnt = 0
					for _ in pairs(v) do cnt = cnt + 1 end
					is_arr = (cnt == len)
				end
			end
			if is_arr then
				push("[")
				for i = 1, #v do
					if i > 1 then push(",") end
					encode(v[i])
				end
				push("]")
			else
				push("{")
				local first = true
				for k, elem in pairs(v) do
					if type(k) == "string" and elem ~= nil then
						if not first then push(",") end
						first = false
						push(encode_string(k))
						push(":")
						encode(elem)
					end
				end
				push("}")
			end
		else
			push("null")
		end
	end

	encode(val)
	flush()
end

function M.bootstrap_lean_pob2(stderr)
	pob2_common.bootstrap_pob2_env()
	dofile("Launch.lua")

	launch.devMode, launch.installedMode = false, false
	launch.versionNumber, launch.versionBranch, launch.versionPlatform = "?", "?", "?"
	local xml = require("xml")
	local local_man = xml.LoadXMLFile("manifest.xml") or xml.LoadXMLFile("../manifest.xml")
	if local_man and local_man[1] and local_man[1].elem == "PoBVersion" then
		for _, node in ipairs(local_man[1]) do
			if type(node) == "table" and node.elem == "Version" then
				launch.versionNumber = node.attrib.number
				launch.versionBranch = node.attrib.branch
				launch.versionPlatform = node.attrib.platform
			end
		end
		if not launch.versionBranch and not launch.versionPlatform then launch.devMode = true end
	end

	local orig_load_module = _G.LoadModule
	_G.LoadModule = function(file_name, ...)
		if file_name == "Data/Rares" then return {} end
		local r1, r2, r3, r4 = orig_load_module(file_name, ...)
		if file_name == "Classes/PassiveTree" then
			local pt = common and common.classes and common.classes["PassiveTree"]
			if type(pt) == "table" then pob2_common.patch_passive_tree_images(pt, false) end
		end
		return r1, r2, r3, r4
	end

	for _, mod_name in ipairs({
		"GameVersions", "Modules/Common", "Modules/CalcFormat", "Modules/Data",
		"Modules/ModTools", "Modules/ItemTools", "Modules/CalcTools", "Classes/Item", "Classes/PassiveTree",
	}) do
		LoadModule(mod_name)
	end

	local mod_cache = LoadModule("Data/ModCache")
	if type(mod_cache) == "table" then
		for k, v in pairs(mod_cache) do modLib.parseModCache[k] = v end
	end

	_G.main = {
		unicode = type(_G.utf8) == "table",
		defaultItemAffixQuality = 0.5, defaultItemQuality = 20,
		showAllItemAffixes = true, notSupportedModTooltips = true,
		notSupportedTooltipText = " ^8(Not supported in PoB yet)",
		disableDevAutoSave = true, saveNewModCache = false,
		tree = {}, uniqueDB = { list = {} }, rareDB = { list = {} },
	}

	data.jewelRadius, data.maxJewelRadius = {}, -1
	main.tree[latestTreeVersion] = new("PassiveTree"):PassiveTree(latestTreeVersion)
	data.setJewelRadiiGlobally(latestTreeVersion)

	pob2_common.check_startup_prompt(stderr, "dump_gamedata")
	pob2_common.disable_zlib("dump_gamedata.lua")
end

function M.is_finite_number(v)
	return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

function M.strip_pob_colors(s)
	if type(s) ~= "string" then return "" end
	if StripEscapes then return StripEscapes(s) end
	return (s:gsub("%^x%x%x%x%x%x%x", ""):gsub("%^%d", ""))
end

function M.sanitize_value(v, depth, seen, object_mt, array_mt)
	depth = depth or 0
	if depth > 10 then return nil end
	local tv = type(v)
	if tv == "nil" or tv == "boolean" or tv == "string" then return v
	elseif tv == "number" then return M.is_finite_number(v) and v or nil
	elseif tv ~= "table" then return nil end

	seen = seen or {}
	if seen[v] then return nil end
	seen[v] = true

	local max_idx, count, all_int_keys = 0, 0, true
	for k in pairs(v) do
		count = count + 1
		if type(k) == "number" and k >= 1 and m_floor(k) == k then
			if k > max_idx then max_idx = k end
		else
			all_int_keys = false
		end
	end

	local out
	if count == 0 then
		out = setmetatable({}, object_mt)
	elseif all_int_keys and max_idx == count then
		out = setmetatable({}, array_mt)
		for i = 1, count do
			local sv = M.sanitize_value(v[i], depth + 1, seen, object_mt, array_mt)
			if sv ~= nil then out[#out + 1] = sv end
		end
	else
		out = setmetatable({}, object_mt)
		for _, k in ipairs(pob2_common.sorted_keys(v)) do
			local sv = M.sanitize_value(v[k], depth + 1, seen, object_mt, array_mt)
			if sv ~= nil then out[tostring(k)] = sv end
		end
	end

	seen[v] = nil
	return out
end

return M
