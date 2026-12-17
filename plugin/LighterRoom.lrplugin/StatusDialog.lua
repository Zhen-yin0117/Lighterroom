--[[
Library > Plug-in Extras > LighterRoom Status…
Shows the bridge state, for testing and support.
]]

local LrDate = import "LrDate"
local LrDialogs = import "LrDialogs"

local Log = require "Log"
local State = require "State"

local function ago(t)
	if not t then
		return LOC "$$$/LighterRoom/Status/Never=never"
	end
	return LOC("$$$/LighterRoom/Status/SecondsAgo=^1 s ago", math.floor(LrDate.currentTime() - t))
end

local lines = {
	LOC("$$$/LighterRoom/Status/Bridge=Bridge running: ^1", tostring(State.running)),
	LOC("$$$/LighterRoom/Status/Socket=Command socket: ^1 (port ^2)", State.socketState, tostring(State.socketPort or "-")),
	LOC("$$$/LighterRoom/Status/Desktop=Desktop companion: ^1 ^2", State.desktopOnline and LOC "$$$/LighterRoom/Status/Online=online" or LOC "$$$/LighterRoom/Status/Offline=offline", State.desktopVersion or ""),
	LOC("$$$/LighterRoom/Status/Heartbeat=Last heartbeat: ^1", ago(State.lastHeartbeatOk)),
	LOC("$$$/LighterRoom/Status/Queue=Queued commands: ^1", tostring(#State.queue)),
	"",
	LOC "$$$/LighterRoom/Status/RecentLog=Recent log:",
}
for _, l in ipairs(Log.recent(12)) do
	lines[#lines + 1] = l
end

LrDialogs.message(LOC "$$$/LighterRoom/Status/Title=LighterRoom Status", table.concat(lines, "\n"), "info")
