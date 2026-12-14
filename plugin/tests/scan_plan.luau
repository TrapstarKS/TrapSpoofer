--!nocheck
-- Run from the repository root: lune run plugin/tests/scan_plan.luau
local fs = require("@lune/fs")
local luau = require("@lune/luau")

local source = ""
for _, file in ipairs({
	"types/assets",
	"state/registry",
	"util/assets",
	"scan/properties",
	"scan/scanner",
}) do
	source ..= fs.readFile("plugin/src/" .. file .. ".luau") .. "\n"
end
source ..= [[
return {
	process = processScannedObject,
	resetPlans = resetScanPlans,
	resetRecords = resetScanRecordState,
	resetRegistry = resetObjectRegistry,
	hasReference = textHasAssetReference,
	contains = stringContainsAssetReference,
}
]]

local reads: { [string]: number } = {}
local scanTypes = { "sounds", "scripts" }
local guid = 0

local api = luau.load(source, {
	debugName = "scan plan",
	environment = {
		activeScanTypes = scanTypes,
		ASSET_PROPERTIES = { Sound = { "SoundId" }, Decal = { "Texture" } },
		STRING_SCAN_PROPERTIES = { Folder = { "Note", "Name" } },
		EMBEDDED_ASSET_PROPS = { Text = true, Name = true },
		MAX_SCRIPT_SOURCE_BYTES = 1000,
		HttpService = {
			GenerateGUID = function(): string
				guid += 1
				return string.format("%08d-aaaa-bbbb-cccc-dddddddddddd", guid)
			end,
			JSONEncode = function(): string
				return "[]"
			end,
		},
		CollectionService = {
			GetTags = function(): { string }
				return {}
			end,
		},
		logToPlugin = function(): () end,
		warn = function(): () end,
	},
})()

local CLASS_CHAINS = {
	Sound = { "Sound", "Instance" },
	Decal = { "Decal", "Instance" },
	Folder = { "Folder", "Instance" },
	Script = { "Script", "BaseScript", "LuaSourceContainer", "Instance" },
}

-- A stand-in instance that raises Roblox's error for properties its class
-- lacks and counts every property read.
local function instance(className: string, props: { [string]: any }): any
	local methods = {
		IsA = function(_self: any, name: string): boolean
			return table.find(CLASS_CHAINS[className], name) ~= nil
		end,
		GetAttributes = function(): { [string]: any }
			return {}
		end,
		GetChildren = function(): { any }
			return {}
		end,
		GetFullName = function(): string
			return "Workspace." .. tostring(props.Name)
		end,
	}
	return setmetatable({}, {
		__index = function(_self: any, key: string): any
			if methods[key] then
				return methods[key]
			end
			if key == "ClassName" then
				return className
			end
			local id = className .. "." .. key
			reads[id] = (reads[id] or 0) + 1
			local value = props[key]
			if value == nil then
				error(key .. " is not a valid member of " .. className, 0)
			end
			return value
		end,
	})
end

local function check(condition: any, message: string)
	if not condition then
		error(message, 2)
	end
end

local function scanAll(objects: { any }): { any }
	api.resetRegistry()
	api.resetRecords()
	api.resetPlans(false)
	local records = {}
	for _, obj in ipairs(objects) do
		api.process(records, obj)
	end
	return records
end

local function findRecord(records: { any }, property: string): any
	for _, record in ipairs(records) do
		if record.property == property then
			return record
		end
	end
	return nil
end

-- Asset properties are recorded once per instance, and a property the class
-- lacks is read once per class instead of once per instance.
local sounds = scanAll({
	instance("Sound", { Name = "Hit", SoundId = "rbxassetid://1234567" }),
	instance("Sound", { Name = "Miss", SoundId = "rbxassetid://7654321" }),
})
check(#sounds == 2, "expected one SoundId record per sound, got " .. #sounds)
check(sounds[1].property == "SoundId" and sounds[2].property == "SoundId", "SoundId recorded")
check(sounds[1].fullName == "Workspace.Hit", "full name kept: " .. tostring(sounds[1].fullName))
check(sounds[1].token ~= sounds[2].token, "every instance gets its own token")
check(reads["Sound.Text"] == 1, "missing Text read " .. tostring(reads["Sound.Text"]) .. " times")

-- A disabled scan type skips the instance before any property is read.
local decalRecords = scanAll({
	instance("Decal", { Name = "Logo", Texture = "rbxassetid://2223334" }),
})
check(#decalRecords == 0, "a Decal is skipped while images are off")
check(reads["Decal.Texture"] == nil, "a skipped Decal has no property reads")

-- String properties are only recorded when they hold an asset reference.
local folders = scanAll({
	instance("Folder", { Name = "Notes", Note = "rbxassetid://5551234" }),
	instance("Folder", { Name = "Plain", Note = "nothing here" }),
})
check(#folders == 1, "expected one string record, got " .. #folders)
check(folders[1].property == "Note" and folders[1].name == "Notes", "the referencing Note is kept")

-- Script sources follow the scripts scan type.
local script = instance("Script", { Name = "Main", Source = "local id = 'rbxassetid://9876543'" })
check(findRecord(scanAll({ script }), "Source") ~= nil, "Source is read while scripts are on")
table.remove(scanTypes, table.find(scanTypes, "scripts"))
check(findRecord(scanAll({ script }), "Source") == nil, "Source is skipped while scripts are off")

-- The cheap pre-check never changes the answer.
for _, text in ipairs({
	"rbxassetid://1234567",
	"rbxasset://textures/face.png",
	"RBXASSET://textures/face.png",
	"https://www.roblox.com/asset/?id=1234567",
	"1234567",
	"1111111",
	"Hello",
	"",
}) do
	check(api.hasReference(text) == api.contains(text), "pre-check differs for " .. text)
end

print("scan plan tests passed")
