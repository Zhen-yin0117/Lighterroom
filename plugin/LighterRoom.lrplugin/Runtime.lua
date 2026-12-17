--[[
Reads ~/.lighterroom/runtime.json (written by the desktop companion) and
sends messages on the return channel R with LrHttp.post.
RFC-0001 §1 and §2.2. Every function here must run inside an LrTasks task.
]]

local LrHttp = import "LrHttp"
local LrPathUtils = import "LrPathUtils"
local LrFileUtils = import "LrFileUtils"

local JSON = require "JSON"
local Log = require "Log"
local Ulid = require "Ulid"

local Runtime = {}

local cached = nil -- { port = n, token = s, pid = n }

local function runtimePath()
	-- Official SDK call; os.getenv is not reliable inside Lightroom Classic.
	local ok, home = pcall(LrPathUtils.getStandardFilePath, "home")
	if not ok or not home or home == "" then
		return nil
	end
	return LrPathUtils.child(LrPathUtils.child(home, ".lighterroom"), "runtime.json")
end

--- Re-read runtime.json. Returns true when a usable port and token were found.
function Runtime.reload()
	local path = runtimePath()
	if not path or not LrFileUtils.exists(path) then
		cached = nil
		return false
	end
	local f = io.open(path, "rb")
	if not f then
		cached = nil
		return false
	end
	local text = f:read("*a")
	f:close()
	local ok, data = pcall(JSON.decode, text)
	if not ok or type(data) ~= "table" or type(data.desktop_http_port) ~= "number" or type(data.auth_token) ~= "string" then
		Log.warn("runtime.json unreadable: %s", tostring(data))
		cached = nil
		return false
	end
	cached = { port = data.desktop_http_port, token = data.auth_token, pid = data.pid }
	return true
end

function Runtime.token()
	if not cached then
		Runtime.reload()
	end
	return cached and cached.token
end

--- Build an envelope (RFC §2).
function Runtime.envelope(kind, payload, replyTo)
	return {
		v = 1,
		id = Ulid.new(),
		type = kind,
		ts = Ulid.nowMs(),
		reply_to = replyTo,
		payload = payload or {},
	}
end

local function doPost(route, body, timeout)
	local url = string.format("http://127.0.0.1:%d%s", cached.port, route)
	local headers = {
		{ field = "Content-Type", value = "application/json" },
		{ field = "X-LighterRoom-Token", value = cached.token },
	}
	local respBody, respHeaders = LrHttp.post(url, body, headers, "POST", timeout)
	local status = respHeaders and respHeaders.status
	return status, respBody
end

--[[
POST an envelope. Returns (status, decodedBody). status is nil when the
desktop is unreachable. On 401 or a failed connection, runtime.json is
re-read once and the request retried (the desktop may have restarted).
]]
function Runtime.post(route, kind, payload, replyTo, timeout)
	if not cached and not Runtime.reload() then
		return nil, nil
	end
	local body = JSON.encode(Runtime.envelope(kind, payload, replyTo))
	local status, respBody = doPost(route, body, timeout or 5)
	if status == nil or status == 401 then
		if Runtime.reload() then
			status, respBody = doPost(route, body, timeout or 5)
		end
	end
	local decoded = nil
	if respBody and respBody ~= "" then
		local ok, v = pcall(JSON.decode, respBody)
		if ok then
			decoded = v
		end
	end
	return status, decoded
end

--- GET a route. Returns (status, decodedBody); status is nil when unreachable.
function Runtime.get(route, timeout)
	if not cached and not Runtime.reload() then
		return nil, nil
	end
	local function once()
		local url = string.format("http://127.0.0.1:%d%s", cached.port, route)
		local headers = { { field = "X-LighterRoom-Token", value = cached.token } }
		local body, respHeaders = LrHttp.get(url, headers, timeout or 5)
		return respHeaders and respHeaders.status, body
	end
	local status, body = once()
	if (status == nil or status == 401) and Runtime.reload() then
		status, body = once()
	end
	local decoded = nil
	if body and body ~= "" then
		local ok, v = pcall(JSON.decode, body)
		if ok then
			decoded = v
		end
	end
	return status, decoded
end

return Runtime
