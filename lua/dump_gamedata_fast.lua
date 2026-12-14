local M = {}

local t_concat = table.concat
local s_format = string.format
local s_byte = string.byte
local m_floor = math.floor

local ESCAPE_MAP = {
	['"'] = '\\"',
	['\\'] = '\\\\',
	['\b'] = '\\b',
	['\f'] = '\\f',
	['\n'] = '\\n',
	['\r'] = '\\r',
	['\t'] = '\\t',
}

local function escape_char(c)
	local mapped = ESCAPE_MAP[c]
	if mapped then
		return mapped
	end
	return s_format("\\u%04x", s_byte(c))
end

local function encode_string(s)
	return '"' .. s:gsub('[%z\1-\31"\\]', escape_char) .. '"'
end

function M.write_json(val, out_file, object_mt, array_mt)
	local buf = {}
	local n = 0

	local function flush()
		if n > 0 then
			out_file:write(t_concat(buf, "", 1, n))
			n = 0
		end
	end

	local function push(s)
		n = n + 1
		buf[n] = s
		if n >= 8192 then
			flush()
		end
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
		elseif tv == "nil" then
			push("null")
		elseif tv == "table" then
			local mt = getmetatable(v)
			local is_arr = false
			if mt == array_mt then
				is_arr = true
			elseif mt == object_mt then
				is_arr = false
			else
				local len = #v
				if len > 0 then
					local cnt = 0
					for _ in pairs(v) do
						cnt = cnt + 1
					end
					is_arr = (cnt == len)
				end
			end

			if is_arr then
				push("[")
				local len = #v
				for i = 1, len do
					if i > 1 then
						push(",")
					end
					encode(v[i])
				end
				push("]")
			else
				push("{")
				local first = true
				for k, elem in pairs(v) do
					if type(k) == "string" and elem ~= nil then
						if not first then
							push(",")
						end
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
	if not package.path:find("^%./%?%.lua") then
		package.path = "./?.lua;" .. package.path
	end
	dofile("_SimpleGraphic.def.lua")

	function _G.GetVirtualScreenSize()
		return 1920, 1080
	end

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
		if name == "lcurl.safe" then
			return nil
		end
		return orig_require(name)
	end

	dofile("Launch.lua")

	launch.devMode = false
	launch.installedMode = false
	launch.versionNumber = "?"
	launch.versionBranch = "?"
	launch.versionPlatform = "?"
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
		if not launch.versionBranch and not launch.versionPlatform then
			launch.devMode = true
		end
	end

	local dummy_img = {
		Load = function() return false end,
		Unload = function() end,
		IsValid = function() return false end,
		IsLoading = function() return false end,
		SetLoadingPriority = function() end,
		ImageSize = function() return 1, 1 end,
	}
	local orig_load_module = _G.LoadModule
	_G.LoadModule = function(file_name, ...)
		if file_name == "Data/Rares" then
			return {}
		end
		local r1, r2, r3, r4 = orig_load_module(file_name, ...)
		if file_name == "Classes/PassiveTree" then
			local pt = common and common.classes and common.classes["PassiveTree"]
			if type(pt) == "table" then
				pt.LoadImage = function(_, _, data_tbl)
					if type(data_tbl) == "table" then
						data_tbl.handle = dummy_img
						data_tbl.width = 1
						data_tbl.height = 1
					end
					return dummy_img
				end
				pt.BuildConnector = function()
					return nil
				end
			end
		end
		return r1, r2, r3, r4
	end

	LoadModule("GameVersions")
	LoadModule("Modules/Common")
	LoadModule("Modules/CalcFormat")
	LoadModule("Modules/Data")
	LoadModule("Modules/ModTools")
	LoadModule("Modules/ItemTools")
	LoadModule("Modules/CalcTools")
	LoadModule("Classes/Item")
	LoadModule("Classes/PassiveTree")

	local mod_cache = LoadModule("Data/ModCache")
	if type(mod_cache) == "table" then
		for k, v in pairs(mod_cache) do
			modLib.parseModCache[k] = v
		end
	end

	_G.main = {
		unicode = type(_G.utf8) == "table",
		defaultItemAffixQuality = 0.5,
		defaultItemQuality = 20,
		showAllItemAffixes = true,
		notSupportedModTooltips = true,
		notSupportedTooltipText = " ^8(Not supported in PoB yet)",
		disableDevAutoSave = true,
		saveNewModCache = false,
		tree = {},
		uniqueDB = { list = {} },
		rareDB = { list = {} },
	}

	data.jewelRadius = {}
	data.maxJewelRadius = -1
	main.tree[latestTreeVersion] = new("PassiveTree"):PassiveTree(latestTreeVersion)
	data.setJewelRadiiGlobally(latestTreeVersion)

	if __mainObject__ and __mainObject__.promptMsg then
		stderr:write("[dump_gamedata] PoB2 startup promptMsg: ", tostring(__mainObject__.promptMsg), "\n")
		stderr:flush()
		os.exit(2)
	end

	_G.Inflate = function()
		error("Inflate is disabled in dump_gamedata.lua", 2)
	end
	_G.Deflate = function()
		error("Deflate is disabled in dump_gamedata.lua", 2)
	end
end

function M.is_finite_number(v)
	return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

function M.sorted_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then
		return keys
	end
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

function M.sorted_numeric_keys(tbl)
	local keys = {}
	if type(tbl) ~= "table" then
		return keys
	end
	for k in pairs(tbl) do
		if type(k) == "number" then
			keys[#keys + 1] = k
		end
	end
	table.sort(keys)
	return keys
end

function M.strip_pob_colors(s)
	if type(s) ~= "string" then
		return ""
	end
	if StripEscapes then
		return StripEscapes(s)
	end
	return (s:gsub("%^x%x%x%x%x%x%x", ""):gsub("%^%d", ""))
end

function M.sanitize_value(v, depth, seen, object_mt, array_mt)
	depth = depth or 0
	if depth > 10 then
		return nil
	end
	local tv = type(v)
	if tv == "nil" or tv == "boolean" or tv == "string" then
		return v
	elseif tv == "number" then
		if M.is_finite_number(v) then
			return v
		end
		return nil
	elseif tv ~= "table" then
		return nil
	end

	seen = seen or {}
	if seen[v] then
		return nil
	end
	seen[v] = true

	local max_idx = 0
	local count = 0
	local all_int_keys = true
	for k in pairs(v) do
		count = count + 1
		if type(k) == "number" and k >= 1 and m_floor(k) == k then
			if k > max_idx then
				max_idx = k
			end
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
			if sv ~= nil then
				out[#out + 1] = sv
			end
		end
	else
		out = setmetatable({}, object_mt)
		for _, k in ipairs(M.sorted_keys(v)) do
			local sv = M.sanitize_value(v[k], depth + 1, seen, object_mt, array_mt)
			if sv ~= nil then
				out[tostring(k)] = sv
			end
		end
	end

	seen[v] = nil
	return out
end

return M
