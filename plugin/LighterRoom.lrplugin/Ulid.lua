--[[
ULID generator (Crockford base32, 26 chars) without bit operations,
since Lua 5.1 has none. 48-bit millisecond timestamp + 80 random bits.
]]

local LrDate = import "LrDate"

local ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
local COCOA_TO_UNIX = 978307200 -- seconds between 1970-01-01 and 2001-01-01

local seeded = false

local Ulid = {}

--- Unix time in milliseconds.
function Ulid.nowMs()
	return math.floor((LrDate.currentTime() + COCOA_TO_UNIX) * 1000)
end

function Ulid.new()
	if not seeded then
		math.randomseed(Ulid.nowMs() % 2147483647)
		seeded = true
	end
	local chars = {}
	local t = Ulid.nowMs()
	for i = 10, 1, -1 do
		local d = t % 32
		chars[i] = ALPHABET:sub(d + 1, d + 1)
		t = math.floor(t / 32)
	end
	for i = 11, 26 do
		local d = math.random(0, 31)
		chars[i] = ALPHABET:sub(d + 1, d + 1)
	end
	return table.concat(chars)
end

return Ulid
