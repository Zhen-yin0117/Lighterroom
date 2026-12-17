--[[
Logging. Lines go to the Lightroom Classic plug-in log file
(macOS: ~/Documents/LrClassicLogs/LighterRoom.log) and to a small in-memory
ring that the status dialog and the diagnostics bundle (M5) can read.
]]

local LrLogger = import "LrLogger"

local logger = LrLogger("LighterRoom")
logger:enable("logfile")

local Log = {}

local RING_SIZE = 200
local ring = {}
local ringNext = 1

local function push(level, msg)
	ring[ringNext] = string.format("%s %s %s", os.date("%H:%M:%S"), level, msg)
	ringNext = ringNext % RING_SIZE + 1
end

local function format(fmt, ...)
	if select("#", ...) == 0 then
		return tostring(fmt)
	end
	local ok, s = pcall(string.format, fmt, ...)
	return ok and s or tostring(fmt)
end

function Log.info(fmt, ...)
	local msg = format(fmt, ...)
	push("INFO", msg)
	logger:info(msg)
end

function Log.warn(fmt, ...)
	local msg = format(fmt, ...)
	push("WARN", msg)
	logger:warn(msg)
end

function Log.error(fmt, ...)
	local msg = format(fmt, ...)
	push("ERROR", msg)
	logger:error(msg)
end

--- Most recent lines, oldest first.
function Log.recent(n)
	local out = {}
	for i = 0, RING_SIZE - 1 do
		local line = ring[(ringNext + i - 1) % RING_SIZE + 1]
		if line then
			out[#out + 1] = line
		end
	end
	if n and #out > n then
		local trimmed = {}
		for i = #out - n + 1, #out do
			trimmed[#trimmed + 1] = out[i]
		end
		return trimmed
	end
	return out
end

return Log
