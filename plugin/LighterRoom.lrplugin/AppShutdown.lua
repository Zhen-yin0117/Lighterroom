--[[
Runs when Lightroom Classic quits. Stops the bridge loop and lets
Lightroom continue quitting right away.
]]

local State = require "State"

return {
	LrShutdownFunction = function(doneFunction, _progressFunction)
		State.shutdown = true
		doneFunction()
	end,
}
