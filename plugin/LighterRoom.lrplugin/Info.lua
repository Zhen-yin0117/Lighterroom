--[[
LighterRoom — Unofficial Companion for Adobe Lightroom Classic
Plug-in manifest. See docs/rfc/0001-architecture-and-ipc.md §3.1.

The desktop companion parses the VERSION table below (major/minor/revision)
to decide whether the installed copy is outdated. Keep it on one line.
]]

return {
	LrSdkVersion = 13.0,
	LrSdkMinimumVersion = 12.0,

	LrToolkitIdentifier = "dev.lighterroom.companion",
	LrPluginName = LOC "$$$/LighterRoom/PluginName=LighterRoom",
	LrPluginInfoUrl = "https://github.com/Zhen-yin0117/Lighterroom",

	-- Start the bridge as soon as Lightroom Classic launches, not on first menu use.
	LrInitPlugin = "InitBridge.lua",
	LrForceInitPlugin = true,
	LrShutdownPlugin = "ShutdownBridge.lua",
	LrShutdownApp = "AppShutdown.lua",

	-- lightroom://dev.lighterroom.companion/wake starts the bridge when
	-- Lightroom Classic did not run LrInitPlugin at launch.
	URLHandler = "UrlHandler.lua",

	LrLibraryMenuItems = {
		{
			title = LOC "$$$/LighterRoom/Menu/Status=LighterRoom Status…",
			file = "StatusDialog.lua",
		},
	},

	-- Export post-process filter (RFC §4): hands each rendered master to the
	-- desktop companion's pipeline.
	LrExportFilterProvider = {
		title = LOC "$$$/LighterRoom/Filter=LighterRoom Pipeline",
		file = "ExportFilter.lua",
		id = "lighterroom.pipeline",
	},

	VERSION = { major = 0, minor = 3, revision = 1, display = "0.3.1" },
}
