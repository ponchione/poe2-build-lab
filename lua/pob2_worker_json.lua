local M = {}

local OBJECT_MT = { __jsontype = "object" }
local ARRAY_MT = { __jsontype = "array" }
local RAW_JSON_MT = {}

local s_find, s_gsub, s_byte, s_format, t_concat, m_huge =
	string.find, string.gsub, string.byte, string.format, table.concat, math.huge

local JSON_ESCAPE_MAP = {
	['"'] = '\\"',
	['\\'] = '\\\\',
	['\b'] = '\\b',
	['\f'] = '\\f',
	['\n'] = '\\n',
	['\r'] = '\\r',
	['\t'] = '\\t',
}

local function json_escape_char(c)
	return JSON_ESCAPE_MAP[c] or s_format("\\u%04x", s_byte(c))
end

function M.json_object(t)
	return setmetatable(t or {}, OBJECT_MT)
end

function M.json_array(t)
	return setmetatable(t or {}, ARRAY_MT)
end

function M.json_raw(s)
	return setmetatable({ s }, RAW_JSON_MT)
end

function M.encode_json_string(s)
	if not s_find(s, '[%z\1-\31"\\\127]') then return '"' .. s .. '"' end
	return '"' .. s_gsub(s, '[%z\1-\31"\\\127]', json_escape_char) .. '"'
end

local JSON_KEY_COLON_CACHE = {}
local JSON_COMMA_KEY_COLON_CACHE = {}
local JSON_KEY_CACHE_SIZE = 0

function M.get_json_key_colon(k, with_comma)
	local cache = with_comma and JSON_COMMA_KEY_COLON_CACHE or JSON_KEY_COLON_CACHE
	local cached = cache[k]
	if cached then return cached end
	local base = M.encode_json_string(k) .. ":"
	local comma_base = "," .. base
	if JSON_KEY_CACHE_SIZE < 4096 then
		JSON_KEY_COLON_CACHE[k] = base
		JSON_COMMA_KEY_COLON_CACHE[k] = comma_base
		JSON_KEY_CACHE_SIZE = JSON_KEY_CACHE_SIZE + 1
	end
	return with_comma and comma_base or base
end

local encode_json_value
encode_json_value = function(v, buf, idx)
	local vt = type(v)
	if vt == "string" then
		buf[idx + 1] = M.encode_json_string(v); return idx + 1
	elseif vt == "number" then
		buf[idx + 1] = (v ~= v or v >= m_huge or v <= -m_huge) and "null" or tostring(v); return idx + 1
	elseif vt == "boolean" then
		buf[idx + 1] = v and "true" or "false"; return idx + 1
	elseif vt == "nil" then
		buf[idx + 1] = "null"; return idx + 1
	elseif vt ~= "table" then
		error("fast_json_encode unsupported type: " .. vt, 2)
	end
	local mt = getmetatable(v)
	if mt == RAW_JSON_MT then
		buf[idx + 1] = v[1]; return idx + 1
	end
	local jtype = mt and mt.__jsontype
	local is_array = (jtype == "array")
	if jtype == nil then
		local n = #v
		if n > 0 then
			is_array = true
			local count = 0
			for k in pairs(v) do
				count = count + 1
				if type(k) ~= "number" or k < 1 or k > n or k % 1 ~= 0 then is_array = false; break end
			end
			if count ~= n then is_array = false end
		end
	end
	if is_array then
		idx = idx + 1; buf[idx] = "["
		for i = 1, #v do
			if i > 1 then idx = idx + 1; buf[idx] = "," end
			idx = encode_json_value(v[i], buf, idx)
		end
		idx = idx + 1; buf[idx] = "]"; return idx
	end
	idx = idx + 1; buf[idx] = "{"
	local first = true
	for k, val in pairs(v) do
		local kt = type(k)
		if (kt == "string" or kt == "number") and val ~= nil then
			local ks = kt == "string" and k or tostring(k)
			buf[idx + 1] = M.get_json_key_colon(ks, not first)
			first = false
			idx = encode_json_value(val, buf, idx + 1)
		end
	end
	idx = idx + 1; buf[idx] = "}"; return idx
end

local JSON_ENCODE_BUF = {}
function M.fast_json_encode(val)
	local end_idx = encode_json_value(val, JSON_ENCODE_BUF, 0)
	local out = t_concat(JSON_ENCODE_BUF, "", 1, end_idx)
	if end_idx > 2048 then
		for i = end_idx, 2049, -1 do JSON_ENCODE_BUF[i] = nil end
	end
	return out
end

local SCALAR_OUT_BUF = { "{" }
local SCALAR_NF_BUF = { "{" }

local function encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
	local vt = type(v)
	if vt == "number" then
		if v ~= v then
			nf_buf[nf_idx + 1] = M.get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"nan"'
			return out_idx, nf_idx + 2
		elseif v >= m_huge then
			nf_buf[nf_idx + 1] = M.get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"inf"'
			return out_idx, nf_idx + 2
		elseif v <= -m_huge then
			nf_buf[nf_idx + 1] = M.get_json_key_colon(k, nf_idx > 1)
			nf_buf[nf_idx + 2] = '"-inf"'
			return out_idx, nf_idx + 2
		else
			out_buf[out_idx + 1] = M.get_json_key_colon(k, out_idx > 1)
			out_buf[out_idx + 2] = tostring(v)
			return out_idx + 2, nf_idx
		end
	elseif vt == "boolean" then
		out_buf[out_idx + 1] = M.get_json_key_colon(k, out_idx > 1)
		out_buf[out_idx + 2] = v and "true" or "false"
		return out_idx + 2, nf_idx
	elseif vt == "string" then
		out_buf[out_idx + 1] = M.get_json_key_colon(k, out_idx > 1)
		out_buf[out_idx + 2] = M.encode_json_string(v)
		return out_idx + 2, nf_idx
	end
	return out_idx, nf_idx
end

function M.encode_scalar_map_pair(tbl, filter_keys)
	if type(tbl) ~= "table" then return M.json_raw("{}"), M.json_raw("{}") end
	local out_buf, out_idx, nf_buf, nf_idx = SCALAR_OUT_BUF, 1, SCALAR_NF_BUF, 1
	if filter_keys then
		local prefixes, subs = filter_keys.prefixes, filter_keys.subs
		for i = 1, #filter_keys do
			local k = filter_keys[i]
			local v = tbl[k]
			if v == nil then
				local prefix = prefixes[i]
				if prefix and type(tbl[prefix]) == "table" then v = tbl[prefix][subs[i]] end
			end
			if v ~= nil then
				out_idx, nf_idx = encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
			end
		end
	else
		for k, v in pairs(tbl) do
			if type(k) == "string" then
				out_idx, nf_idx = encode_scalar_entry(k, v, out_buf, out_idx, nf_buf, nf_idx)
			end
		end
	end
	out_buf[out_idx + 1] = "}"
	nf_buf[nf_idx + 1] = "}"
	return M.json_raw(t_concat(out_buf, "", 1, out_idx + 1)), M.json_raw(t_concat(nf_buf, "", 1, nf_idx + 1))
end

function M.normalize_output_keys(raw_keys)
	if type(raw_keys) ~= "table" then return nil end
	local seen, out, prefixes, subs = {}, {}, {}, {}
	for i = 1, #raw_keys do
		local k = raw_keys[i]
		if type(k) == "string" and not seen[k] then
			seen[k] = true
			local idx = #out + 1
			out[idx] = k
			local prefix, sub = k:match("^(MainHand|OffHand)%.(.+)$")
			if prefix then
				prefixes[idx] = prefix
				subs[idx] = sub
			end
		end
	end
	out.prefixes = prefixes
	out.subs = subs
	return out
end

return M
