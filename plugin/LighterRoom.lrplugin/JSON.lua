--[[
Minimal JSON encoder/decoder for Lua 5.1 (Lightroom Classic).
Part of LighterRoom, MIT License.

  JSON.encode(value) -> string
  JSON.decode(string) -> value          (raises on malformed input)
  JSON.array(t)       -> t marked as an array (so {} encodes as [])

Decoding: JSON null becomes nil (keys with null are absent).
Encoding: a table is an array if it is marked with JSON.array, or if it is
non-empty and its keys are exactly 1..n. An unmarked empty table encodes as {}.
]]

local JSON = {}

local array_mt = { __jsontype = "array" }

function JSON.array(t)
	return setmetatable(t or {}, array_mt)
end

-------------------------------------------------------------------------------
-- Encode
-------------------------------------------------------------------------------

local escape_map = {
	['"'] = '\\"',
	["\\"] = "\\\\",
	["\b"] = "\\b",
	["\f"] = "\\f",
	["\n"] = "\\n",
	["\r"] = "\\r",
	["\t"] = "\\t",
}

local function escape_char(c)
	return escape_map[c] or string.format("\\u%04x", c:byte())
end

local function encode_string(s)
	local escaped = s:gsub('[%c"\\]', escape_char)
	return '"' .. escaped .. '"'
end

local function is_array(t)
	if getmetatable(t) == array_mt then
		return true
	end
	local n = 0
	for _ in pairs(t) do
		n = n + 1
	end
	if n == 0 then
		return false
	end
	for i = 1, n do
		if t[i] == nil then
			return false
		end
	end
	return true
end

local encode_value

local function encode_table(t, stack)
	if stack[t] then
		error("JSON.encode: circular reference")
	end
	stack[t] = true
	local parts = {}
	if is_array(t) then
		for i = 1, #t do
			parts[#parts + 1] = encode_value(t[i], stack)
		end
		stack[t] = nil
		return "[" .. table.concat(parts, ",") .. "]"
	end
	local keys = {}
	for k in pairs(t) do
		if type(k) ~= "string" then
			error("JSON.encode: object keys must be strings, got " .. type(k))
		end
		keys[#keys + 1] = k
	end
	table.sort(keys)
	for _, k in ipairs(keys) do
		parts[#parts + 1] = encode_string(k) .. ":" .. encode_value(t[k], stack)
	end
	stack[t] = nil
	return "{" .. table.concat(parts, ",") .. "}"
end

local function encode_number(n)
	if n ~= n or n == math.huge or n == -math.huge then
		error("JSON.encode: cannot encode NaN or infinity")
	end
	if math.floor(n) == n and math.abs(n) < 2 ^ 53 then
		return string.format("%d", n)
	end
	return string.format("%.17g", n)
end

encode_value = function(v, stack)
	local tv = type(v)
	if tv == "nil" then
		return "null"
	elseif tv == "boolean" then
		return v and "true" or "false"
	elseif tv == "number" then
		return encode_number(v)
	elseif tv == "string" then
		return encode_string(v)
	elseif tv == "table" then
		return encode_table(v, stack)
	end
	error("JSON.encode: unsupported type " .. tv)
end

function JSON.encode(v)
	return encode_value(v, {})
end

-------------------------------------------------------------------------------
-- Decode
-------------------------------------------------------------------------------

local function codepoint_to_utf8(n)
	local floor = math.floor
	if n < 0x80 then
		return string.char(n)
	elseif n < 0x800 then
		return string.char(0xC0 + floor(n / 0x40), 0x80 + n % 0x40)
	elseif n < 0x10000 then
		return string.char(0xE0 + floor(n / 0x1000), 0x80 + floor(n / 0x40) % 0x40, 0x80 + n % 0x40)
	end
	return string.char(
		0xF0 + floor(n / 0x40000),
		0x80 + floor(n / 0x1000) % 0x40,
		0x80 + floor(n / 0x40) % 0x40,
		0x80 + n % 0x40
	)
end

local function decode_error(str, pos, msg)
	error(string.format("JSON.decode: %s at position %d", msg, pos), 0)
end

local function skip_ws(str, pos)
	local _, e = str:find("^[ \t\r\n]*", pos)
	return e + 1
end

local decode_value

local function decode_string(str, pos)
	-- pos points at the opening quote
	local buf = {}
	local i = pos + 1
	while true do
		local c = str:sub(i, i)
		if c == "" then
			decode_error(str, i, "unterminated string")
		elseif c == '"' then
			return table.concat(buf), i + 1
		elseif c == "\\" then
			local e = str:sub(i + 1, i + 1)
			if e == "u" then
				local hex = str:sub(i + 2, i + 5)
				if not hex:find("^%x%x%x%x$") then
					decode_error(str, i, "invalid unicode escape")
				end
				local cp = tonumber(hex, 16)
				i = i + 6
				if cp >= 0xD800 and cp <= 0xDBFF then
					local lo = str:match("^\\u(%x%x%x%x)", i)
					local lo_cp = lo and tonumber(lo, 16)
					if not lo_cp or lo_cp < 0xDC00 or lo_cp > 0xDFFF then
						decode_error(str, i, "invalid surrogate pair")
					end
					cp = 0x10000 + (cp - 0xD800) * 0x400 + (lo_cp - 0xDC00)
					i = i + 6
				end
				buf[#buf + 1] = codepoint_to_utf8(cp)
			else
				local map = { ['"'] = '"', ["\\"] = "\\", ["/"] = "/", b = "\b", f = "\f", n = "\n", r = "\r", t = "\t" }
				local r = map[e]
				if not r then
					decode_error(str, i, "invalid escape")
				end
				buf[#buf + 1] = r
				i = i + 2
			end
		elseif c:byte() < 0x20 then
			decode_error(str, i, "control character in string")
		else
			-- copy a run of plain characters at once
			local s, e = str:find('^[^"\\%c]+', i)
			if s then
				buf[#buf + 1] = str:sub(s, e)
				i = e + 1
			else
				buf[#buf + 1] = c
				i = i + 1
			end
		end
	end
end

local function decode_number(str, pos)
	local num = str:match("^-?%d+%.?%d*[eE]?[-+]?%d*", pos)
	if not num or num == "" or num == "-" then
		decode_error(str, pos, "invalid number")
	end
	local n = tonumber(num)
	if not n then
		decode_error(str, pos, "invalid number")
	end
	return n, pos + #num
end

local function decode_array(str, pos)
	local result = JSON.array({})
	local n = 0
	pos = skip_ws(str, pos + 1)
	if str:sub(pos, pos) == "]" then
		return result, pos + 1
	end
	while true do
		local v
		v, pos = decode_value(str, pos)
		n = n + 1
		result[n] = v
		pos = skip_ws(str, pos)
		local c = str:sub(pos, pos)
		if c == "]" then
			return result, pos + 1
		elseif c ~= "," then
			decode_error(str, pos, "expected ',' or ']'")
		end
		pos = skip_ws(str, pos + 1)
	end
end

local function decode_object(str, pos)
	local result = {}
	pos = skip_ws(str, pos + 1)
	if str:sub(pos, pos) == "}" then
		return result, pos + 1
	end
	while true do
		if str:sub(pos, pos) ~= '"' then
			decode_error(str, pos, "expected string key")
		end
		local k
		k, pos = decode_string(str, pos)
		pos = skip_ws(str, pos)
		if str:sub(pos, pos) ~= ":" then
			decode_error(str, pos, "expected ':'")
		end
		local v
		v, pos = decode_value(str, skip_ws(str, pos + 1))
		result[k] = v
		pos = skip_ws(str, pos)
		local c = str:sub(pos, pos)
		if c == "}" then
			return result, pos + 1
		elseif c ~= "," then
			decode_error(str, pos, "expected ',' or '}'")
		end
		pos = skip_ws(str, pos + 1)
	end
end

decode_value = function(str, pos)
	pos = skip_ws(str, pos)
	local c = str:sub(pos, pos)
	if c == "{" then
		return decode_object(str, pos)
	elseif c == "[" then
		return decode_array(str, pos)
	elseif c == '"' then
		return decode_string(str, pos)
	elseif c == "-" or c:find("%d") then
		return decode_number(str, pos)
	elseif str:sub(pos, pos + 3) == "true" then
		return true, pos + 4
	elseif str:sub(pos, pos + 4) == "false" then
		return false, pos + 5
	elseif str:sub(pos, pos + 3) == "null" then
		return nil, pos + 4
	end
	decode_error(str, pos, "unexpected character '" .. c .. "'")
end

function JSON.decode(str)
	if type(str) ~= "string" then
		error("JSON.decode: expected string, got " .. type(str), 0)
	end
	local v, pos = decode_value(str, 1)
	pos = skip_ws(str, pos)
	if pos <= #str then
		decode_error(str, pos, "trailing garbage")
	end
	return v
end

return JSON
