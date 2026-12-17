--[[
Command intake and execution (RFC-0001 §2, §3.1 point 3).

enqueueLine() runs inside the LrSocket onMessage callback and only decodes,
authenticates and queues. pump() is called from the bridge loop and runs at
most one catalog task at a time, so two withWriteAccessDo calls never wait
on each other.
]]

local LrTasks = import "LrTasks"

local CatalogActions = require "CatalogActions"
local JSON = require "JSON"
local Log = require "Log"
local Runtime = require "Runtime"
local State = require "State"

local Dispatcher = {}

local PROCESSED_LIMIT = 128
local MAX_QUEUE = 64

local function remember(id, ackPayload)
	if State.processed[id] == nil then
		State.processedOrder[#State.processedOrder + 1] = id
		if #State.processedOrder > PROCESSED_LIMIT then
			local oldest = table.remove(State.processedOrder, 1)
			State.processed[oldest] = nil
		end
	end
	State.processed[id] = ackPayload
end

local function sendAck(replyTo, payload)
	local status = Runtime.post("/v1/ack", "ack", payload, replyTo, 5)
	if status ~= 200 then
		Log.warn("ack for %s not delivered (status %s)", replyTo, tostring(status))
	end
end

local function sendError(replyTo, code, message, retryable)
	local status = Runtime.post("/v1/error", "error", {
		code = code,
		message = message or code,
		retryable = retryable == true,
	}, replyTo, 5)
	if status ~= 200 then
		Log.warn("error report %s not delivered (status %s)", code, tostring(status))
	end
end

Dispatcher.sendError = sendError

--[[
Accept a decoded envelope from either the socket or a heartbeat's
fallback_commands. Checks version, token and duplicates.
]]
function Dispatcher.enqueueEnvelope(env)
	if type(env) ~= "table" or type(env.id) ~= "string" or type(env.type) ~= "string" then
		Log.warn("dropped malformed command")
		return
	end
	if env.v ~= 1 then
		LrTasks.startAsyncTask(function()
			sendError(env.id, "UNSUPPORTED_VERSION", "protocol version " .. tostring(env.v), false)
		end)
		return
	end
	local token = Runtime.token()
	if env.auth ~= token then
		-- The desktop may have restarted with a new token: re-read once.
		Runtime.reload()
		token = Runtime.token()
		if env.auth ~= token then
			Log.warn("command %s rejected: bad token", env.id)
			LrTasks.startAsyncTask(function()
				sendError(env.id, "AUTH_FAILED", "token mismatch", false)
			end)
			return
		end
	end
	-- cancel: drop queued commands now, flag the running one so it stops
	-- after its current chunk. Never queued itself.
	if env.type == "cancel" then
		local ids = (env.payload and env.payload.ids) or {}
		local removed, flagged = 0, 0
		for _, id in ipairs(ids) do
			if type(id) == "string" then
				for i = #State.queue, 1, -1 do
					if State.queue[i].id == id then
						table.remove(State.queue, i)
						removed = removed + 1
					end
				end
				if State.runningId == id then
					State.cancelled[id] = true
					flagged = flagged + 1
				end
			end
		end
		Log.info("cancel: %d queued removed, %d running flagged", removed, flagged)
		LrTasks.startAsyncTask(function()
			sendAck(env.id, { status = "ok", elapsed_ms = 0, removed = removed, flagged = flagged })
		end)
		return
	end

	if env.id == State.runningId then
		return -- a re-send of the command that is running now
	end

	local cached = State.processed[env.id]
	if cached then
		Log.info("duplicate command %s, re-sending ack", env.id)
		LrTasks.startAsyncTask(function()
			sendAck(env.id, cached)
		end)
		return
	end
	for _, queued in ipairs(State.queue) do
		if queued.id == env.id then
			return
		end
	end
	if #State.queue >= MAX_QUEUE then
		Log.warn("command queue full, dropping %s", env.id)
		return
	end
	State.queue[#State.queue + 1] = env
end

--- Called from LrSocket onMessage with one NDJSON line.
function Dispatcher.enqueueLine(line)
	if type(line) ~= "string" then
		return
	end
	line = line:gsub("^%s+", ""):gsub("%s+$", "")
	if line == "" then
		return
	end
	local ok, env = pcall(JSON.decode, line)
	if not ok then
		Log.warn("could not decode command: %s", tostring(env))
		return
	end
	Dispatcher.enqueueEnvelope(env)
end

local function execute(env)
	local payload = env.payload or {}
	if env.type == "ping" then
		return { status = "ok", elapsed_ms = 0 }
	elseif env.type == "sync_folder" then
		return CatalogActions.syncFolder(payload, env.id)
	elseif env.type == "import_with_metadata" then
		return CatalogActions.importWithMetadata(payload, env.id)
	end
	return nil, "UNSUPPORTED_TYPE", "unknown command type " .. env.type
end

--- Start the next queued command if none is running.
function Dispatcher.pump()
	if State.busy or #State.queue == 0 then
		return
	end
	local env = table.remove(State.queue, 1)
	State.busy = true
	State.runningId = env.id
	LrTasks.startAsyncTask(function()
		Log.info("running %s %s", env.type, env.id)
		local ok, result, code, message = LrTasks.pcall(execute, env)
		if not ok then
			Log.error("%s %s crashed: %s", env.type, env.id, tostring(result))
			sendError(env.id, "INTERNAL", tostring(result), true)
		elseif result == nil then
			Log.warn("%s %s failed: %s %s", env.type, env.id, tostring(code), tostring(message))
			sendError(env.id, code or "INTERNAL", message, code == "CATALOG_WRITE_TIMEOUT")
		else
			remember(env.id, result)
			sendAck(env.id, result)
		end
		State.cancelled[env.id] = nil
		State.runningId = nil
		State.busy = false
	end)
end

return Dispatcher
