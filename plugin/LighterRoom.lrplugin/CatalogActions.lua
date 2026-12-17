--[[
Catalog operations: de-duplicated silent import, folder-view lock,
selection, module switch, rating/flag/label writes.

The phase order is the core of M1 and follows RFC-0001 §3.3 exactly:

  A  read-only de-dup (no write access)
  B  addPhoto inside withWriteAccessDo, 5 photos per transaction; between
     transactions: progress to the desktop and Lightroom's activity bar,
     and a check for cancel (from the desktop or the activity bar's x)
  B2 metadata in a separate transaction (import_with_metadata only)
  C  AFTER every write transaction has returned (committed):
     getFolderByPath (polled) -> setActiveSources({ folder }) -> verify
  D  setSelectedPhotos -> switchToModule
  E  the caller (Dispatcher) sends the ack

Must be called from inside an LrTasks task.
]]

local LrApplication = import "LrApplication"
local LrApplicationView = import "LrApplicationView"
local LrFileUtils = import "LrFileUtils"
local LrProgressScope = import "LrProgressScope"
local LrTasks = import "LrTasks"

local JSON = require "JSON"
local Log = require "Log"
local Runtime = require "Runtime"
local State = require "State"
local Ulid = require "Ulid"

local CatalogActions = {}

local TX_CHUNK = 5
local WRITE_RETRY_DELAYS = { 0.5, 1, 2, 4 }
local FOLDER_POLL_TRIES = 10
local FOLDER_POLL_DELAY = 0.2

-------------------------------------------------------------------------------
-- helpers
-------------------------------------------------------------------------------

local function stripTrailingSeparator(path)
	if #path > 1 then
		local stripped = path:gsub("[/\\]+$", "")
		-- keep "C:\" style roots intact
		if stripped:match("^%a:$") then
			return stripped .. "\\"
		end
		if stripped == "" then
			return path:sub(1, 1)
		end
		return stripped
	end
	return path
end

local function samePath(a, b)
	if not a or not b then
		return false
	end
	-- Both supported platforms default to case-insensitive volumes.
	return stripTrailingSeparator(a):lower() == stripTrailingSeparator(b):lower()
end

local function findPhoto(catalog, path)
	local photo = catalog:findPhotoByPath(path)
	if not photo then
		photo = catalog:findPhotoByPath(path, false)
	end
	return photo
end

--[[
Run fn inside catalog:withWriteAccessDo with a 15 s timeout. When another
write holds the catalog, back off 0.5/1/2/4 s and retry.
Returns true when fn ran, false after the last retry was blocked.
]]
local function withWrite(catalog, actionName, fn)
	for attempt = 0, #WRITE_RETRY_DELAYS do
		local blocked = false
		local status = catalog:withWriteAccessDo(actionName, fn, {
			timeout = 15,
			callback = function()
				blocked = true
			end,
		})
		if not blocked and status ~= "aborted" then
			return true
		end
		Log.warn("%s: catalog write blocked (attempt %d)", actionName, attempt + 1)
		local delay = WRITE_RETRY_DELAYS[attempt + 1]
		if delay then
			LrTasks.sleep(delay)
		end
	end
	return false
end

local function activeSourcePath(catalog)
	local sources = catalog:getActiveSources()
	local first = sources and sources[1]
	if type(first) == "table" and first.getPath then
		local ok, p = LrTasks.pcall(first.getPath, first)
		if ok then
			return p
		end
	end
	return nil
end

-------------------------------------------------------------------------------
-- phases
-------------------------------------------------------------------------------

--- Phase A: split paths into existing / to add / missing.
local function phaseA(catalog, files, failed)
	local existing, toAdd = {}, {}
	for _, path in ipairs(files) do
		if not LrFileUtils.exists(path) then
			failed[#failed + 1] = { path = path, code = "FILE_NOT_FOUND" }
		else
			local photo = findPhoto(catalog, path)
			if photo then
				existing[#existing + 1] = { path = path, photo = photo }
			else
				toAdd[#toAdd + 1] = path
			end
		end
	end
	return existing, toAdd
end

--[[
Phase B: addPhoto in chunks. Returns list of { path, photo } (and true when
stopped by a cancel), or nil on write timeout. `progress(done)` runs between
chunks and returns true to stop.
]]
local function phaseB(catalog, toAdd, failed, progress)
	local added = {}
	local i = 1
	while i <= #toAdd do
		if progress and progress(i - 1) then
			return added, true
		end
		local chunk = {}
		for j = i, math.min(i + TX_CHUNK - 1, #toAdd) do
			chunk[#chunk + 1] = toAdd[j]
		end
		local chunkResults
		local ran = withWrite(catalog, "LighterRoom: Import", function()
			chunkResults = {}
			for _, path in ipairs(chunk) do
				local ok, photoOrErr = LrTasks.pcall(catalog.addPhoto, catalog, path)
				chunkResults[#chunkResults + 1] = { path = path, ok = ok, value = photoOrErr }
			end
		end)
		if not ran then
			return nil
		end
		-- withWriteAccessDo has returned: this chunk is committed.
		for _, r in ipairs(chunkResults) do
			if r.ok and r.value then
				added[#added + 1] = { path = r.path, photo = r.value }
			else
				Log.warn("addPhoto failed for a file: %s", tostring(r.value))
				failed[#failed + 1] = { path = r.path, code = "ADD_PHOTO_FAILED" }
			end
		end
		i = i + TX_CHUNK
	end
	if progress then
		progress(#toAdd)
	end
	return added, false
end

--- Phase B2: write rating / pick / label. Returns count written, or nil on write timeout.
local function phaseB2(catalog, targets, failed)
	if #targets == 0 then
		return 0
	end
	local written = 0
	local ran = withWrite(catalog, "LighterRoom: Ratings and flags", function()
		written = 0
		for _, t in ipairs(targets) do
			local item, photo = t.item, t.photo
			local ok, err = LrTasks.pcall(function()
				if item.rating ~= nil then
					local r = tonumber(item.rating) or 0
					photo:setRawMetadata("rating", r > 0 and r or nil)
				end
				if item.pick ~= nil then
					photo:setRawMetadata("pickStatus", tonumber(item.pick) or 0)
				end
				if item.label ~= nil then
					photo:setRawMetadata("label", item.label)
				end
			end)
			if ok then
				written = written + 1
			else
				Log.warn("metadata write failed: %s", tostring(err))
				failed[#failed + 1] = { path = item.path, code = "METADATA_WRITE_FAILED" }
			end
		end
	end)
	if not ran then
		return nil
	end
	return written
end

--[[
Phase C: lock the view on the real folder. Must run after phase B/B2
transactions have returned, and never inside withWriteAccessDo.
Returns folder or nil, errorCode.
]]
local function phaseC(catalog, folderPath)
	local folder
	for _ = 1, FOLDER_POLL_TRIES do
		folder = catalog:getFolderByPath(folderPath)
		if folder then
			break
		end
		LrTasks.sleep(FOLDER_POLL_DELAY)
	end
	if not folder then
		return nil, "FOLDER_NOT_REGISTERED"
	end
	for attempt = 1, 2 do
		catalog:setActiveSources({ folder })
		LrTasks.sleep(0.15)
		if samePath(activeSourcePath(catalog), folderPath) then
			return folder
		end
		Log.warn("active source did not switch to the folder (attempt %d)", attempt)
	end
	return nil, "SET_SOURCE_FAILED"
end

--- Phase D: select photos and switch module.
local function phaseD(catalog, folder, newPhotos, policy, switchTo)
	policy = policy or "new"
	local selection = {}
	if policy == "new" then
		selection = newPhotos
	end
	if policy == "all" or (policy == "new" and #selection == 0) or policy == "first" then
		local all = folder and folder:getPhotos(false) or {}
		if policy == "all" then
			selection = all
		elseif all[1] then
			selection = { all[1] }
		end
	end
	if policy ~= "none" and #selection > 0 then
		local others = {}
		for k = 2, #selection do
			others[#others + 1] = selection[k]
		end
		catalog:setSelectedPhotos(selection[1], others)
	end
	if switchTo == "develop" or switchTo == "library" then
		LrApplicationView.switchToModule(switchTo)
		return switchTo
	end
	return nil
end

-------------------------------------------------------------------------------
-- batching (RFC §3.2): only the last slice of a group locks the view
-------------------------------------------------------------------------------

local function groupState(batch)
	if not batch or not batch.group then
		return nil
	end
	local g = State.groups[batch.group]
	if not g then
		g = { newPhotos = {}, createdAt = Ulid.nowMs() }
		State.groups[batch.group] = g
	end
	return g
end

local function isLastSlice(batch)
	return not batch or (tonumber(batch.seq) or 1) >= (tonumber(batch.total) or 1)
end

-------------------------------------------------------------------------------
-- public
-------------------------------------------------------------------------------

--[[
Shared implementation of sync_folder and import_with_metadata.
opts = {
  folderPath, files = { path... }, items = { {path, rating, pick, label}... } | nil,
  mode = "import_and_lock" | "lock_only" | "import_only",
  switchTo, select, onlyIfActiveSourceIs, overwriteExisting, batch
}
Returns ackPayload (table) or nil, errorCode, message.
]]
local function run(opts)
	local group = opts.batch and opts.batch.group
	if group and State.cancelledGroups[group] then
		return { status = "cancelled", cancelled = true, imported = 0, skipped_existing = 0, failed = JSON.array({}), batch = opts.batch }
	end
	local started = Ulid.nowMs()
	local catalog = LrApplication.activeCatalog()
	local folderPath = stripTrailingSeparator(opts.folderPath)
	local failed = JSON.array({})

	local itemByPath = {}
	if opts.items then
		for _, item in ipairs(opts.items) do
			itemByPath[item.path] = item
		end
	end

	-- A
	local existing, toAdd = {}, {}
	if opts.mode ~= "lock_only" then
		existing, toAdd = phaseA(catalog, opts.files, failed)
	end

	-- B, with a progress bar (and its cancel x) in Lightroom's activity area
	local added = {}
	local cancelled = false
	if #toAdd > 0 then
		local scope = LrProgressScope({
			title = LOC("$$$/LighterRoom/Import/Progress=LighterRoom: importing ^1 photos", #toAdd),
		})
		scope:setCancelable(true)
		local lastPost = 0
		local function progress(done)
			scope:setPortionComplete(done, #toAdd)
			scope:setCaption(LOC("$$$/LighterRoom/Import/Caption=^1 of ^2", done, #toAdd))
			local now = Ulid.nowMs()
			if opts.commandId and (done == #toAdd or now - lastPost > 400) then
				lastPost = now
				Runtime.post("/v1/progress", "progress", { done = done, total = #toAdd }, opts.commandId, 2)
			end
			return scope:isCanceled() or (opts.commandId ~= nil and State.cancelled[opts.commandId] == true)
		end
		local ok, result, stopped = LrTasks.pcall(phaseB, catalog, toAdd, failed, progress)
		scope:done()
		if not ok then
			error(result, 0)
		end
		if not result then
			return nil, "CATALOG_WRITE_TIMEOUT", "catalog stayed locked by another write"
		end
		added, cancelled = result, stopped
		if cancelled then
			Log.info("import cancelled after %d of %d photos", #added, #toAdd)
			if group then
				State.cancelledGroups[group] = true
				State.groups[group] = nil
			end
		end
	end

	-- B2
	local metadataWritten = 0
	if opts.items then
		local targets = {}
		for _, a in ipairs(added) do
			targets[#targets + 1] = { item = itemByPath[a.path], photo = a.photo }
		end
		if opts.overwriteExisting then
			for _, e in ipairs(existing) do
				targets[#targets + 1] = { item = itemByPath[e.path], photo = e.photo }
			end
		end
		local n = phaseB2(catalog, targets, failed)
		if n == nil then
			return nil, "CATALOG_WRITE_TIMEOUT", "catalog stayed locked while writing metadata"
		end
		metadataWritten = n
	end

	local newPhotos = {}
	for _, a in ipairs(added) do
		newPhotos[#newPhotos + 1] = a.photo
	end

	-- accumulate across batch slices
	local g = groupState(opts.batch)
	if g then
		for _, p in ipairs(newPhotos) do
			g.newPhotos[#g.newPhotos + 1] = p
		end
	end

	local folderLocked = false
	local module = nil

	if cancelled then
		return {
			status = "cancelled",
			cancelled = true,
			elapsed_ms = Ulid.nowMs() - started,
			imported = #added,
			skipped_existing = #existing,
			metadata_written = metadataWritten,
			failed = failed,
			folder_locked = false,
			batch = opts.batch,
		}
	end

	if isLastSlice(opts.batch) then
		local selectionPhotos = g and g.newPhotos or newPhotos
		if opts.batch and opts.batch.group then
			State.groups[opts.batch.group] = nil
		end

		if opts.mode == "import_only" then
			-- Watch session: never move the user's view. Refresh the selection
			-- only when the user is still looking at this folder.
			if opts.onlyIfActiveSourceIs and samePath(activeSourcePath(catalog), opts.onlyIfActiveSourceIs) then
				local folder = catalog:getFolderByPath(folderPath)
				if folder then
					phaseD(catalog, folder, selectionPhotos, "none", nil)
				end
			end
		else
			-- C (every write transaction above has returned)
			local folder, code = phaseC(catalog, folderPath)
			if not folder then
				return nil, code, "could not lock the view on the folder"
			end
			folderLocked = true
			-- D
			module = phaseD(catalog, folder, selectionPhotos, opts.select, opts.switchTo)
		end
	end

	return {
		status = (#failed == 0) and "ok" or "partial",
		elapsed_ms = Ulid.nowMs() - started,
		imported = #added,
		skipped_existing = #existing,
		metadata_written = metadataWritten,
		failed = failed,
		folder_locked = folderLocked,
		module = module,
		batch = opts.batch,
	}
end

function CatalogActions.syncFolder(payload, commandId)
	if type(payload.folder_path) ~= "string" then
		return nil, "BAD_REQUEST", "folder_path missing"
	end
	return run({
		folderPath = payload.folder_path,
		files = payload.files or {},
		mode = payload.mode or "import_and_lock",
		switchTo = payload.switch_to,
		select = payload.select,
		onlyIfActiveSourceIs = payload.only_if_active_source_is,
		batch = payload.batch,
		commandId = commandId,
	})
end

function CatalogActions.importWithMetadata(payload, commandId)
	if type(payload.folder_path) ~= "string" or type(payload.items) ~= "table" then
		return nil, "BAD_REQUEST", "folder_path or items missing"
	end
	local files = {}
	for _, item in ipairs(payload.items) do
		files[#files + 1] = item.path
	end
	return run({
		folderPath = payload.folder_path,
		files = files,
		items = payload.items,
		mode = (payload.lock_folder == false) and "import_only" or "import_and_lock",
		switchTo = payload.switch_to,
		select = payload.select,
		overwriteExisting = payload.overwrite_existing_metadata == true,
		batch = payload.batch,
		commandId = commandId,
	})
end

return CatalogActions
