--[[
Handles lightroom://dev.lighterroom.companion/<action>.
The desktop app opens /wake when Lightroom Classic is running but the plug-in
has not started (Lightroom Classic 15 sometimes skips init scripts at launch).
Opening the URL loads the plug-in; this then makes sure the bridge runs.
]]

local Log = require "Log"

return {
	URLHandler = function(url)
		local started = require("Bridge").start("url")
		if not started then
			Log.info("wake request: bridge already running")
		end
	end,
}
