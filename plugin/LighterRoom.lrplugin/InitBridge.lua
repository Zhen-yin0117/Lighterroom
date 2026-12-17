--[[
LrInitPlugin script: starts the bridge (see Bridge.lua). Lightroom Classic 15
may skip this at launch and run it on first use instead; the desktop app then
wakes the plug-in through UrlHandler.lua.
]]

require("Bridge").start("init")
