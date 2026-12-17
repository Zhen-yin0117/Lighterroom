--[[
Background bridge (RFC-0001 §3.1). Started by InitBridge.lua at launch and,
because Lightroom Classic 15 does not always run init scripts at launch,
also by UrlHandler.lua when the desktop app opens
lightroom://dev.lighterroom.companion/wake, and by the export filter.

Command channel C: LrSocket.bind{ mode = "receive", port = 0 } receives NDJSON
commands from the desktop companion. The socket never writes.
Return channel R: heartbeats, acks and errors go out with LrHttp.post.

State machine:
  REBINDING --bind ok / onConnecting--> LISTENING --onConnected--> CONNECTED
  LISTENING --onError("timeout")--> socket:reconnect()   (normal idle timeout)
  CONNECTED --onClosed--> socket:reconnect()
  any other error, a detected system sleep, or 3 failed reconnects
    --> socket:close(), back off 0.5/1/2/4/8 s, bind a fresh socket

The whole bridge lives in one LrFunctionContext that stays open until the
plug-in shuts down, so the socket is released with it and never leaks.
]]

local LrApplication = import "LrApplication"
local LrDate = import "LrDate"
local LrFunctionContext = import "LrFunctionContext"
local LrLocalization = import "LrLocalization"
local LrPathUtils = import "LrPathUtils"
local LrSocket = import "LrSocket"
local LrTasks = import "LrTasks"

local Dispatcher = require "Dispatcher"
local Log = require "Log"
local Runtime = require "Runtime"
local State = require "State"

local TICK = 0.1 -- seconds; command latency is at most one tick
local HEARTBEAT_ONLINE = 5
local HEARTBEAT_OFFLINE = 15
local WAKE_GAP = 30 -- a tick gap this long means the system was asleep
local MAX_BACKOFF = 8

local PLUGIN_VERSION = "0.3.1"

local function catalogName()
	local ok, name = LrTasks.pcall(function()
		return LrPathUtils.leafName(LrApplication.activeCatalog():getPath())
	end)
	return ok and name or ""
end

local function heartbeatPayload()
	local versionTable = LrApplication.versionTable() or {}
	return {
		plugin_version = PLUGIN_VERSION,
		lrc_version = LrApplication.versionString(),
		sdk_version = versionTable.major,
		catalog_name = catalogName(),
		socket_port = State.socketPort,
		socket_state = State.socketState,
		platform = WIN_ENV and "win" or "mac",
		ui_language = LrLocalization.currentLanguage(),
		uptime_s = math.floor(LrDate.currentTime() - (State.startedAt or LrDate.currentTime())),
		last_wake_gap_s = State.lastWakeGap,
	}
end

local function sendHeartbeat()
	if State.heartbeatInFlight or not State.socketPort then
		return
	end
	State.heartbeatInFlight = true
	LrTasks.startAsyncTask(function()
		local ok, err = LrTasks.pcall(function()
			local status, body = Runtime.post("/v1/heartbeat", "heartbeat", heartbeatPayload(), nil, 3)
			local wasOnline = State.desktopOnline
			State.desktopOnline = (status == 200)
			if State.desktopOnline then
				State.lastHeartbeatOk = LrDate.currentTime()
				if type(body) == "table" then
					State.desktopVersion = body.desktop_version
					-- Fallback path: commands carried by the heartbeat response.
					if type(body.fallback_commands) == "table" then
						for _, env in ipairs(body.fallback_commands) do
							Dispatcher.enqueueEnvelope(env)
						end
					end
				end
				if not wasOnline then
					Log.info("desktop companion online (http %d)", status)
				end
			elseif wasOnline then
				Log.warn("desktop companion offline (status %s)", tostring(status))
			end
		end)
		if not ok then
			Log.error("heartbeat failed: %s", tostring(err))
			State.desktopOnline = false
		end
		State.heartbeatInFlight = false
	end)
end

local function runBridge(context)
	local socket = nil
	local reconnectFailures = 0
	local backoff = 0.5

	local function bindSocket()
		State.socketState = "rebinding"
		State.socketPort = nil
		State.closingSocket = false
		socket = LrSocket.bind({
			functionContext = context,
			plugin = _PLUGIN,
			port = 0,
			mode = "receive",
			onConnecting = function(_, port)
				-- Also fires after every idle-timeout reconnect with the same port.
				local changed = (State.socketPort ~= port)
				State.socketPort = port
				State.socketState = "listening"
				if changed then
					State.heartbeatDue = true -- tell the desktop the new port at once
					Log.info("command socket listening on 127.0.0.1:%s", tostring(port))
				end
			end,
			onConnected = function()
				State.socketState = "connected"
				reconnectFailures = 0
				backoff = 0.5
			end,
			onMessage = function(_, message)
				Dispatcher.enqueueLine(message)
			end,
			onClosed = function(s)
				if State.shutdown or State.closingSocket or State.forceRebind then
					return
				end
				State.socketState = "listening"
				local ok = LrTasks.pcall(s.reconnect, s)
				if not ok then
					reconnectFailures = reconnectFailures + 1
					if reconnectFailures >= 3 then
						State.forceRebind = true
					end
				end
			end,
			onError = function(s, err)
				if State.shutdown or State.closingSocket then
					return
				end
				if err == "timeout" then
					-- Normal: nobody connected within the socket's idle timeout.
					s:reconnect()
					return
				end
				Log.warn("command socket error: %s", tostring(err))
				State.forceRebind = true
			end,
		})
	end

	local function closeSocket()
		if socket then
			State.closingSocket = true
			LrTasks.pcall(socket.close, socket)
			socket = nil
		end
	end

	bindSocket()

	local lastTick = LrDate.currentTime()
	local nextHeartbeat = lastTick

	while not State.shutdown do
		LrTasks.sleep(TICK)
		local now = LrDate.currentTime()

		-- Sleep/wake detection: do not trust a socket that lived through a sleep.
		local gap = now - lastTick
		if gap > WAKE_GAP then
			State.lastWakeGap = math.floor(gap)
			Log.info("system wake detected (gap %d s), rebinding socket", State.lastWakeGap)
			State.forceRebind = true
			State.heartbeatDue = true
		end
		lastTick = now

		if State.forceRebind then
			closeSocket()
			LrTasks.sleep(backoff)
			backoff = math.min(backoff * 2, MAX_BACKOFF)
			State.forceRebind = false
			reconnectFailures = 0
			local ok, err = LrTasks.pcall(bindSocket)
			if not ok then
				Log.error("socket bind failed: %s", tostring(err))
				State.forceRebind = true
			end
		end

		Dispatcher.pump()

		if State.heartbeatDue or now >= nextHeartbeat then
			State.heartbeatDue = false
			sendHeartbeat()
			nextHeartbeat = now + (State.desktopOnline and HEARTBEAT_ONLINE or HEARTBEAT_OFFLINE)
		end
	end

	closeSocket()
	State.running = false
	Log.info("bridge stopped")
end

-------------------------------------------------------------------------------

local Bridge = {}

--- Starts the bridge unless it is already running. Safe to call often.
function Bridge.start(reason)
	if State.running then
		return false
	end
	State.running = true
	State.shutdown = false
	State.startedAt = LrDate.currentTime()
	Log.info(
		"LighterRoom %s starting in Lightroom Classic %s (%s)",
		PLUGIN_VERSION,
		LrApplication.versionString(),
		reason or "init"
	)
	LrTasks.startAsyncTask(function()
		LrFunctionContext.callWithContext("LighterRoomBridge", function(context)
			local ok, err = LrTasks.pcall(runBridge, context)
			if not ok then
				Log.error("bridge crashed: %s", tostring(err))
				State.running = false
			end
		end)
	end)
	return true
end

return Bridge
