--!nocheck
--!nolint
-- luacheck: ignore
---@diagnostic disable: undefined-global, unused-local, unused-function, lowercase-global

local MAX_RECORD_VALUE_BYTES: number = 1000000
local MAX_RECORD_TEXT_VALUE_BYTES: number = 100000
-- token .. "\0" .. property -> the value already recorded (or a set of values).
-- Keying on the value itself would copy every script source into a new key.
local recordKeys: { [string]: any } = {}
local pendingRecordBytes: number = 0

local function resetScanRecordState()
	recordKeys = {}
	pendingRecordBytes = 0
end

local function getPendingRecordBytes(): number
	return pendingRecordBytes
end

-- The scanner walks the tree depth-first and already knows each object's
-- parent path, so the full name of the object currently being scanned is
-- derived from it (same result as GetFullName, without walking ancestors for
-- every record). Other objects fall back to GetFullName.
local scanCurrentObject: Instance? = nil
local scanCurrentParentPath: string? = nil
local scanCurrentFullName: string? = nil

local function setScanCurrentObject(obj: Instance?, parentPath: string?, fullName: string?)
	scanCurrentObject = obj
	scanCurrentParentPath = parentPath
	scanCurrentFullName = fullName
end

-- Shared reader so pcall needs no closure per property read.
local function readInstanceProperty(obj: Instance, property: string): any
	return (obj :: any)[property]
end

local function getScanCurrentFullName(obj: Instance): string?
	if obj ~= scanCurrentObject then
		return nil
	end
	if scanCurrentFullName == nil then
		local okName, name = pcall(readInstanceProperty, obj, "Name")
		if not okName then
			return nil
		end
		scanCurrentFullName = if scanCurrentParentPath
			then scanCurrentParentPath .. "." .. name
			else name
	end
	return scanCurrentFullName
end

local function getSafeObjectMetadata(obj: Instance): (string, string, string)
	local className = "Unknown"
	local name = "Unknown"
	local fullName = "Unknown"

	local okClass, classValue = pcall(readInstanceProperty, obj, "ClassName")
	if okClass then
		className = classValue
	end

	local okName, nameValue = pcall(readInstanceProperty, obj, "Name")
	if okName then
		name = nameValue
	end

	local derived = getScanCurrentFullName(obj)
	if derived then
		fullName = derived
	else
		pcall(function()
			fullName = obj:GetFullName()
		end)
	end

	return className, name, fullName
end

local function getMaxRecordValueBytes(property: string): number
	if property == "Source" then
		return MAX_SCRIPT_SOURCE_BYTES
	end

	if
		property == "Text"
		or property == "PlaceholderText"
		or property == "ToolTip"
		or property == "Value"
	then
		return MAX_RECORD_TEXT_VALUE_BYTES
	end

	return MAX_RECORD_VALUE_BYTES
end

local function addRecord(records: { Record }, obj: Instance, property: string, value: any): number
	if type(property) ~= "string" or property == "" then
		return 0
	end

	local normalized = contentValueToString(value)
	if not normalized or normalized == "" then
		return 0
	end

	local maxBytes = getMaxRecordValueBytes(property)
	if #normalized > maxBytes then
		warn("[TrapSpoofer] Skipping oversized value for " .. property)
		return 0
	end

	local token = registerObject(obj)
	local key = token .. "\0" .. property
	local seen = recordKeys[key]
	if seen == nil then
		recordKeys[key] = normalized
	elseif type(seen) == "table" then
		if seen[normalized] then
			return 0
		end
		seen[normalized] = true
	elseif seen == normalized then
		return 0
	else
		recordKeys[key] = { [seen] = true, [normalized] = true }
	end

	local className, name, fullName = getSafeObjectMetadata(obj)
	local addedBytes = #token + #className + #name + #fullName + #property + #normalized

	table.insert(records, {
		token = token,
		className = className,
		name = name,
		fullName = fullName,
		property = property,
		value = normalized,
	})

	pendingRecordBytes += addedBytes
	return addedBytes
end

local function resetPendingRecordBytes()
	pendingRecordBytes = 0
end

local function isScanTypeEnabled(category: string): boolean
	if not activeScanTypes or #activeScanTypes == 0 then
		return true
	end
	for _, t in ipairs(activeScanTypes) do
		if t == category then
			return true
		end
	end
	return false
end

-- Same answer as stringContainsAssetReference. Every asset reference holds a
-- digit or an rbxasset scheme, so most names are rejected without allocating.
local function textHasAssetReference(text: string): boolean
	if not string.find(text, "%d") and not string.find(text, "[Rr][Bb][Xx]") then
		return false
	end
	return stringContainsAssetReference(text)
end

local function getCategoryForProperty(className: string, property: string): string?
	if
		className == "Sound"
		or className == "AudioPlayer"
		or className == "AudioEmitter"
		or property == "SoundId"
		or property == "AudioContent"
	then
		return "sounds"
	elseif
		className == "Animation"
		or property == "AnimationId"
		or property == "AnimationContent"
	then
		return "animations"
	elseif
		className == "Decal"
		or className == "Texture"
		or className == "SurfaceAppearance"
		or className == "MaterialVariant"
		or className == "ImageLabel"
		or className == "ImageButton"
		or className == "Shirt"
		or className == "Pants"
		or className == "ShirtGraphic"
		or className == "Sky"
		or property == "Texture"
		or property == "Image"
		or property == "ColorMap"
		or property == "NormalMap"
		or property == "MetalnessMap"
		or property == "RoughnessMap"
	then
		return "images"
	elseif
		className == "MeshPart"
		or className == "SpecialMesh"
		or className == "FileMesh"
		or className == "CharacterMesh"
		or property == "MeshId"
		or property == "MeshContent"
		or property == "ReferenceMeshId"
		or property == "CageMeshId"
	then
		return "meshes"
	end
	return nil
end

-- Everything that depends only on an instance's class (IsA checks, which
-- properties exist, scan-type gates) is decided once per ClassName per scan.
local scanPlanState = {
	plans = {},
	assetProps = nil,
	stringProps = nil,
	enabled = {},
	allEnabled = true,
	scripts = false,
	embedded = {},
	-- Instances that carry at least one asset-like tag; nil means unknown, so
	-- every instance's tags are read.
	taggedSet = nil,
}

function scanPlanState.collectAssetTagged(): { [Instance]: boolean }?
	local okTags, allTags = pcall(function()
		return CollectionService:GetAllTags()
	end)
	if not okTags or type(allTags) ~= "table" then
		return nil
	end
	local tagged = {}
	for _, tag in ipairs(allTags) do
		if type(tag) == "string" and (isAssetFormat(tag) or stringContainsAssetReference(tag)) then
			local okTagged, instances = pcall(function()
				return CollectionService:GetTagged(tag)
			end)
			if not okTagged or type(instances) ~= "table" then
				return nil
			end
			for _, instance in ipairs(instances) do
				tagged[instance] = true
			end
		end
	end
	return tagged
end

local function resetScanPlans(includeTagIndex: boolean?)
	local types = activeScanTypes
	local enabled = {}
	local scripts = false
	if type(types) == "table" then
		for _, scanType in ipairs(types) do
			enabled[scanType] = true
			if scanType == "scripts" then
				scripts = true
			end
		end
	end
	local embedded = {}
	for prop in pairs(EMBEDDED_ASSET_PROPS) do
		table.insert(embedded, prop)
	end
	scanPlanState.plans = {}
	scanPlanState.assetProps = ASSET_PROPERTIES
	scanPlanState.stringProps = STRING_SCAN_PROPERTIES
	scanPlanState.enabled = enabled
	scanPlanState.allEnabled = type(types) ~= "table" or #types == 0
	scanPlanState.scripts = scripts
	scanPlanState.embedded = embedded
	scanPlanState.taggedSet = if includeTagIndex then scanPlanState.collectAssetTagged() else nil
end

local function buildScanPlan(obj: Instance, className: string): any
	local state = scanPlanState
	local enabledSet = state.enabled
	local allEnabled = state.allEnabled
	local function enabled(category: string): boolean
		return allEnabled or enabledSet[category] == true
	end
	local function isA(name: string): boolean
		local ok, result = pcall(function()
			return obj:IsA(name)
		end)
		return ok and result == true
	end

	local plan = {
		skip = false,
		special = {},
		humanoid = false,
		asset = {},
		strings = {},
		valueObject = false,
		script = false,
		missing = {},
	}
	state.plans[className] = plan

	local gate = nil
	if isA("Sound") or isA("AudioPlayer") or isA("AudioEmitter") then
		gate = "sounds"
	elseif isA("Animation") then
		gate = "animations"
	elseif
		isA("Decal")
		or isA("Texture")
		or isA("ImageLabel")
		or isA("ImageButton")
		or isA("Sky")
	then
		gate = "images"
	elseif isA("SpecialMesh") or isA("FileMesh") or isA("MeshPart") or isA("CharacterMesh") then
		gate = "meshes"
	end
	if gate and not enabled(gate) then
		plan.skip = true
		return plan
	end

	local consumed: { [string]: boolean } = {}
	local function special(props: { string })
		for _, prop in ipairs(props) do
			local category = getCategoryForProperty(className, prop)
			if (not category or enabled(category)) and not consumed[prop] then
				consumed[prop] = true
				table.insert(plan.special, prop)
			end
		end
	end
	local surfaceMaps = { "ColorMap", "MetalnessMap", "NormalMap", "RoughnessMap" }

	if
		isA("HumanoidDescription")
		and (enabled("animations") or enabled("images") or enabled("meshes"))
	then
		special({
			"Face",
			"Head",
			"LeftArm",
			"LeftLeg",
			"RightArm",
			"RightLeg",
			"Torso",
			"GraphicTShirt",
			"Pants",
			"Shirt",
		})
		plan.humanoid = true
	end
	if isA("PackageLink") then
		special({ "PackageId", "AssetId" })
	end
	local materialVariant = isA("MaterialVariant")
	if
		(isA("SurfaceAppearance") or materialVariant) and (enabled("images") or enabled("meshes"))
	then
		special(surfaceMaps)
	end
	if isA("CharacterMesh") and (enabled("meshes") or enabled("images")) then
		special({ "MeshId", "BaseTextureId", "OverlayTextureId" })
	end
	if (isA("Decal") or isA("Texture")) and enabled("images") then
		special({ "Texture" })
	end
	if (isA("SpecialMesh") or isA("FileMesh")) and (enabled("meshes") or enabled("images")) then
		special({ "MeshId", "TextureId" })
	end
	if isA("MeshPart") and (enabled("meshes") or enabled("images")) then
		special({ "MeshId", "MeshContent", "TextureID" })
	end
	if isA("Animation") and enabled("animations") then
		special({ "AnimationId", "AnimationContent" })
	end
	if isA("Sound") and enabled("sounds") then
		special({ "SoundId", "AudioContent" })
	end
	if (isA("ImageLabel") or isA("ImageButton")) and enabled("images") then
		special({ "Image", "HoverImage", "PressedImage" })
	end
	if isA("VideoFrame") then
		special({ "Video" })
	end
	if
		(isA("AudioPlayer") or isA("AudioEmitter") or isA("AudioDeviceInput"))
		and enabled("sounds")
	then
		special({ "Asset", "AssetId" })
	end
	if (isA("ParticleEmitter") or isA("Beam") or isA("Trail")) and enabled("images") then
		special({ "Texture" })
	end
	if enabled("images") then
		if isA("Shirt") then
			special({ "ShirtTemplate" })
		end
		if isA("Pants") then
			special({ "PantsTemplate" })
		end
		if isA("ShirtGraphic") then
			special({ "Graphic" })
		end
	end
	if isA("Sky") and enabled("images") then
		special({
			"SkyboxBk",
			"SkyboxDn",
			"SkyboxFt",
			"SkyboxLf",
			"SkyboxRt",
			"SkyboxUp",
			"SunTextureId",
			"MoonTextureId",
		})
	end
	if isA("Humanoid") and enabled("animations") then
		special({
			"ClimbAnimation",
			"FallAnimation",
			"IdleAnimation",
			"JumpAnimation",
			"RunAnimation",
			"SwimAnimation",
			"WalkAnimation",
			"MoodAnimation",
		})
	end
	if (isA("WrapTarget") or isA("WrapLayer")) and enabled("meshes") then
		special({ "ReferenceMeshId", "CageMeshId" })
	end
	if materialVariant then
		special(surfaceMaps)
	end

	local assetProps = state.assetProps and state.assetProps[className]
	if assetProps then
		for _, prop in ipairs(assetProps) do
			if not consumed[prop] then
				consumed[prop] = true
				local category = getCategoryForProperty(className, prop)
				if not category or enabled(category) then
					table.insert(plan.asset, prop)
				end
			end
		end
	end

	local stringProps = state.stringProps and state.stringProps[className]
	if stringProps then
		local listed: { [string]: boolean } = {}
		for _, prop in ipairs(stringProps) do
			if not consumed[prop] and not EMBEDDED_ASSET_PROPS[prop] and not listed[prop] then
				listed[prop] = true
				table.insert(plan.strings, prop)
			end
		end
	end

	plan.valueObject = isA("StringValue") or isA("IntValue") or isA("NumberValue")
	plan.script = state.scripts and isA("LuaSourceContainer") and className ~= "CoreScript"
	return plan
end
