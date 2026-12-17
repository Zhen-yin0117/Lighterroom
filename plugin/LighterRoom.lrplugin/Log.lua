--[[
Logging. Lines go to the Lightroom Classic plug-in log file
(macOS: ~/Documents/LrClassicLogs/LighterRoom.log) and to a small in-memory
ring that the status dialog and the diagnostics bundle (M5) can read.
]]

local LrLogger = import "LrLogger"
local LrPathUtils = import "LrPathUtils"

local logger = LrLogger("LighterRoom")
logger:enable("logfile")

local Log = {}

local RING_SIZE = 200
local ring = {}
local ringNext = 1

-- Also append to ~/.lighterroom/plugin.log: the LrLogger file location
-- differs between Lightroom Classic versions, and the desktop companion
-- collects this file for the diagnostics bundle (M5).
local MAX_FILE_BYTES = 1024 * 1024
local filePath = nil
pcall(function()
	local home = LrPathUtils.getStandardFilePath("home")
	if home and home ~= "" then
		filePath = LrPathUtils.child(LrPathUtils.child(home, ".lighterroom"), "plugin.log")
	end
end)

local function appendFile(line)
	if not filePath then
		return
	end
	local f = io.open(filePath, "a")
	if not f then
		return -- folder missing: the companion has never run
	end
	if f:seek("end") > MAX_FILE_BYTES then
		f:close()
		f = io.open(filePath, "w")
		if not f then
			return
		end
	end
	f:write(line, "\n")
	f:close()
end

local function push(level, msg)
	local line = string.format("%s %s %s", os.date("%Y-%m-%d %H:%M:%S"), level, msg)
	ring[ringNext] = line
	ringNext = ringNext % RING_SIZE + 1
	pcall(appendFile, line)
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
