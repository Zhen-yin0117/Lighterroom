--[[
Export post-process filter (RFC-0001 §4.2).

LrC renders the master as usual. For each finished master this filter sends
export_pipeline_trigger to the desktop companion, which makes the outputs
of the chosen pipeline preset in parallel. The filter never waits for that
work and never deletes a file: moving masters to the Trash is the desktop's
job, after export_end, and only if the user ticked it here.
]]

local LrDate = import "LrDate"
local LrDialogs = import "LrDialogs"
local LrFileUtils = import "LrFileUtils"
local LrTasks = import "LrTasks"
local LrView = import "LrView"

local Log = require "Log"
local Runtime = require "Runtime"
local Ulid = require "Ulid"

local bind = LrView.bind

local ExportFilter = {}

ExportFilter.exportPresetFields = {
	{ key = "lr_preset_id", default = "" },
	{ key = "lr_delete_master", default = true },
}

local function setStatus(props, text)
	props.lr_status = text
end

--- Fill the preset menu from GET /v1/presets.
local function loadPresets(props)
	LrTasks.startAsyncTask(function()
		local status, body = Runtime.get("/v1/presets", 5)
		if status ~= 200 or type(body) ~= "table" or type(body.presets) ~= "table" or #body.presets == 0 then
			props.lr_preset_items = { { title = LOC "$$$/LighterRoom/Filter/Offline=(companion not running)", value = "" } }
			props.lr_online = false
			setStatus(props, LOC "$$$/LighterRoom/Filter/OfflineHint=Start LighterRoom to use a pipeline. Without it, only the normal export is made.")
			return
		end
		local items, found = {}, false
		for _, p in ipairs(body.presets) do
			local outs = type(p.outputs) == "table" and table.concat(p.outputs, " · ") or ""
			items[#items + 1] = { title = string.format("%s  (%s)", tostring(p.name), outs), value = p.id }
			if p.id == props.lr_preset_id then
				found = true
			end
		end
		props.lr_preset_items = items
		props.lr_online = true
		if not found then
			props.lr_preset_id = items[1].value
		end
		setStatus(props, LOC "$$$/LighterRoom/Filter/OnlineHint=Edit pipelines in LighterRoom → Export Pipelines.")
	end)
end

function ExportFilter.startDialog(propertyTable)
	propertyTable.lr_preset_items = { { title = LOC "$$$/LighterRoom/Filter/Loading=Loading…", value = "" } }
	propertyTable.lr_online = false
	loadPresets(propertyTable)
end

function ExportFilter.sectionForFilterInDialog(f, propertyTable)
	return {
		title = LOC "$$$/LighterRoom/Filter/Section=LighterRoom Pipeline",
		f:row {
			f:static_text { title = LOC "$$$/LighterRoom/Filter/Preset=Pipeline:", alignment = "right", width = LrView.share "lr_label" },
			f:popup_menu { value = bind "lr_preset_id", items = bind "lr_preset_items", enabled = bind "lr_online", width_in_chars = 40 },
		},
		f:row {
			f:spacer { width = LrView.share "lr_label" },
			f:checkbox {
				title = LOC "$$$/LighterRoom/Filter/DeleteMaster=Move the master to the Trash when every output is done",
				value = bind "lr_delete_master",
				enabled = bind "lr_online",
			},
		},
		f:row {
			f:spacer { width = LrView.share "lr_label" },
			f:static_text { title = bind "lr_status", fill_horizontal = 1, height_in_lines = 2 },
		},
	}
end

-- LrTasks.pcall, not pcall: catalog calls may yield, and Lua 5.1's pcall
-- cannot yield across, so every read would fail silently.
local function safe(fn)
	local ok, v = LrTasks.pcall(fn)
	if ok then
		return v
	end
	return nil
end

local function num(v)
	if type(v) == "number" then
		return v
	end
	return nil
end

local function str(v)
	if type(v) == "string" and v ~= "" then
		return v
	end
	return nil
end

--- Photo metadata from the catalog, not from the master's EXIF (RFC §4.2).
local function photoMeta(photo)
	local t = safe(function() return photo:getRawMetadata("dateTimeOriginal") end)
	local iso = num(safe(function() return photo:getRawMetadata("isoSpeedRating") end))
	local rating = num(safe(function() return photo:getRawMetadata("rating") end))
	return {
		local_id = photo.localIdentifier,
		file_name = safe(function() return photo:getFormattedMetadata("fileName") end) or "",
		capture_time = (type(t) == "number") and safe(function() return LrDate.timeToW3CDate(t) end) or nil,
		make = str(safe(function() return photo:getFormattedMetadata("cameraMake") end)),
		model = str(safe(function() return photo:getFormattedMetadata("cameraModel") end)),
		lens = str(safe(function() return photo:getFormattedMetadata("lens") end)),
		focal_length_mm = num(safe(function() return photo:getRawMetadata("focalLength") end)),
		f_number = num(safe(function() return photo:getRawMetadata("aperture") end)),
		exposure_time_s = num(safe(function() return photo:getRawMetadata("shutterSpeed") end)),
		iso = iso and math.floor(iso + 0.5) or nil,
		rating = rating and math.floor(rating) or nil,
		title = str(safe(function() return photo:getFormattedMetadata("title") end)),
	}
end

function ExportFilter.postProcessRenderedPhotos(functionContext, filterContext)
	local props = filterContext.propertyTable
	local settings = filterContext.exportSettings or {}
	local presetId = props.lr_preset_id
	local reimport = settings.LR_reimportExportedPhoto == true
	local disposition = (props.lr_delete_master and not reimport) and "delete_after_success" or "keep"
	local session = Ulid.new()
	-- 0 is truthy in Lua: treat it as "unknown" so the next source is tried.
	local function positive(v)
		return (type(v) == "number" and v > 0) and v or nil
	end
	local count = positive(safe(function() return filterContext.sourceExportSession:countRenditions() end))
		or positive(safe(function() return #filterContext.sourceExportSession:photosToExport() end))
		or positive(safe(function() return #filterContext.renditionsToSatisfy end))
		or 1

	local active = type(presetId) == "string" and presetId ~= ""
	local problem = nil
	local begun = false
	if active then
		local status, body = Runtime.post("/v1/export/begin", "export_begin", {
			export_session_id = session,
			preset_id = presetId,
			count = math.max(1, count),
			master_disposition = disposition,
			reimport_enabled = reimport,
		}, nil, 10)
		if status ~= 200 then
			active = false
			problem = (status == nil) and "offline" or ((type(body) == "table" and body.message) or ("HTTP " .. tostring(status)))
			Log.warn("export %s: begin failed (%s), passing through", session, tostring(problem))
		else
			begun = true
			Log.info("export %s started: preset %s, %d photos, %s", session, presetId, count, disposition)
		end
	end

	local index, rendered, failed = 0, 0, 0
	for sourceRendition, renditionToSatisfy in filterContext:renditions() do
		local ok, pathOrMessage = sourceRendition:waitForRender()
		if ok then
			rendered = rendered + 1
			if active then
				local attr = LrFileUtils.fileAttributes(pathOrMessage) or {}
				if index == 0 then
					Log.info("export %s: master %s, destination %s", session, tostring(pathOrMessage), tostring(renditionToSatisfy.destinationPath))
				end
				local status = Runtime.post("/v1/export/trigger", "export_pipeline_trigger", {
					export_session_id = session,
					index = index,
					master_path = pathOrMessage,
					master_size = attr.fileSize or 0,
					master_mtime = attr.fileModificationDate or 0,
					photo = photoMeta(sourceRendition.photo),
				}, nil, 10)
				if status ~= 202 then
					Log.warn("export %s: trigger %d not accepted (status %s)", session, index, tostring(status))
					if status == nil then
						active = false
						problem = "offline"
					end
				end
			end
		else
			failed = failed + 1
			renditionToSatisfy:renditionIsDone(false, pathOrMessage)
		end
		index = index + 1
	end

	-- Always sent, success or not: it is what lets the desktop touch masters.
	if begun and problem ~= "offline" then
		Runtime.post("/v1/export/end", "export_end", {
			export_session_id = session,
			rendered = rendered,
			failed = failed,
			cancelled = false,
		}, nil, 10)
	end
	Log.info("export %s finished in LrC: %d rendered, %d failed", session, rendered, failed)

	if problem == "offline" then
		LrDialogs.message(
			LOC "$$$/LighterRoom/Filter/OfflineTitle=LighterRoom is not running",
			LOC "$$$/LighterRoom/Filter/OfflineBody=Only the normal export was made. Start LighterRoom and export again to run the pipeline.",
			"info"
		)
	elseif problem then
		LrDialogs.message(LOC "$$$/LighterRoom/Filter/RejectedTitle=Pipeline not started", tostring(problem), "warning")
	end
end

return ExportFilter
