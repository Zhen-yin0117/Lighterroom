--[[
Runs when the plug-in is disabled, reloaded or removed. Setting the flag
ends the bridge loop; its LrFunctionContext then closes and releases the socket.
]]

local Log = require "Log"
local State = require "State"

State.shutdown = true
Log.info("plug-in shutdown requested")
