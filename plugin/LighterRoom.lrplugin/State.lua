--[[
Shared mutable state for one plug-in load. Modules required by the same
plug-in share this table (require caches it). When the plug-in is reloaded,
ShutdownBridge sets `shutdown` on the old table so the old loop exits.
]]

local State = {
	shutdown = false,
	running = false,

	-- socket
	socketState = "rebinding", -- "listening" | "connected" | "rebinding"
	socketPort = nil,
	forceRebind = false,
	closingSocket = false,

	-- desktop companion
	desktopOnline = false,
	desktopVersion = nil,
	lastHeartbeatOk = nil, -- LrDate time
	heartbeatInFlight = false,
	heartbeatDue = true,

	-- diagnostics
	startedAt = nil,
	lastWakeGap = nil,

	-- command processing
	queue = {}, -- decoded envelopes waiting to run
	busy = false, -- a catalog task is running
	processed = {}, -- id -> cached ack payload (LRU, see Dispatcher)
	processedOrder = {},
	groups = {}, -- batch.group -> { newPaths = {...} }
	runningId = nil, -- id of the command being executed
	cancelled = {}, -- command id -> true: stop at the next chunk
	cancelledGroups = {}, -- batch.group -> true: skip its remaining slices
}

return State
